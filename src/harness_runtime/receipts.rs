//! Estimate the rollback guard's *new* release references from the local transaction
//! backups. The manager remains authoritative and rechecks its plan under its lock.
use super::{inspect::Cli, RetentionPlan, Runtime};
use crate::safe_files;
use anyhow::{ensure, Context, Result};
use rustix::fs::{AtFlags, Dir, FileType};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Component, Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

const LIMIT: u64 = 8 * 1024 * 1024;
const GROUPS: [&str; 4] = [
    "transactions",
    "instruction-transactions",
    "skill-transactions",
    "native-instruction-transactions",
];

#[derive(Default, Debug, PartialEq, Eq)]
pub(crate) struct Impact {
    pub affected: BTreeMap<String, BTreeSet<String>>,
    pub unknown: BTreeSet<String>,
    pub checked: usize,
    fingerprints: BTreeMap<String, String>,
}

fn resolve_target(path: &Path, target: &str) -> Result<PathBuf> {
    ensure!(!target.is_empty(), "目標不完整");
    let path = path.parent().context("缺少上層目錄")?.join(target);
    let mut result = PathBuf::new();
    for part in path.components() {
        match part {
            Component::RootDir | Component::Normal(_) => result.push(part),
            Component::ParentDir => {
                result.pop();
            }
            Component::CurDir => (),
            _ => anyhow::bail!("無法判定目標"),
        }
    }
    Ok(result)
}

struct Scan<'a> {
    runtime: &'a Runtime,
    prefix: String,
    candidates: BTreeSet<&'a str>,
    cancel: &'a AtomicBool,
}
impl Scan<'_> {
    fn references(&self, text: &str) -> BTreeSet<String> {
        text.split(&self.prefix)
            .skip(1)
            .filter_map(|part| {
                let hash = part.get(..64)?;
                if part
                    .as_bytes()
                    .get(64)
                    .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_')
                {
                    return None;
                }
                self.candidates.contains(hash).then(|| hash.to_owned())
            })
            .collect()
    }

    fn current(&self, path: &Path) -> Result<BTreeSet<String>> {
        // An untrusted receipt cannot direct the scanner to an arbitrary home file.
        let home = &self.runtime.home;
        let state = &self.runtime.state;
        let allowed = path == state.join("active.json")
            || path.starts_with(state.join("native"))
            || Cli::ALL.iter().any(|c| {
                path == home.join(c.instruction()) || path.starts_with(home.join(c.skills()))
            })
            || [
                ".cursor/rules",
                ".claude/settings.json",
                ".codex/config.toml",
                ".gemini/settings.json",
            ]
            .iter()
            .any(|p| home.join(p) == path);
        ensure!(allowed, "未辨識的受管目標");
        let parent = safe_files::directory(path.parent().context("無上層資料夾")?)?;
        let leaf = path.file_name().context("缺少檔名")?;
        let stat = match rustix::fs::statat(&parent, leaf, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(info) => info,
            Err(rustix::io::Errno::NOENT) => return Ok(BTreeSet::new()),
            Err(e) => return Err(e.into()),
        };
        let text = match FileType::from_raw_mode(stat.st_mode) {
            FileType::RegularFile => safe_files::text(path, LIMIT)?,
            FileType::Symlink => resolve_target(
                path,
                safe_files::link(path)?.to_str().context("非文字路徑")?,
            )?
            .into_os_string()
            .into_string()
            .map_err(|_| anyhow::anyhow!("非文字目標"))?,
            _ => anyhow::bail!("不是檔案或連結"),
        };
        Ok(self.references(&text))
    }

    fn restored(&self, item: &Value, dir: &Path, index: usize) -> Result<BTreeSet<String>> {
        let path = Path::new(item["path"].as_str().context("缺少目標")?);
        ensure!(
            path.is_absolute()
                && path
                    .components()
                    .all(|c| matches!(c, Component::Normal(_) | Component::RootDir)),
            "不是本機絕對路徑"
        );
        let before = &item["before"];
        let text = match before["kind"].as_str() {
            Some("absent") => return Ok(BTreeSet::new()),
            Some("symlink") => {
                resolve_target(path, before["target"].as_str().context("未知連結")?)?
                    .to_str()
                    .context("非文字目標")?
                    .to_owned()
            }
            Some("file") => {
                let text = safe_files::text(&dir.join(format!("{index}.backup")), LIMIT)?;
                ensure!(
                    before["hash"] == safe_files::digest(text.as_bytes()),
                    "備份內容已變更"
                );
                text
            }
            _ => anyhow::bail!("未知還原方式"),
        };
        let mut restored = self.references(&text);
        if !restored.is_empty() {
            let existing = self.current(path)?;
            restored.retain(|s| !existing.contains(s));
        }
        Ok(restored)
    }

    fn receipt(&self, report: &mut Impact, dir: &Path, label: &str) -> Result<()> {
        let text = safe_files::text(&dir.join("receipt.json"), LIMIT)?;
        report
            .fingerprints
            .insert(label.to_owned(), safe_files::digest(text.as_bytes()));
        let data: Value = serde_json::from_str(&text)?;
        if data["status"] == "rolled_back" {
            return Ok(());
        }
        ensure!(data["status"] == "applied", "交易不是已完成狀態");
        let items = data["changes"].as_array().context("無變更明細")?;
        for (i, item) in items.iter().enumerate() {
            ensure!(!self.cancel.load(Ordering::Relaxed), "已取消版本查詢");
            if item["changed"] == false {
                continue;
            }
            if item["changed"] != true {
                report.unknown.insert(label.to_owned());
                continue;
            }
            match self.restored(item, dir, i) {
                Ok(matches) if !matches.is_empty() => report
                    .affected
                    .entry(label.to_owned())
                    .or_default()
                    .extend(matches),
                Ok(_) => (),
                Err(_) => {
                    report.unknown.insert(label.to_owned());
                }
            }
        }
        report.checked += 1;
        Ok(())
    }
}

impl Runtime {
    pub(super) fn receipt_impact(
        &self,
        plan: &RetentionPlan,
        cancel: &AtomicBool,
    ) -> Result<Impact> {
        let mut report = Impact::default();
        if plan.candidates.is_empty() {
            return Ok(report);
        }
        let scan = Scan {
            runtime: self,
            prefix: format!(
                "{}/",
                self.state
                    .join("releases")
                    .to_str()
                    .context("部署路徑不是文字")?
            ),
            candidates: plan.candidates.iter().map(|e| e.hash.as_str()).collect(),
            cancel,
        };
        for group in GROUPS {
            let base = self.state.join(group);
            let directory = match safe_files::directory(&base) {
                Ok(dir) => dir,
                Err(e)
                    if e.downcast_ref::<rustix::io::Errno>() == Some(&rustix::io::Errno::NOENT) =>
                {
                    continue
                }
                Err(_) => {
                    report.unknown.insert(group.into());
                    continue;
                }
            };
            for entry in Dir::read_from(&directory)? {
                ensure!(!cancel.load(Ordering::Relaxed), "已取消版本查詢");
                let entry = entry?;
                let Ok(name) = entry.file_name().to_str() else {
                    report.unknown.insert(group.into());
                    continue;
                };
                if matches!(name, "." | ".." | ".lock")
                    || entry.file_type() == FileType::RegularFile
                {
                    continue;
                }
                let label = format!("{group}/{}", name.escape_debug());
                if entry.file_type() != FileType::Directory
                    || scan.receipt(&mut report, &base.join(name), &label).is_err()
                {
                    report.unknown.insert(label);
                }
            }
        }
        ensure!(!cancel.load(Ordering::Relaxed), "已取消版本查詢");
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;

    #[test]
    fn workbench_rollback_impact_is_specific_and_rechecked_before_pruning() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let runtime = Runtime::test_manager(temp.path(), "touch unexpected");
        let hash = "a".repeat(64);
        let candidate = runtime.state.join("releases").join(&hash);
        let target = runtime.home.join(".codex/AGENTS.md");
        fs::create_dir_all(target.parent().unwrap())?;
        fs::write(&target, "other")?;
        let receipt = runtime.state.join("instruction-transactions/test");
        fs::create_dir_all(&receipt)?;
        let backup = format!("HARNESS_DEPLOYMENT_ROOT: {}/rules\n", candidate.display());
        fs::write(receipt.join("0.backup"), &backup)?;
        let data = json!({"status":"applied","changes":[{"path":target,"changed":true,"before":{"kind":"file","hash":safe_files::digest(backup.as_bytes())}}]});
        fs::write(receipt.join("receipt.json"), data.to_string())?;
        let mut plan: RetentionPlan = serde_json::from_value(
            json!({"retained":[],"candidates":[{"hash":hash,"bytes":9}],"keep":0,"eligible_bytes":9,"plan_hash":"b".repeat(64),"unknown_references":[]}),
        )?;
        let cancel = AtomicBool::new(false);
        plan.impact = runtime.receipt_impact(&plan, &cancel)?;
        assert_eq!(
            plan.impact.affected["instruction-transactions/test"],
            BTreeSet::from([hash.clone()])
        );
        assert!(plan.impact.unknown.is_empty());
        fs::write(&target, &backup)?;
        assert!(runtime.receipt_impact(&plan, &cancel)?.affected.is_empty());
        assert!(runtime
            .prune(plan)
            .unwrap_err()
            .to_string()
            .contains("收據"));
        assert!(!runtime.home.join("unexpected").exists());
        Ok(())
    }

    #[test]
    fn workbench_rollback_impact_does_not_guess_or_follow_receipt_paths() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let runtime = Runtime::test_manager(temp.path(), "exit 1");
        let hash = "c".repeat(64);
        let receipt = runtime.state.join("skill-transactions/a");
        fs::create_dir_all(&receipt)?;
        let target = runtime.home.join(".claude/skills/example");
        fs::create_dir_all(target.parent().unwrap())?;
        let old = runtime
            .state
            .join("releases")
            .join(&hash)
            .join("skills/example");
        let item = |path: &Path| json!({"changed":true,"path":path,"before":{"kind":"symlink","target":old}});
        let data = json!({"status":"applied","changes":[item(&target),item(Path::new("/not-managed")),{}]});
        fs::write(receipt.join("receipt.json"), data.to_string())?;
        std::os::unix::fs::symlink(&receipt, runtime.state.join("skill-transactions/b"))?;
        let plan: RetentionPlan = serde_json::from_value(
            json!({"retained":[],"candidates":[{"hash":hash,"bytes":0}],"keep":0,"eligible_bytes":0,"plan_hash":"b".repeat(64),"unknown_references":["unknown"]}),
        )?;
        let scan = runtime.receipt_impact(&plan, &AtomicBool::new(false))?;
        assert_eq!(scan.affected.len(), 1);
        assert_eq!(scan.unknown.len(), 2);
        assert!(!plan.can_prune());
        Ok(())
    }

    #[test]
    fn workbench_older_plans_cannot_skip_the_reference_gate() {
        let mut raw = json!({
            "retained": [], "candidates": [{"hash": "a".repeat(64), "bytes": 0}],
            "keep": 0, "eligible_bytes": 0, "plan_hash": "b".repeat(64)
        });
        assert!(serde_json::from_value::<RetentionPlan>(raw.clone()).is_err());
        raw["unknown_references"] = json!([]);
        raw.as_object_mut().unwrap().remove("plan_hash");
        assert!(serde_json::from_value::<RetentionPlan>(raw).is_err());
    }
}

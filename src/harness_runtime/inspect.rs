//! Read only the selected source, registered skills and allowlisted deployment documents.
//! Never launch a CLI or resolve an arbitrary path taken from active.json.
use super::{discovery::is_hash, Runtime, VERSION_PATH};
use crate::{
    harness_source::{is_skill_path, valid_skill_id, Source},
    safe_files,
};
use anyhow::{ensure, Context, Result};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Component, Path, PathBuf},
};

const MAX_DOCUMENT: u64 = 2 * 1024 * 1024;
const MAX_MANIFEST: u64 = 16 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Cli {
    Claude,
    Codex,
    Cursor,
    Antigravity,
}
impl Cli {
    pub const ALL: [Cli; 4] = [Self::Claude, Self::Codex, Self::Cursor, Self::Antigravity];
    fn key(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Cursor => "cursor",
            Self::Antigravity => "antigravity",
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Codex => "Codex",
            Self::Cursor => "Cursor",
            Self::Antigravity => "Antigravity",
        }
    }
    pub(super) fn instruction(self) -> &'static str {
        match self {
            Self::Claude => ".claude/CLAUDE.md",
            Self::Codex => ".codex/AGENTS.md",
            Self::Cursor => ".cursor/rules/90-harness-profile.mdc",
            Self::Antigravity => ".gemini/GEMINI.md",
        }
    }
    pub(super) fn skills(self) -> &'static str {
        match self {
            Self::Claude => ".claude/skills",
            Self::Codex => ".codex/skills",
            Self::Cursor => ".cursor/skills",
            Self::Antigravity => ".gemini/antigravity-cli/skills",
        }
    }
    fn executable(self, home: &Path) -> Option<PathBuf> {
        use std::os::unix::fs::PermissionsExt;
        let names: &[&str] = match self {
            Self::Claude => &["claude"],
            Self::Codex => &["codex"],
            Self::Cursor => &["cursor-agent", "agent"],
            Self::Antigravity => &["agy"],
        };
        let paths = super::discovery::command_path(home);
        let mut candidates = std::env::split_paths(&paths)
            .flat_map(|dir| names.iter().map(move |name| dir.join(name)));
        candidates.find(|p| {
            p.metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        })
    }
}

pub(crate) struct Health {
    pub cli: Cli,
    pub binary: Option<PathBuf>,
    pub instruction: String,
    pub skills: String,
    pub release: Option<String>,
    pub skills_release: Option<String>,
}
pub(crate) struct Inventory {
    pub health: Vec<Health>,
    pub releases: BTreeMap<String, String>,
    pub files: BTreeSet<PathBuf>,
    pub warnings: Vec<String>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Side {
    Source,
    Release(String),
    Live(Cli),
}
pub(crate) struct Change {
    pub line: u32,
    pub added: bool,
    pub text: String,
}
pub(crate) struct Comparison {
    pub changes: Vec<Change>,
    pub removed: u32,
    pub added: u32,
    pub notice: String,
}

fn visible(path: &Path) -> bool {
    if !path
        .components()
        .all(|c| matches!(c,Component::Normal(n) if !n.to_string_lossy().starts_with('.')))
    {
        return false;
    }
    path == Path::new("profiles/harness.json")
        || is_skill_path(path)
        || (["ai_guide", "rules", "cursor-rules"]
            .iter()
            .any(|dir| path.starts_with(dir))
            && matches!(
                path.extension().and_then(|s| s.to_str()),
                Some("md" | "mdc" | "txt")
            ))
}
fn version(entry: &Value, key: &str) -> Option<String> {
    entry[key]
        .as_str()
        .filter(|s| is_hash(s))
        .map(str::to_owned)
}

struct Manifest {
    base: PathBuf,
    files: Value,
}
impl Manifest {
    fn read(&self, path: &Path) -> Result<Option<String>> {
        let key = path.to_str().context("檔名無法辨識")?;
        let Some(entry) = self.files.get(key) else {
            return Ok(None);
        };
        ensure!(entry["kind"] == "file", "快照項目不是一般檔案");
        let text = safe_files::text(&self.base.join(path), MAX_DOCUMENT)?;
        ensure!(
            entry["hash"] == safe_files::digest(text.as_bytes()),
            "內容與快照清單不符"
        );
        Ok(Some(text))
    }
}

impl Runtime {
    fn manifest(&self, hash: &str, expected: Option<&str>) -> Result<Manifest> {
        ensure!(is_hash(hash), "無效的版本識別碼");
        let base = self.state.join("releases").join(hash);
        let text = safe_files::text(&base.join("release.json"), MAX_MANIFEST)?;
        if let Some(expected) = expected {
            ensure!(
                safe_files::digest(text.as_bytes()) == expected,
                "版本清單與登記不符"
            );
        }
        let mut doc: Value = serde_json::from_str(&text)?;
        ensure!(
            doc["hash"] == hash && doc["files"].is_object(),
            "版本清單無效"
        );
        Ok(Manifest {
            base,
            files: doc["files"].take(),
        })
    }

    fn registry(&self) -> Result<Value> {
        let active: Value = serde_json::from_str(&safe_files::text(
            &self.state.join("active.json"),
            MAX_MANIFEST,
        )?)?;
        ensure!(
            active["clis"].is_object() && active["expected"].is_object(),
            "部署登記不完整"
        );
        Ok(active)
    }

    fn instruction_text(&self, active: &Value, cli: Cli) -> Result<(String, bool)> {
        let path = self.home.join(cli.instruction());
        let entry = &active["clis"][cli.key()];
        ensure!(
            entry["instruction"].as_str().map(Path::new) == Some(&path),
            "找不到受管指令"
        );
        if cli == Cli::Cursor && safe_files::link(&self.home.join(".cursor/rules")).is_ok() {
            let id = version(entry, "release_hash").context("缺少指令版本")?;
            let manifest = self.manifest(&id, entry["release_manifest_hash"].as_str())?;
            let link = self.home.join(".cursor/rules");
            ensure!(
                safe_files::link(&link)? == manifest.base.join("cursor-rules"),
                "指令連結不符"
            );
            let text = manifest
                .read(Path::new("cursor-rules/90-harness-profile.mdc"))?
                .context("缺少 Cursor 指令")?;
            return Ok((text, true));
        }
        let text = safe_files::text(&path, MAX_DOCUMENT)?;
        let expected = &active["expected"][path.to_str().context("指令路徑無效")?];
        let matches =
            expected["kind"] == "file" && expected["hash"] == safe_files::digest(text.as_bytes());
        Ok((text, matches))
    }

    fn skill_text(&self, active: &Value, cli: Cli, m: &Manifest, name: &str) -> Result<String> {
        ensure!(valid_skill_id(name), "無效的技能名稱");
        let entry = &active["clis"][cli.key()];
        let root = self.home.join(cli.skills());
        ensure!(
            entry["skills_dir"].as_str().map(Path::new) == Some(&root),
            "技能目錄未登記"
        );
        let storage = entry["skill_storage_dir"]
            .as_str()
            .map(Path::new)
            .unwrap_or(&root);
        if storage != root {
            let native = self
                .state
                .join("native")
                .join(format!("{}-skills", cli.key()));
            ensure!(
                storage == native && safe_files::link(&root)? == native,
                "技能目錄與部署不符"
            );
        }
        let link = storage.join(name);
        let target = safe_files::link(&link)?;
        let expected = &active["expected"][link.to_str().context("技能路徑無效")?];
        ensure!(
            expected["kind"] == "symlink"
                && expected["target"].as_str().map(Path::new) == Some(&target),
            "技能連結已變更"
        );
        let rel = target.strip_prefix(&m.base)?;
        ensure!(
            rel == Path::new("skills").join(name)
                || rel == Path::new("projections").join(cli.key()).join(name),
            "技能來源不明"
        );
        m.read(&rel.join("SKILL.md"))?.context("缺少技能內容")
    }
}

impl Runtime {
    fn health(&self, active: &Value, cli: Cli) -> Health {
        let entry = &active["clis"][cli.key()];
        let release = version(entry, "release_hash");
        let skills_release = version(entry, "skills_release_hash");
        let instruction = match self.instruction_text(active, cli) {
            Ok((_, true)) if release.is_some() => "內容相符".into(),
            Ok(_) => "有差異或缺少登記".into(),
            Err(e) => format!("未確認（{e}）"),
        };
        let skills = (|| -> Result<String> {
            let list = entry["skills"].as_array().context("未登記")?;
            let id = skills_release.as_deref().context("缺少版本")?;
            let manifest = self.manifest(id, entry["skills_release_manifest_hash"].as_str())?;
            let mut matches = 0;
            let mut names = BTreeSet::new();
            for item in list {
                let name = item.as_str().context("技能名稱不完整")?;
                ensure!(names.insert(name), "重複技能");
                if self.skill_text(active, cli, &manifest, name).is_ok() {
                    matches += 1;
                }
            }
            Ok(format!("{matches}/{} 相符", list.len()))
        })()
        .unwrap_or_else(|e| format!("未確認（{e}）"));
        Health {
            cli,
            binary: cli.executable(&self.home),
            instruction,
            skills,
            release,
            skills_release,
        }
    }

    pub(crate) fn inventory(&self) -> Result<Inventory> {
        let mut warnings = Vec::new();
        let registry = self.registry().unwrap_or_else(|e| {
            warnings.push(format!("讀取部署登記失敗。{e}"));
            Value::Null
        });
        let health = Cli::ALL
            .into_iter()
            .map(|cli| self.health(&registry, cli))
            .collect();
        let mut releases = BTreeMap::new();
        let mut files = BTreeSet::new();
        let dir = safe_files::directory(&self.state.join("releases"))?;
        for entry in rustix::fs::Dir::read_from(&dir)? {
            let entry = entry?;
            let Ok(id) = entry.file_name().to_str() else {
                continue;
            };
            if !is_hash(id) {
                continue;
            }
            let manifest = match self.manifest(id, None) {
                Ok(data) => data,
                Err(e) => {
                    warnings.push(format!("{:.12} 版本無法讀取。{e}", id));
                    continue;
                }
            };
            let label = safe_files::text(&manifest.base.join(VERSION_PATH), 1024)
                .ok()
                .filter(|s| s.trim().len() < 100)
                .unwrap_or_default();
            releases.insert(id.to_owned(), format!("{} · {:.12}", label.trim(), id));
            if let Some(map) = manifest.files.as_object() {
                files.extend(map.keys().map(PathBuf::from).filter(|p| visible(p)));
            }
        }
        Ok(Inventory {
            health,
            releases,
            files,
            warnings,
        })
    }

    fn side_text(
        &self,
        source: Option<&Source>,
        side: &Side,
        path: &Path,
        registry: &Value,
    ) -> Result<Option<String>> {
        match side {
            Side::Release(hash) => {
                ensure!(visible(path), "不可比較此路徑");
                self.manifest(hash, None)?.read(path)
            }
            Side::Source => {
                let source = source.context("請先選擇來源專案")?;
                source.ensure_current()?;
                let documents = source.documents()?;
                let Some(doc) = documents.iter().find(|d| d.relative == path) else {
                    ensure!(visible(path), "來源檔案不在可編輯清單內");
                    return Ok(None);
                };
                source.read_for_comparison(doc, MAX_DOCUMENT).map(Some)
            }
            Side::Live(cli) => {
                if path.as_os_str().is_empty() {
                    return Ok(Some(self.instruction_text(registry, *cli)?.0));
                }
                ensure!(is_skill_path(path), "請選擇已安裝的技能");
                let name = path
                    .parent()
                    .and_then(Path::file_name)
                    .and_then(|s| s.to_str())
                    .context("技能名稱無效")?;
                let entry = &registry["clis"][cli.key()];
                let skills = entry["skills"].as_array().context("尚未登記技能")?;
                if !skills.iter().any(|s| s == name) {
                    return Ok(None);
                }
                let hash = version(entry, "skills_release_hash").context("技能未登記")?;
                let manifest =
                    self.manifest(&hash, entry["skills_release_manifest_hash"].as_str())?;
                Ok(Some(self.skill_text(registry, *cli, &manifest, name)?))
            }
        }
    }

    pub(crate) fn compare(
        &self,
        source: Option<&Source>,
        from: &Side,
        to: &Side,
        path: &Path,
    ) -> Result<Comparison> {
        let registry = if matches!(from, Side::Live(_)) || matches!(to, Side::Live(_)) {
            self.registry()?
        } else {
            Value::Null
        };
        let a = self
            .side_text(source, from, path, &registry)
            .context("讀取左側")?;
        let b = self
            .side_text(source, to, path, &registry)
            .context("讀取右側")?;
        ensure!(a.is_some() || b.is_some(), "兩側都沒有這份文件");
        let notice = match (&a, &b) {
            (None, _) => "左側清單沒有這份文件",
            (_, None) => "右側清單沒有這份文件",
            (Some(x), Some(y)) if x.ends_with('\n') != y.ends_with('\n') => "結尾換行不同",
            _ => "",
        };
        use imara_diff::{Algorithm, Diff, InternedInput};
        let (left, right) = (
            a.as_deref().unwrap_or_default(),
            b.as_deref().unwrap_or_default(),
        );
        ensure!(
            left.lines().count() + right.lines().count() <= 200_000,
            "檔案行數超過比較上限"
        );
        let input = InternedInput::new(left, right);
        let mut diff = Diff::compute(Algorithm::Histogram, &input);
        diff.postprocess_lines(&input);
        let mut changes = Vec::new();
        for h in diff.hunks() {
            for (range, lines, added) in [
                (h.before, &input.before, false),
                (h.after, &input.after, true),
            ] {
                for i in range {
                    let text = input.interner[lines[i as usize]]
                        .trim_end_matches('\n')
                        .replace('\r', "␍");
                    changes.push(Change {
                        line: i + 1,
                        added,
                        text,
                    });
                }
            }
        }
        Ok(Comparison {
            changes,
            removed: diff.count_removals(),
            added: diff.count_additions(),
            notice: notice.into(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;

    fn release(runtime: &Runtime, id: &str, body: &str) -> Result<()> {
        let root = runtime.state.join("releases").join(id);
        fs::create_dir_all(root.join("skills/sdlc"))?;
        fs::write(root.join("skills/sdlc/SKILL.md"), body)?;
        fs::write(
            root.join("release.json"),
            json!({"hash":id,"files":{
                "skills/sdlc/SKILL.md":{"hash":safe_files::digest(body.as_bytes()),"kind":"file"}
            }})
            .to_string(),
        )?;
        Ok(())
    }

    #[test]
    fn workbench_snapshot_boundaries_and_line_changes() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let runtime = Runtime::test_manager(temp.path(), "exit 91");
        let a = "a".repeat(64);
        let b = "b".repeat(64);
        let doc = Path::new("skills/sdlc/SKILL.md");
        release(&runtime, &a, "A\nsame\nC\n")?;
        release(&runtime, &b, "X\nsame\nY\n")?;
        let from = Side::Release(a.clone());
        let to = Side::Release(b.clone());
        let diff = runtime.compare(None, &from, &to, doc)?;
        assert_eq!(diff.changes.len(), 4);
        assert_eq!((diff.removed, diff.added), (2, 2));
        assert_eq!(diff.changes.last().unwrap().line, 3);
        assert!(runtime
            .compare(None, &from, &to, Path::new("../active.json"))
            .is_err());
        assert!(runtime
            .compare(None, &Side::Release("../a".into()), &to, doc)
            .is_err());
        let root = runtime.state.join("releases").join(&b);
        fs::write(root.join(doc), "tampered")?;
        assert!(runtime.compare(None, &from, &to, doc).is_err());
        fs::write(root.join(doc), "x".repeat(MAX_DOCUMENT as usize + 1))?;
        assert!(runtime.compare(None, &from, &to, doc).is_err());
        fs::rename(root.join("skills"), root.join("held"))?;
        std::os::unix::fs::symlink(root.join("held"), root.join("skills"))?;
        assert!(runtime.compare(None, &from, &to, doc).is_err());
        Ok(())
    }

    #[test]
    fn workbench_health_and_cross_cli_use_installed_content_without_launching_tools() -> Result<()>
    {
        let temp = tempfile::tempdir()?;
        let runtime = Runtime::test_manager(temp.path(), "touch launched; exit 91");
        let id = "1".repeat(64);
        release(&runtime, &id, "shared")?;
        let mut active = json!({"clis":{},"expected":{}});
        for (cli, text) in [(Cli::Codex, "codex"), (Cli::Claude, "claude")] {
            let path = runtime.home.join(cli.instruction());
            fs::create_dir_all(path.parent().unwrap())?;
            fs::write(&path, text)?;
            let storage = path.parent().unwrap().join("skills");
            fs::create_dir_all(&storage)?;
            let link = storage.join("sdlc");
            let target = runtime.state.join("releases").join(&id).join("skills/sdlc");
            std::os::unix::fs::symlink(&target, &link)?;
            active["clis"][cli.key()] = json!({"release_hash":id,"skills_release_hash":id,"instruction":path,
                "skills":["sdlc"],"skill_storage_dir":storage,"skills_dir":storage});
            active["expected"][path.to_str().unwrap()] =
                json!({"kind":"file","hash":safe_files::digest(text.as_bytes())});
            active["expected"][link.to_str().unwrap()] = json!({"kind":"symlink","target":target});
        }
        fs::write(runtime.state.join("active.json"), active.to_string())?;
        let inventory = runtime.inventory()?;
        assert_eq!(inventory.health.len(), 4);
        let codex = inventory
            .health
            .iter()
            .find(|row| row.cli == Cli::Codex)
            .unwrap();
        assert_eq!(codex.skills, "1/1 相符");
        assert!(codex.instruction.contains("相符"));
        let a = Side::Live(Cli::Codex);
        let b = Side::Live(Cli::Claude);
        assert_eq!(
            runtime.compare(None, &a, &b, Path::new(""))?.changes.len(),
            2
        );
        assert!(runtime
            .compare(None, &a, &b, Path::new("skills/sdlc/SKILL.md"))?
            .changes
            .is_empty());
        fs::remove_file(runtime.home.join(".codex/skills/sdlc"))?;
        assert!(runtime
            .compare(None, &a, &b, Path::new("skills/sdlc/SKILL.md"))
            .is_err());
        fs::remove_file(runtime.home.join(".codex/AGENTS.md"))?;
        std::os::unix::fs::symlink(
            runtime.home.join(".claude/CLAUDE.md"),
            runtime.home.join(".codex/AGENTS.md"),
        )?;
        assert!(runtime.compare(None, &a, &b, Path::new("")).is_err());
        assert!(!runtime.home.join("launched").exists());
        Ok(())
    }
}

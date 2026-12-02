use super::{discovery::is_hash, Identity};
use anyhow::{anyhow, ensure, Context, Result};
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::fmt::Write;

pub(super) fn identity(value: &Value, human: &[u8]) -> Result<Identity> {
    let deployed = value["deployed"]
        .as_object()
        .context("identity 缺少部署登記")?;
    let display = String::from_utf8_lossy(human);
    let words: Vec<_> = display.split_whitespace().collect();
    let mut labels = BTreeMap::new();
    for pair in words.windows(2) {
        if let Some(short) = pair[1].strip_prefix('(').and_then(|s| s.strip_suffix(')')) {
            if short.len() == 12
                && short.bytes().all(|b| b.is_ascii_hexdigit())
                && pair[0].split('.').count() == 4
                && pair[0].bytes().all(|c| c.is_ascii_digit() || c == b'.')
            {
                labels.insert(short, pair[0]);
            }
        }
    }
    let label = |hash: &Value| -> String {
        match hash.as_str() {
            Some(hash) if is_hash(hash) => {
                let short = &hash[..12];
                labels
                    .get(short)
                    .map_or_else(|| short.into(), |version| format!("{version}（{short}）"))
            }
            None if hash.is_null() => "版本未登記".into(),
            _ => "未知".into(),
        }
    };
    let clis = [
        ("claude", "Claude Code"),
        ("codex", "Codex"),
        ("cursor", "Cursor"),
        ("antigravity", "Antigravity"),
    ]
    .into_iter()
    .map(|(key, name)| {
        let Some(entry) = deployed.get(key) else {
            return (name.to_owned(), "未部署".into(), "未部署".into());
        };
        (
            name.to_owned(),
            label(&entry["release_hash"]),
            label(&entry["skills_release_hash"]),
        )
    })
    .collect();
    Ok(Identity {
        tool: label(&value["tool_release"]),
        clis,
    })
}

#[derive(Debug, Deserialize)]
pub(super) struct Preview {
    pub plan_hash: String,
    pub release_hash: String,
    pub noop: bool,
    pub clis: Vec<String>,
    changes: Vec<Change>,
    warnings: Vec<String>,
    #[serde(default)]
    cleanup: BTreeMap<String, String>,
    #[serde(default)]
    skill_changes: BTreeMap<String, SkillChanges>,
}

#[derive(Debug, Deserialize)]
struct SkillChanges {
    add: Vec<String>,
    update: Vec<String>,
    remove: Vec<String>,
    #[serde(default)]
    previous_snapshot_unavailable: bool,
}

#[derive(Debug, Deserialize)]
struct Change {
    path: String,
    changed: bool,
    before: Value,
    after: Value,
}

impl Preview {
    pub(super) fn change_count(&self) -> usize {
        self.changes.iter().filter(|change| change.changed).count()
    }

    pub(super) fn warning_count(&self) -> usize {
        self.warnings.len()
            + self.skill_changes.values().filter(|c| c.previous_snapshot_unavailable).count()
    }
}

pub(super) fn summarize(value: &Value) -> Result<(Preview, String)> {
    let plan: Preview =
        serde_json::from_value(value.clone()).context("無法解讀 harness 發布預覽")?;
    ensure!(
        is_hash(&plan.plan_hash) && is_hash(&plan.release_hash),
        "預覽未提供有效 hash"
    );
    ensure!(!plan.clis.is_empty(), "預覽缺少目標 CLI");
    let changed = plan.change_count();
    ensure!(plan.noop == (changed == 0), "預覽狀態與變更清單不符");
    let mut summary = format!(
        "目標  {}\n候選版本  {}\n預覽識別碼  {}\n變更路徑  {} 個\n",
        plan.clis.join("、"),
        plan.release_hash,
        plan.plan_hash,
        changed
    );
    // Put notices ahead of long file lists when the user opens these details.
    for warning in &plan.warnings {
        writeln!(summary, "提示  {warning}")?;
    }
    for (cli, changes) in &plan.skill_changes {
        if changes.previous_snapshot_unavailable {
            writeln!(summary, "提示  {cli} 上次的技能快照無法取得")?;
        }
    }
    for change in plan.changes.iter().filter(|change| change.changed) {
        let action = match (
            change.before["kind"].as_str(),
            change.after["kind"].as_str(),
        ) {
            (_, Some("absent")) => "移除",
            (Some("absent"), _) => "新增",
            _ => "更新",
        };
        writeln!(summary, "{action}  {}", change.path)?;
    }
    for (path, action) in &plan.cleanup {
        writeln!(summary, "清理（{action}）  {path}")?;
    }
    for (cli, changes) in &plan.skill_changes {
        for (action, names) in [
            ("新增", &changes.add),
            ("更新", &changes.update),
            ("移除", &changes.remove),
        ] {
            if !names.is_empty() {
                writeln!(summary, "技能 {cli}（{action}）  {}", names.join("、"))?;
            }
        }
    }
    if let Some(blockers) = value
        .get("blockers")
        .and_then(Value::as_array)
        .filter(|items| !items.is_empty())
    {
        return Err(anyhow!(
            "管理工具阻擋發布\n{}",
            Value::Array(blockers.clone())
        ));
    }
    Ok((plan, summary))
}

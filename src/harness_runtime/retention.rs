use super::*;
use serde::Deserialize;

#[derive(Debug, Deserialize)]
pub(crate) struct ReleaseEntry {
    pub hash: String,
    pub bytes: u64,
    #[serde(default)]
    pub reasons: Vec<String>,
    #[serde(skip)]
    pub label: Option<String>,
    #[serde(skip)]
    pub modified: Option<std::time::SystemTime>,
    #[serde(skip)]
    pub created: Option<std::time::SystemTime>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct RetentionPlan {
    pub retained: Vec<ReleaseEntry>,
    pub candidates: Vec<ReleaseEntry>,
    pub eligible_bytes: u64,
    pub unknown_references: Vec<String>,
    plan_hash: String,
    pub keep: u32,
}

impl RetentionPlan {
    pub fn can_prune(&self) -> bool {
        !self.candidates.is_empty() && self.unknown_references.is_empty()
    }
}

impl Runtime {
    #[cfg(test)]
    pub(crate) fn retention_plan(&self) -> Result<RetentionPlan> {
        self.retention_plan_with_keep(0)
    }

    pub(crate) fn retention_plan_with_keep(&self, keep: u32) -> Result<RetentionPlan> {
        ensure!([0, 1, 3, 5].contains(&keep), "不支援的保留數量");
        let keep_arg = keep.to_string();
        let value = self.checked(None, ["retention", "plan", "--keep", &keep_arg])?;
        let mut plan: RetentionPlan = serde_json::from_value(value)?;
        ensure!(plan.keep == keep, "清理預覽的保留數量不符");
        for entry in plan.retained.iter_mut().chain(plan.candidates.iter_mut()) {
            ensure!(discovery::is_hash(&entry.hash), "版本識別碼無效");
            let root = self.state.join("releases").join(&entry.hash);
            let Ok(metadata) = std::fs::symlink_metadata(&root) else {
                continue;
            };
            if !metadata.is_dir() {
                continue;
            }
            entry.created = metadata.created().ok();
            entry.modified = metadata.modified().ok();
            if !std::fs::symlink_metadata(root.join(VERSION_PATH))
                .is_ok_and(|m| m.is_file() && m.len() <= 1024)
            {
                continue;
            }
            entry.label = std::fs::read_to_string(root.join(VERSION_PATH))
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty() && s.len() < 100);
        }
        ensure!(
            discovery::is_hash(&plan.plan_hash),
            "清理預覽缺少有效識別碼"
        );
        Ok(plan)
    }

    pub(crate) fn prune(&self, plan: RetentionPlan) -> Result<u64> {
        ensure!(plan.can_prune(), "沒有可清理的版本");
        let keep = plan.keep.to_string();
        let result = self
            .checked(
                None,
                [
                    "retention",
                    "prune",
                    "--keep",
                    &keep,
                    "--expected-plan",
                    &plan.plan_hash,
                    "--execute",
                ],
            )
            .context("清理未完成，請重新查詢版本")?;
        if let Some(error) = result["cleanup_error"].as_str() {
            bail!("仍有檔案未清除：{error}");
        }
        ensure!(
            result["status"] == "pruned",
            "清理未完成：{}",
            diagnostic(&result)
        );
        result["deleted_bytes"]
            .as_u64()
            .context("管理工具未回報清理大小")
    }
}

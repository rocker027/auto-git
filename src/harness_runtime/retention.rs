use super::*;
use serde::Deserialize;

#[derive(Debug, Deserialize)]
pub(crate) struct ReleaseEntry {
    pub hash: String,
    pub bytes: u64,
}

#[derive(Debug, Deserialize)]
pub(crate) struct RetentionPlan {
    pub retained: Vec<ReleaseEntry>,
    pub candidates: Vec<ReleaseEntry>,
    pub eligible_bytes: u64,
    pub unknown_references: Vec<String>,
    plan_hash: String,
}

impl RetentionPlan {
    pub fn can_prune(&self) -> bool {
        !self.candidates.is_empty() && self.unknown_references.is_empty()
    }
}

impl Runtime {
    pub(crate) fn retention_plan(&self) -> Result<RetentionPlan> {
        let value = self.checked(None, ["retention", "plan", "--keep", "0"])?;
        let plan: RetentionPlan = serde_json::from_value(value)?;
        ensure!(
            discovery::is_hash(&plan.plan_hash),
            "清理預覽缺少有效識別碼"
        );
        Ok(plan)
    }

    pub(crate) fn prune(&self, plan: RetentionPlan) -> Result<u64> {
        ensure!(plan.can_prune(), "沒有可清理的版本");
        let result = self
            .checked(
                None,
                [
                    "retention",
                    "prune",
                    "--keep",
                    "0",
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

use super::retention::run_json;
use super::{diagnostic, Runtime};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const STORAGE_TIMEOUT: Duration = Duration::from_secs(300);
const LARGEST_TASK_COUNT: usize = 5;
const STORAGE_TOOL: &str = "tools/harness_runtime/storage_retention.py";
const PARTIAL_EXIT_CODE: i32 = 2;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiskSpace {
    pub free_bytes: u64,
    pub total_bytes: u64,
    pub is_low: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskUsage {
    pub task: String,
    pub bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PruneSummary {
    pub is_complete: bool,
    pub file_count: u64,
    pub bytes: u64,
    pub eligible_tasks: Vec<String>,
    pub waiting_count: usize,
    pub blocked_count: usize,
    pub next_due: Option<SystemTime>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageOverview {
    pub disk: Option<DiskSpace>,
    pub evidence_bytes: u64,
    pub largest_tasks: Vec<TaskUsage>,
    pub finding_count: u64,
    pub prune: Result<PruneSummary, String>,
}

impl StorageOverview {
    fn from_audit(audit: &Value, prune: Result<PruneSummary, String>) -> Result<Self> {
        let summary = &audit["summary"];
        let tasks = audit["tasks"].as_array().context("空間稽核缺少任務清單")?;
        let mut largest_tasks: Vec<TaskUsage> = tasks
            .iter()
            .filter_map(|task| {
                Some(TaskUsage {
                    task: task["key"].as_str()?.to_owned(),
                    bytes: task["allocated_bytes"].as_u64()?,
                })
            })
            .collect();
        largest_tasks.sort_by_key(|usage| std::cmp::Reverse(usage.bytes));
        largest_tasks.truncate(LARGEST_TASK_COUNT);
        Ok(Self {
            disk: disk_space(&audit["disk_capacity"]),
            evidence_bytes: summary["total_evidence_allocated_bytes"]
                .as_u64()
                .context("空間稽核缺少證據總量")?,
            largest_tasks,
            finding_count: summary["finding_count"].as_u64().unwrap_or_default(),
            prune,
        })
    }
}

fn disk_space(capacity: &Value) -> Option<DiskSpace> {
    Some(DiskSpace {
        free_bytes: capacity["free_bytes"].as_u64()?,
        total_bytes: capacity["total_bytes"].as_u64()?,
        is_low: capacity["status"] == "LOW",
    })
}

fn prune_summary(plan: &Value) -> Result<PruneSummary> {
    ensure!(
        plan["read_only"] == true,
        "刪除預覽未標示為唯讀，已停止讀取"
    );
    let tasks = plan["tasks"].as_array().context("刪除預覽缺少任務清單")?;
    let with_reason =
        |reason: &'static str| tasks.iter().filter(move |task| task["reason"] == reason);
    Ok(PruneSummary {
        is_complete: plan["status"] == "ok",
        file_count: plan["file_count"].as_u64().context("刪除預覽缺少檔案數")?,
        bytes: plan["bytes"].as_u64().context("刪除預覽缺少大小")?,
        eligible_tasks: with_reason("eligible")
            .filter_map(|task| task["task"].as_str().map(str::to_owned))
            .collect(),
        waiting_count: with_reason("waiting").count(),
        blocked_count: with_reason("blocked").count(),
        next_due: with_reason("waiting")
            .filter_map(|task| task["eligible_at_ns"].as_u64())
            .min()
            .map(|nanos| UNIX_EPOCH + Duration::from_nanos(nanos)),
    })
}

impl Runtime {
    pub fn storage_overview(&self, cancel: &AtomicBool) -> Result<StorageOverview> {
        ensure!(
            self.root.join(STORAGE_TOOL).is_file(),
            "目前部署的 Harness 尚未提供證據空間查詢，請先發布包含 storage 指令的版本。"
        );
        let (audit, status) = run_json(
            self.home_command().args(["storage", "audit", "--json"]),
            "空間稽核",
            cancel,
            STORAGE_TIMEOUT,
        )?;
        ensure!(status.success(), "{}", diagnostic(&audit));
        ensure!(
            audit["read_only"] == true,
            "空間稽核未標示為唯讀，已停止讀取"
        );
        let prune = self
            .prune_preview(cancel)
            .map_err(|error| format!("{error:#}"));
        ensure!(!cancel.load(Ordering::Relaxed), "已取消空間查詢");
        StorageOverview::from_audit(&audit, prune)
    }

    fn prune_preview(&self, cancel: &AtomicBool) -> Result<PruneSummary> {
        let (plan, status) = run_json(
            self.home_command()
                .args(["storage", "prune-plan", "--json"]),
            "刪除預覽",
            cancel,
            STORAGE_TIMEOUT,
        )?;
        let accepted = match plan["status"].as_str() {
            Some("ok") => status.success(),
            Some("partial") => status.code() == Some(PARTIAL_EXIT_CODE),
            _ => false,
        };
        ensure!(accepted, "刪除預覽未完成。{}", diagnostic(&plan));
        prune_summary(&plan)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;
    use std::path::Path;

    fn audit_report(free_status: &str) -> Value {
        json!({
            "read_only": true,
            "disk_capacity": {"free_bytes": 5, "total_bytes": 100, "status": free_status},
            "summary": {"total_evidence_allocated_bytes": 900, "finding_count": 4},
            "tasks": (0..7).map(|n| json!({"key": format!("evidence/t{n}"), "allocated_bytes": n * 10})).collect::<Vec<_>>()
        })
    }

    fn prune_report(status: &str) -> Value {
        json!({
            "read_only": true, "status": status, "file_count": 3, "bytes": 2048,
            "tasks": [
                {"task": "evidence/old", "reason": "eligible"},
                {"task": "evidence/later", "reason": "waiting", "eligible_at_ns": 2_000_000_000_u64},
                {"task": "evidence/soon", "reason": "waiting", "eligible_at_ns": 1_000_000_000_u64},
                {"task": "evidence/bad", "reason": "blocked", "error": "x"},
                {"task": "evidence/none", "reason": "no_candidates"}
            ]
        })
    }

    fn fixture_runtime(dir: &Path, prune: &Value, prune_exit: i32, audit_exit: i32) -> Runtime {
        fs::create_dir_all(dir.join("tools/harness_runtime")).unwrap();
        fs::write(dir.join(STORAGE_TOOL), "").unwrap();
        fs::write(dir.join("audit.json"), audit_report("LOW").to_string()).unwrap();
        fs::write(dir.join("prune.json"), prune.to_string()).unwrap();
        Runtime::test_manager(
            dir,
            &format!(
                r#"case "$*" in
                  *"--state"*) echo '{{"error":"storage rejects --state"}}'; exit 7 ;;
                  *"storage audit --json"*) cat audit.json; exit {audit_exit} ;;
                  *"storage prune-plan --json"*) touch prune-ran; cat prune.json; exit {prune_exit} ;;
                  *) exit 9 ;;
                esac"#
            ),
        )
    }

    #[test]
    fn partial_preview_is_summarized_with_the_largest_tasks_and_earliest_due_date() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = fixture_runtime(dir.path(), &prune_report("partial"), 2, 0);
        let overview = runtime.storage_overview(&AtomicBool::new(false)).unwrap();
        assert_eq!(
            overview.disk,
            Some(DiskSpace {
                free_bytes: 5,
                total_bytes: 100,
                is_low: true
            })
        );
        assert_eq!(overview.evidence_bytes, 900);
        assert_eq!(overview.finding_count, 4);
        let largest: Vec<_> = overview.largest_tasks.iter().map(|t| t.bytes).collect();
        assert_eq!(largest, vec![60, 50, 40, 30, 20]);
        let prune = overview.prune.unwrap();
        assert!(!prune.is_complete);
        assert_eq!((prune.file_count, prune.bytes), (3, 2048));
        assert_eq!(prune.eligible_tasks, vec!["evidence/old".to_owned()]);
        assert_eq!((prune.waiting_count, prune.blocked_count), (2, 1));
        assert_eq!(prune.next_due, Some(UNIX_EPOCH + Duration::from_secs(1)));
    }

    #[test]
    fn invalid_or_mismatched_previews_keep_the_audit_but_report_the_preview_error() {
        for (status, exit) in [("invalid", 2), ("partial", 0), ("ok", 2)] {
            let dir = tempfile::tempdir().unwrap();
            let runtime = fixture_runtime(dir.path(), &prune_report(status), exit, 0);
            let overview = runtime.storage_overview(&AtomicBool::new(false)).unwrap();
            assert_eq!(overview.evidence_bytes, 900, "{status}/{exit}");
            assert!(overview.prune.is_err(), "{status}/{exit}");
        }
    }

    #[test]
    fn reports_not_marked_read_only_are_rejected_before_the_next_command() {
        let dir = tempfile::tempdir().unwrap();
        let mut writable = prune_report("ok");
        writable["read_only"] = json!(false);
        let runtime = fixture_runtime(dir.path(), &writable, 0, 0);
        let prune_error = runtime
            .storage_overview(&AtomicBool::new(false))
            .unwrap()
            .prune
            .unwrap_err();
        assert!(prune_error.contains("唯讀"));
        fs::remove_file(dir.path().join("prune-ran")).unwrap();
        let mut audit = audit_report("OK");
        audit["read_only"] = json!(false);
        fs::write(dir.path().join("audit.json"), audit.to_string()).unwrap();
        let error = runtime
            .storage_overview(&AtomicBool::new(false))
            .unwrap_err();
        assert!(error.to_string().contains("唯讀"));
        assert!(!dir.path().join("prune-ran").exists());
    }

    #[test]
    fn releases_without_storage_commands_fail_before_running_the_manager() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = Runtime::test_manager(dir.path(), "touch ran");
        let error = runtime
            .storage_overview(&AtomicBool::new(false))
            .unwrap_err();
        assert!(error.to_string().contains("storage"));
        assert!(!dir.path().join("ran").exists());
    }

    #[test]
    fn a_failed_audit_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = fixture_runtime(dir.path(), &prune_report("ok"), 0, 2);
        fs::write(
            dir.path().join("audit.json"),
            r#"{"error":"boom","status":"invalid"}"#,
        )
        .unwrap();
        let error = runtime
            .storage_overview(&AtomicBool::new(false))
            .unwrap_err();
        assert!(format!("{error:#}").contains("boom"));
    }

    #[test]
    #[ignore = "requires an installed harness that provides storage commands"]
    fn installed_manager_reports_a_read_only_storage_overview() -> Result<()> {
        let overview = Runtime::discover()?.storage_overview(&AtomicBool::new(false))?;
        assert!(overview.evidence_bytes > 0);
        assert!(overview.disk.is_some());
        let prune = overview.prune.map_err(anyhow::Error::msg)?;
        assert!(prune.eligible_tasks.len() <= prune.file_count as usize);
        Ok(())
    }
}

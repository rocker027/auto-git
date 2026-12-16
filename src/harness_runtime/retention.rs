use super::*;
use crate::git_push::{own_process_group, stop_with_helpers};
use serde::Deserialize;
use std::io::{BufReader, Read, Seek};
use std::process::{ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const QUERY_TIMEOUT: Duration = Duration::from_secs(180);

// Use anonymous files so neither output stream can fill a pipe while we poll
// for cancellation. Only read-only commands take this path.
pub(super) fn run_json(
    command: &mut Command,
    label: &str,
    cancel: &AtomicBool,
    timeout: Duration,
) -> Result<(Value, ExitStatus)> {
    ensure!(!cancel.load(Ordering::Relaxed), "已取消{label}");
    let mut stdout = tempfile::tempfile()?;
    let mut stderr = tempfile::tempfile()?;
    own_process_group(command);
    let mut child = command
        .stdin(Stdio::null())
        .stdout(stdout.try_clone()?)
        .stderr(stderr.try_clone()?)
        .spawn()
        .with_context(|| format!("無法啟動{label}"))?;
    let started = Instant::now();
    let status = loop {
        if cancel.load(Ordering::Relaxed) || started.elapsed() >= timeout {
            stop_with_helpers(&mut child);
            ensure!(!cancel.load(Ordering::Relaxed), "已取消{label}");
            bail!("{label}超過 {} 秒，已停止。請稍後再試。", timeout.as_secs());
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => std::thread::sleep(Duration::from_millis(40)),
            Err(error) => {
                stop_with_helpers(&mut child);
                return Err(error).with_context(|| format!("無法取得{label}狀態"));
            }
        }
    };
    stdout.rewind()?;
    let value = serde_json::from_reader(BufReader::new(stdout)).with_context(|| {
        let mut detail = Vec::new();
        let _ = stderr
            .rewind()
            .and_then(|()| stderr.take(4096).read_to_end(&mut detail));
        format!(
            "{label}未傳回有效 JSON（{status}）\n{}",
            String::from_utf8_lossy(&detail).trim()
        )
    })?;
    Ok((value, status))
}

fn run_query(command: &mut Command, cancel: &AtomicBool, timeout: Duration) -> Result<Value> {
    let (value, status) = run_json(command, "版本查詢", cancel, timeout)?;
    ensure!(status.success(), "{}", diagnostic(&value));
    Ok(value)
}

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
    #[serde(skip)]
    pub impact: receipts::Impact,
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
        self.query_retention(keep, &AtomicBool::new(false))
    }

    pub(crate) fn query_retention(&self, keep: u32, cancel: &AtomicBool) -> Result<RetentionPlan> {
        ensure!([0, 1, 3, 5].contains(&keep), "不支援的保留數量");
        let keep_arg = keep.to_string();
        let value = run_query(
            self.command(None)
                .args(["retention", "plan", "--keep", &keep_arg]),
            cancel,
            QUERY_TIMEOUT,
        )?;
        let mut plan: RetentionPlan = serde_json::from_value(value)?;
        ensure!(plan.keep == keep, "清理預覽的保留數量不符");
        for entry in plan.retained.iter_mut().chain(plan.candidates.iter_mut()) {
            ensure!(!cancel.load(Ordering::Relaxed), "已取消版本查詢");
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
            entry.label = crate::safe_files::text(&root.join(VERSION_PATH), 1024)
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty() && s.len() < 100);
        }
        ensure!(
            discovery::is_hash(&plan.plan_hash),
            "清理預覽缺少有效識別碼"
        );
        plan.impact = self.receipt_impact(&plan, cancel)?;
        Ok(plan)
    }

    pub(crate) fn prune(&self, plan: RetentionPlan) -> Result<u64> {
        ensure!(plan.can_prune(), "沒有可清理的版本");
        ensure!(
            self.receipt_impact(&plan, &AtomicBool::new(false))? == plan.impact,
            "收據或影響清單已變更，請重新查詢"
        );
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

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn timeout_reaps_the_manager_and_its_helper() {
        let dir = tempfile::tempdir().unwrap();
        let mut cmd = Command::new("sh");
        cmd.current_dir(dir.path())
            .args(["-c", "echo $$ > manager; sleep 30 & echo $! > helper; wait"]);
        let error = run_query(
            &mut cmd,
            &AtomicBool::new(false),
            Duration::from_millis(500),
        )
        .unwrap_err();
        assert!(error.to_string().contains("已停止"));
        for name in ["manager", "helper"] {
            let pid = std::fs::read_to_string(dir.path().join(name)).unwrap();
            let until = Instant::now() + Duration::from_secs(3);
            while Command::new("/bin/kill")
                .args(["-0", pid.trim()])
                .output()
                .unwrap()
                .status
                .success()
            {
                assert!(Instant::now() < until, "{name} is still running");
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }

    #[test]
    fn large_output_does_not_block_and_invalid_or_failed_results_are_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = Runtime::test_manager(
            dir.path(),
            r#"
            head -c 200000 /dev/zero >&2
            head -c 200000 /dev/zero | tr '\000' ' '
            cat response.json
            test ! -f fail
        "#,
        );
        let response = dir.path().join("response.json");
        std::fs::write(
            &response,
            serde_json::json!({
                "keep":3, "plan_hash":"a".repeat(64), "unknown_references":[],
                "retained":[], "candidates":[], "eligible_bytes":0
            })
            .to_string(),
        )
        .unwrap();
        assert_eq!(runtime.retention_plan_with_keep(3).unwrap().keep, 3);
        assert!(runtime.retention_plan_with_keep(1).is_err());
        std::fs::write(dir.path().join("fail"), "").unwrap();
        assert!(runtime.retention_plan_with_keep(3).is_err());
        std::fs::write(response, b"not json").unwrap();
        assert!(runtime
            .retention_plan_with_keep(3)
            .unwrap_err()
            .to_string()
            .contains("JSON"));
    }
}

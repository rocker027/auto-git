//! One independently cancellable, read-only version lookup. The foreground job
//! slot remains available for opening a document or previewing a change.
use super::{HarnessApp, Notice, RetentionPlan, Runtime};
use anyhow::{anyhow, Result};
use eframe::egui;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

pub(super) struct VersionLookup {
    started: Instant,
    cancel: Arc<AtomicBool>,
    worker: Option<JoinHandle<Result<RetentionPlan>>>,
}

impl VersionLookup {
    fn start(runtime: Runtime, keep: u32) -> Self {
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = Arc::clone(&cancel);
        Self {
            started: Instant::now(),
            cancel,
            worker: Some(thread::spawn(move || runtime.query_retention(keep, &stop))),
        }
    }

    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    fn request_cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    fn try_finish(&mut self) -> Option<Result<RetentionPlan>> {
        if !self.worker.as_ref()?.is_finished() {
            return None;
        }
        Some(
            self.worker
                .take()?
                .join()
                .unwrap_or_else(|_| Err(anyhow!("版本查詢意外中斷，請重新查詢。"))),
        )
    }
}

impl Drop for VersionLookup {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.take() {
            self.request_cancel();
            let _ = worker.join();
        }
    }
}

impl HarnessApp {
    pub(super) fn start_lookup(&mut self) {
        if self.busy() || self.confirm.is_some() {
            return;
        }
        let Some(runtime) = self.runtime.clone() else {
            return;
        };
        self.retention = None;
        self.lookup_notice = None;
        self.notice = None;
        self.lookup = Some(VersionLookup::start(runtime, self.retention_keep));
    }

    pub(super) fn poll_lookup(&mut self) {
        let Some(lookup) = &mut self.lookup else {
            return;
        };
        let Some(outcome) = lookup.try_finish() else {
            return;
        };
        // A cancel click still wins if the manager finished between two frames.
        let cancelled = lookup.cancelled();
        self.lookup = None;
        self.lookup_notice = match outcome {
            _ if cancelled => Some(Notice {
                text: "已取消版本查詢。".into(),
                error: false,
            }),
            Ok(plan) if plan.keep == self.retention_keep => {
                self.retention = Some(plan);
                None
            }
            Ok(_) => Some(Notice {
                text: "保留數量已變更，請重新查詢。".into(),
                error: true,
            }),
            Err(err) => Some(Notice {
                text: format!("查詢失敗。{err:#}"),
                error: true,
            }),
        };
    }

    pub(super) fn show_lookup_progress(&self, ctx: &egui::Context) {
        let Some(lookup) = &self.lookup else { return };
        ctx.request_repaint_after(Duration::from_millis(150));
        let panel = egui::Frame::new()
            .fill(crate::theme::palette(ctx.style().visuals.dark_mode).background)
            .inner_margin(egui::Margin::symmetric(20, 4));
        egui::TopBottomPanel::top("version-lookup")
            .frame(panel)
            .show(ctx, |ui| {
                crate::theme::centered_column(ui, super::views::SETTINGS_MAX_WIDTH, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.add(egui::Spinner::new().size(16.0));
                        let seconds = lookup.started.elapsed().as_secs();
                        ui.label(format!("正在查詢本機版本 · 已等待 {seconds} 秒"));
                        let cancelling = lookup.cancelled();
                        let label = if cancelling {
                            "正在取消…"
                        } else {
                            "取消查詢"
                        };
                        if ui
                            .add_enabled(!cancelling, egui::Button::new(label))
                            .clicked()
                        {
                            lookup.request_cancel();
                        }
                        ui.small(
                            "仍可瀏覽和預覽。為避免版本變動，暫停修改設定、套用、還原和清理。",
                        );
                    });
                });
            });
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn fixture() -> (tempfile::TempDir, HarnessApp) {
        let dir = tempfile::tempdir().unwrap();
        let mut app = HarnessApp::empty(None);
        app.runtime = Some(Runtime::test_manager(dir.path(), "cat plan.json"));
        std::fs::write(
            dir.path().join("plan.json"),
            serde_json::json!({
                "keep":3,"plan_hash":"a".repeat(64),"unknown_references":[],
                "retained":[],"candidates":[{"hash":"b".repeat(64),"bytes":1}],"eligible_bytes":1
            })
            .to_string(),
        )
        .unwrap();
        (dir, app)
    }

    fn wait_for_manager(app: &HarnessApp) -> &VersionLookup {
        let lookup = app.lookup.as_ref().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !lookup.worker.as_ref().unwrap().is_finished() {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(10));
        }
        lookup
    }

    #[test]
    fn cancellation_after_success_and_changed_keep_never_authorize_cleanup() {
        let (_dir, mut app) = fixture();
        app.start_lookup();
        wait_for_manager(&app);
        app.poll();
        assert!(app.retention.as_ref().is_some_and(RetentionPlan::can_prune));

        app.start_lookup();
        assert!(app.retention.is_none());
        wait_for_manager(&app).request_cancel();
        app.start_lookup();
        assert!(
            app.lookup.as_ref().unwrap().cancelled(),
            "must not overlap workers"
        );
        app.poll();
        assert!(app.retention.is_none() && !app.busy());
        assert!(app.lookup_notice.as_ref().unwrap().text.contains("取消"));

        app.start_lookup();
        wait_for_manager(&app);
        app.retention_keep = 5;
        app.poll();
        assert!(app.retention.is_none() && !app.busy());
        assert!(app.lookup_notice.as_ref().unwrap().error);
    }

    #[test]
    fn quitting_during_a_lookup_stops_the_manager_instead_of_leaving_a_child() {
        let (dir, mut app) = fixture();
        app.runtime = Some(Runtime::test_manager(
            dir.path(),
            "echo $$ > pid; exec sleep 10",
        ));
        app.start_lookup();
        let start = Instant::now();
        let pid = loop {
            if let Ok(pid) = std::fs::read_to_string(dir.path().join("pid")) {
                if !pid.trim().is_empty() {
                    break pid;
                }
            }
            assert!(start.elapsed() < Duration::from_secs(3));
            thread::sleep(Duration::from_millis(10));
        };
        assert!(!app.exit_busy());
        app.finish_notes();
        assert!(!app.busy());
        assert!(start.elapsed() < Duration::from_secs(4));
        assert!(!std::process::Command::new("/bin/kill")
            .args(["-0", pid.trim()])
            .output()
            .unwrap()
            .status
            .success());
    }
}

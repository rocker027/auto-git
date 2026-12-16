use super::HarnessApp;
use crate::harness_runtime::{DiskSpace, PruneSummary, StorageOverview};
use crate::storage_watch::{size_label, WatchView, CANDIDATE_ALERT_BYTES};
use crate::widgets::secondary_label;
use eframe::egui::{self, Button, Ui};
use std::time::{Duration, SystemTime};

const REFRESH_WHILE_CHECKING: Duration = Duration::from_millis(500);

impl HarnessApp {
    pub(super) fn evidence_storage(&mut self, ui: &mut Ui) {
        let Some(watch) = &self.storage else { return };
        let view = watch.view();
        egui::CollapsingHeader::new("證據空間與提醒").show(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                if view.is_checking {
                    ui.add(egui::Spinner::new().size(14.0));
                    ui.label("正在檢查證據空間…");
                    ui.ctx().request_repaint_after(REFRESH_WHILE_CHECKING);
                } else if ui.add(Button::new("立即檢查")).clicked() {
                    watch.request_check();
                    ui.ctx().request_repaint_after(REFRESH_WHILE_CHECKING);
                }
                let mut is_enabled = !view.record.is_paused;
                if ui.checkbox(&mut is_enabled, "每天自動檢查並提醒").changed() {
                    watch.set_paused(!is_enabled);
                }
            });
            secondary_label(
                ui,
                &format!(
                    "只讀取空間稽核與刪除預覽，不會刪除或封存檔案。磁碟空間偏低，或到期的原始媒體達 {} 時發出通知。",
                    size_label(CANDIDATE_ALERT_BYTES)
                ),
            );
            show_watch_result(ui, &view);
        });
    }
}

fn show_watch_result(ui: &mut Ui, view: &WatchView) {
    if let Some(error) = &view.error {
        ui.colored_label(ui.visuals().warn_fg_color, format!("檢查未完成。{error}"));
    }
    let (Some(checked_at), Some(overview)) = (view.record.checked_at, &view.record.latest) else {
        ui.label("尚未檢查。");
        return;
    };
    secondary_label(ui, &format!("上次檢查　{}", local_time(checked_at)));
    show_usage(ui, overview);
    match &overview.prune {
        Ok(prune) => show_prune(ui, prune),
        Err(error) => {
            ui.colored_label(ui.visuals().warn_fg_color, format!("刪除預覽失敗。{error}"));
        }
    }
    secondary_label(
        ui,
        "清理仍須用 Harness CLI 預覽後手動確認，步驟見 Harness 的 docs/harness/evidence-storage.md。",
    );
}

fn show_disk(ui: &mut Ui, disk: Option<&DiskSpace>) {
    let Some(disk) = disk else {
        ui.colored_label(ui.visuals().warn_fg_color, "無法讀取磁碟容量。");
        return;
    };
    let text = format!(
        "磁碟剩餘　{}／共 {}",
        size_label(disk.free_bytes),
        size_label(disk.total_bytes)
    );
    if disk.is_low {
        ui.colored_label(ui.visuals().warn_fg_color, format!("{text}　空間偏低"));
    } else {
        ui.label(text);
    }
}

fn show_usage(ui: &mut Ui, overview: &StorageOverview) {
    show_disk(ui, overview.disk.as_ref());
    ui.label(format!(
        "證據區合計　{}　·　稽核提醒 {} 則",
        size_label(overview.evidence_bytes),
        overview.finding_count
    ));
    if overview.largest_tasks.is_empty() {
        return;
    }
    ui.collapsing("占用最多的任務", |ui| {
        for usage in &overview.largest_tasks {
            ui.label(format!("{}　{}", size_label(usage.bytes), usage.task));
        }
    });
}

fn show_prune(ui: &mut Ui, prune: &PruneSummary) {
    ui.label(format!(
        "已到保存期限的原始媒體　{} 檔　·　{}　·　{} 個任務",
        prune.file_count,
        size_label(prune.bytes),
        prune.eligible_tasks.len()
    ));
    if !prune.eligible_tasks.is_empty() {
        ui.collapsing("到期的任務", |ui| {
            for task in &prune.eligible_tasks {
                ui.label(task);
            }
        });
    }
    let mut waiting = format!("尚未到期的任務 {} 個", prune.waiting_count);
    if let Some(due) = prune.next_due {
        waiting.push_str(&format!("，最早於 {} 到期", local_time(due)));
    }
    secondary_label(ui, &waiting);
    if !prune.is_complete {
        ui.colored_label(
            ui.visuals().warn_fg_color,
            format!(
                "有 {} 個目錄無法安全判定，已保留且不列入統計。",
                prune.blocked_count
            ),
        );
    }
}

fn local_time(at: SystemTime) -> String {
    chrono::DateTime::<chrono::Local>::from(at)
        .format("%Y-%m-%d %H:%M")
        .to_string()
}

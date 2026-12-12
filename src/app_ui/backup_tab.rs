//! Main-pane Git backup workspace: status hero card, schedule, remote sync and folder list.

use super::NoteSyncApp;
use crate::git_push::PushOutcome;
use crate::labels::folder_label;
use crate::scheduler::{BackupReport, FolderPush};
use crate::status::{StatusLine, Tone};
use crate::theme;
use crate::widgets;
use eframe::egui::{self, vec2, RichText, Sense, Stroke};
use std::path::Path;

const BACKUP_MAX_WIDTH: f32 = 680.0;
const FOLDER_INNER_HEIGHT: f32 = 26.0;
const REMOVE_HINT: &str = "從備份清單移除，資料夾和檔案會保留。";

impl NoteSyncApp {
    pub(super) fn show_backup_workspace(&mut self, ui: &mut egui::Ui, line: &StatusLine) {
        egui::ScrollArea::vertical()
            .id_salt("backup-tab")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                theme::centered_column(ui, BACKUP_MAX_WIDTH, |ui| {
                    ui.spacing_mut().item_spacing.y = 10.0;
                    self.show_local_backup_card(ui, line);
                    self.show_remote_backup_card(ui);
                    self.show_folders_card(ui);
                });
            });
    }

    fn show_local_backup_card(&mut self, ui: &mut egui::Ui, line: &StatusLine) {
        theme::section_card(ui).inner_margin(14).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 8.0;
            let row_width = ui.available_width();
            ui.allocate_ui_with_layout(
                vec2(row_width, 30.0),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    let left_width = (row_width - 96.0).max(120.0);
                    ui.allocate_ui_with_layout(
                        vec2(left_width, 30.0),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.set_min_width(left_width);
                            ui.label(RichText::new("本機備份").size(16.5).strong());
                        },
                    );
                    self.show_backup_now(ui);
                },
            );
            show_backup_status(ui, line);
            if let Some(report) = self.scheduler.last_report() {
                let roots = self.folders();
                if roots.len() > 1 && report.folders.iter().map(|(p, _)| p).eq(roots.iter()) {
                    let local = crate::scheduler::pushable_folders(&report).len();
                    let pushed = report
                        .pushes
                        .iter()
                        .filter(|(_, r)| {
                            matches!(
                                r,
                                FolderPush::Done(
                                    PushOutcome::Pushed { .. } | PushOutcome::UpToDate
                                )
                            )
                        })
                        .count();
                    ui.small(format!(
                        "上次本機檢查完成 {local}/{}　遠端完成 {pushed}/{}",
                        roots.len(),
                        roots.len()
                    ));
                }
            }
            self.show_ai_panel(ui);
            ui.separator();
            self.show_schedule_row(ui);
        });
    }

    fn show_schedule_row(&mut self, ui: &mut egui::Ui) {
        let mut automatic = !self.scheduler.is_paused();
        let (seconds, individual) = {
            let config = self.config.lock().unwrap();
            let individual = config.policies.iter().any(|p| {
                config.folders.contains(&p.folder) && (p.paused || p.interval_secs.is_some())
            });
            (config.check_interval().as_secs(), individual)
        };
        let interval = if seconds.is_multiple_of(60) {
            format!("{} 分鐘", seconds / 60)
        } else {
            format!("{seconds} 秒")
        };
        let caption = if automatic && individual {
            format!("預設每 {interval} 檢查，各資料夾依自己的排程執行。")
        } else if automatic {
            let remaining = self
                .scheduler
                .last_report()
                .and_then(|r| r.started_at.elapsed().ok())
                .map(|elapsed| seconds.saturating_sub(elapsed.as_secs()));
            match remaining {
                Some(n)
                    if n > 0 && !self.scheduler.is_running() && !self.scheduler.is_pushing() =>
                {
                    format!("每 {interval} 檢查一次 · 預計 {n} 秒後再檢查")
                }
                _ => format!("每 {interval} 檢查一次，有變更就存成本機 Git 版本。"),
            }
        } else {
            "自動備份已暫停。仍可按「立即備份」。".to_owned()
        };
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().interact_size.y = 24.0;
            if ui.checkbox(&mut automatic, "自動備份").changed() {
                self.scheduler.set_paused(!automatic);
            }
            ui.label(
                RichText::new(caption)
                    .small()
                    .color(widgets::secondary_color(ui)),
            );
        });
    }

    fn show_remote_backup_card(&mut self, ui: &mut egui::Ui) {
        theme::section_card(ui).inner_margin(14).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 6.0;
            ui.label(RichText::new("遠端備份").size(15.5).strong());
            let mut push = self.config.lock().unwrap().auto_push;
            let mut notify = self.config.lock().unwrap().notify_failures;
            if ui.checkbox(&mut notify, "連續失敗或待確認時通知我").changed() {
                self.update_config(|c| c.notify_failures = notify);
            }
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().interact_size.y = 24.0;
                if ui.checkbox(&mut push, "自動推送").changed() {
                    self.set_auto_push(push);
                }
                ui.label(
                    RichText::new("推送會包含整條分支的待傳歷史。僅備份筆記與附件時，範圍外變更會先暫停並請你確認。")
                        .small()
                        .color(widgets::secondary_color(ui)),
                );
            });
        });
    }

    fn show_folders_card(&mut self, ui: &mut egui::Ui) {
        theme::section_card(ui).inner_margin(14).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 6.0;
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("備份資料夾").size(15.5).strong());
                if let Some(root) = self.folders().first() {
                    if ui.button("時間軸與復原").clicked() {
                        self.open_recovery(root.clone(), false);
                    }
                }
                ui.add_space(4.0);
                ui.spacing_mut().interact_size.y = 26.0;
                self.show_add_hub(ui, false);
                if ui.button("加入資料夾…").clicked() {
                    self.pick_and_add_folder();
                }
            });
            self.show_folder_error(ui);
            let config = self.config.lock().unwrap().clone();
            let folders = config.folders.clone();
            let report = self.scheduler.last_report();
            if folders.is_empty() {
                widgets::secondary_label(ui, "尚未加入備份資料夾。");
                return;
            }
            for folder in &folders {
                ui.push_id(folder, |ui| {
                    if folder_row(ui, &folder_label(folder, &folders), folder, |ui| {
                        ui.menu_button("設定", |ui| self.folder_controls(ui, folder, &config));
                    }) {
                        self.remove_folder(folder);
                        return;
                    }
                    let scope = if config.notes_only.contains(folder) {
                        "筆記與附件"
                    } else {
                        "整個儲存庫"
                    };
                    let policy = config.policy(folder);
                    let mut settings = Vec::new();
                    if policy.paused {
                        settings.push("已暫停排程".to_owned());
                    } else if policy.interval_secs.is_some() {
                        let secs = config.interval(folder).as_secs();
                        settings.push(if secs.is_multiple_of(60) {
                            format!("每 {} 分鐘檢查", secs / 60)
                        } else {
                            format!("每 {secs} 秒檢查")
                        });
                    }
                    if policy.local_only {
                        settings.push("僅本機".to_owned());
                    }
                    if !settings.is_empty() {
                        ui.small(settings.join(" · "));
                    }
                    self.show_folder_result(
                        ui,
                        folder,
                        scope,
                        report.as_ref(),
                        config.may_push(folder),
                    );
                });
            }
        });
    }

    fn show_folder_result(
        &mut self,
        ui: &mut egui::Ui,
        folder: &Path,
        scope: &str,
        report: Option<&BackupReport>,
        auto_push: bool,
    ) {
        let Some((report, local)) = report.and_then(|r| {
            r.folders
                .iter()
                .find(|(p, _)| p == folder)
                .map(|(_, result)| (r, result))
        }) else {
            ui.small(format!("{scope} · 尚未檢查"));
            return;
        };
        let push = report
            .pushes
            .iter()
            .find(|(p, _)| p == folder)
            .map(|(_, r)| r);
        let failure = crate::status::folder_problem(folder, local);
        let local_label = if failure.is_some() {
            "本機未完成".to_owned()
        } else if let Some(age) = report.versions.get(folder).and_then(|t| t.elapsed().ok()) {
            format!("本機版本 {}", crate::status::time_ago(age))
        } else {
            "尚無本機版本".to_owned()
        };
        let remote_label = match push {
            Some(FolderPush::Done(PushOutcome::Pushed { .. })) => "已推送",
            Some(FolderPush::Done(PushOutcome::UpToDate)) => "遠端無待推送版本",
            Some(FolderPush::Done(PushOutcome::NoUpstream)) => "未設定上游",
            Some(FolderPush::Failed(_)) => "推送失敗",
            None if !auto_push => "自動推送關閉",
            None if self.scheduler.is_pushing() && failure.is_none() => "等待推送結果",
            None => "未推送",
        };
        ui.small(format!("{scope} · {local_label} · {remote_label}"));
        if let Some((message, detail)) =
            failure.or_else(|| push.and_then(|p| crate::push_status::push_problem(folder, p)))
        {
            ui.colored_label(ui.visuals().warn_fg_color, message);
            ui.horizontal_wrapped(|ui| {
                let idle = !self.scheduler.is_running()
                    && !self.scheduler.is_pushing()
                    && !self.has_unsaved_note();
                let review = scope == "筆記與附件"
                    && self
                        .scheduler
                        .failed_target(folder)
                        .is_some_and(|p| !p.outside.is_empty());
                if matches!(push, Some(FolderPush::Failed(_)))
                    && auto_push
                    && ui
                        .add_enabled(
                            idle,
                            egui::Button::new(if review {
                                "檢視並確認推送"
                            } else {
                                "重新推送"
                            }),
                        )
                        .clicked()
                {
                    if review {
                        self.inspect_push(folder, Some(report.checked(folder)));
                    } else {
                        self.scheduler.retry_push(folder, report.checked(folder));
                    }
                }
                self.show_folder_ai(ui, folder, &detail, report.checked(folder));
            });
            ui.collapsing("查看原因", |ui| {
                ui.add(egui::Label::new(&detail).wrap());
            });
        }
    }

    fn show_backup_now(&mut self, ui: &mut egui::Ui) {
        let can_back_up = !self.has_unsaved_note()
            && !self.scheduler.is_running()
            && !self.scheduler.is_pushing()
            && !self.folders().is_empty();
        ui.scope(|ui| {
            ui.spacing_mut().interact_size.y = 28.0;
            let button = widgets::primary_button("立即備份", 13.5);
            if widgets::add_primary_button(ui, can_back_up, button).clicked() {
                self.scheduler.request_now();
            }
        });
    }
}

fn show_backup_status(ui: &mut egui::Ui, line: &StatusLine) {
    let colors = theme::of(ui);
    let (dot_color, headline, fill, border) = match line.tone {
        Tone::Problem => (
            colors.error,
            colors.error,
            theme::tint(colors.error, ui),
            Stroke::new(1.0_f32, colors.error.gamma_multiply(0.35)),
        ),
        Tone::Good => (colors.success, colors.text, colors.subtle, Stroke::NONE),
        Tone::Quiet => (colors.secondary, colors.text, colors.subtle, Stroke::NONE),
    };
    egui::Frame::new()
        .fill(fill)
        .stroke(border)
        .corner_radius(theme::CONTROL_RADIUS)
        .inner_margin(10)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let (dot_rect, _) = ui.allocate_exact_size(vec2(8.0, 18.0), Sense::hover());
                ui.painter()
                    .circle_filled(dot_rect.center(), 3.5, dot_color);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.add(
                        egui::Label::new(RichText::new(&line.text).strong().color(headline)).wrap(),
                    );
                    if let Some(detail) = &line.detail {
                        ui.add(
                            egui::Label::new(
                                RichText::new(detail)
                                    .small()
                                    .color(widgets::secondary_color(ui)),
                            )
                            .wrap(),
                        );
                    }
                });
            });
        });
}

/// Fixed-height single-line folder row: folder name and path on the left, 「移除」 on the right.
#[cfg(test)]
fn show_folder_row(ui: &mut egui::Ui, label: &str, folder: &Path) -> bool {
    folder_row(ui, label, folder, |_| {})
}
fn folder_row(
    ui: &mut egui::Ui,
    label: &str,
    folder: &Path,
    controls: impl FnOnce(&mut egui::Ui),
) -> bool {
    let error = ui.visuals().error_fg_color;
    let secondary = widgets::secondary_color(ui);
    let full_path = folder.display().to_string();
    theme::recessed_box(ui, 6)
        .show(ui, |ui| {
            let total_width = ui.available_width();
            ui.allocate_ui_with_layout(
                vec2(total_width, FOLDER_INNER_HEIGHT),
                egui::Layout::right_to_left(egui::Align::Center),
                |ui| {
                    ui.spacing_mut().interact_size.y = FOLDER_INNER_HEIGHT;
                    let removed = widgets::add_ghost_button(ui, "移除", error)
                        .on_hover_text(REMOVE_HINT)
                        .clicked();
                    controls(ui);
                    let info_width = ui.available_width();
                    ui.allocate_ui_with_layout(
                        vec2(info_width, FOLDER_INNER_HEIGHT),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.set_min_width(info_width);
                            ui.set_max_width(info_width);
                            // Long names share the row with the path and the remove button.
                            let name_width = (info_width * 0.4).min(220.0);
                            ui.allocate_ui_with_layout(
                                vec2(name_width, FOLDER_INNER_HEIGHT),
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    ui.add(
                                        egui::Label::new(RichText::new(label).strong()).truncate(),
                                    );
                                },
                            );
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&full_path)
                                        .monospace()
                                        .small()
                                        .color(secondary),
                                )
                                .truncate(),
                            );
                        },
                    );
                    removed
                },
            )
            .inner
        })
        .inner
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_status_explains_a_failed_push_without_hover() {
        let line = StatusLine {
            tone: Tone::Problem,
            text: "「notes」推送被拒絕".into(),
            detail: Some("遠端有較新的版本，請先 git pull。".into()),
        };
        let ctx = egui::Context::default();
        let frame = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.set_width(540.0);
                show_backup_status(ui, &line);
            });
        });
        for message in [&line.text, line.detail.as_ref().unwrap()] {
            assert!(crate::app_ui::hub_tests::text_position(&frame, message).is_some());
        }
    }

    #[test]
    fn repeated_long_folder_names_stay_inside_the_list() {
        let ctx = egui::Context::default();
        crate::theme::apply_style(&ctx);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(740.0, 500.0));
        let name = "工程筆記".repeat(15);
        let folder = Path::new("/notes").join(&name);
        let frame = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        let right_edge = ui.max_rect().right();
                        for _ in 0..14 {
                            show_folder_row(ui, &name, &folder);
                            assert!(ui.min_rect().right() <= right_edge + 1.0);
                        }
                    });
                });
            },
        );
        let remove = crate::app_ui::hub_tests::text_position(&frame, "移除")
            .expect("the remove button must be visible even with a long folder name");
        assert!(screen.contains(remove));
    }

    #[test]
    fn folder_row_keeps_a_compact_single_line_height_inside_a_scroll_area() {
        let ctx = egui::Context::default();
        crate::theme::apply_style(&ctx);
        let mut row_height = 0.0;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                vec2(640.0, 600.0),
            )),
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    let top = ui.cursor().min.y;
                    let _ = show_folder_row(ui, "工程筆記", Path::new("/Users/demo/notes"));
                    row_height = ui.cursor().min.y - top;
                });
            });
        });
        assert!(
            row_height > 28.0 && row_height <= 50.0,
            "folder row should not stretch vertically: {row_height}"
        );
    }

    #[test]
    fn central_backup_page_sizes_rows_by_content_for_one_and_multiple_folders() {
        use crate::config::AppConfig;
        use crate::scheduler::Scheduler;
        use crate::tab_bar::Tab;
        use std::sync::atomic::AtomicBool;
        use std::sync::{Arc, Mutex};

        let temp = tempfile::tempdir().unwrap();
        let make_app = |count: usize| {
            let mut folders = Vec::new();
            for index in 0..count {
                let dir = temp.path().join(format!("folder-{index}"));
                std::fs::create_dir_all(&dir).unwrap();
                folders.push(dir);
            }
            let config = Arc::new(Mutex::new(AppConfig {
                folders,
                ..AppConfig::default()
            }));
            let dirty = Arc::new(AtomicBool::new(false));
            let scheduler = Scheduler::start(config.clone(), dirty.clone());
            scheduler.set_paused(true);
            let mut app = NoteSyncApp::embedded(config, dirty, scheduler);
            let _ = app.switch_tab(Tab::Backup);
            app
        };

        let measure = |count: usize| {
            let mut app = make_app(count);
            let ctx = egui::Context::default();
            crate::theme::apply_style(&ctx);
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        vec2(1040.0, 720.0),
                    )),
                    ..Default::default()
                },
                |ctx| app.show_in_host(ctx),
            );
            let card_rects: Vec<_> = output
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Rect(r)
                        if r.fill == theme::palette(ctx.style().visuals.dark_mode).surface
                            && r.rect.width() > 500.0 =>
                    {
                        Some(r.rect)
                    }
                    _ => None,
                })
                .collect();
            app.finish_embedded();
            card_rects
        };

        let one_folder_cards = measure(1);
        let four_folder_cards = measure(4);
        assert_eq!(one_folder_cards.len(), 3, "{one_folder_cards:?}");
        assert_eq!(four_folder_cards.len(), 3, "{four_folder_cards:?}");
        let one_folders_height = one_folder_cards[2].height();
        let four_folders_height = four_folder_cards[2].height();
        assert!(
            one_folders_height < 160.0,
            "single-folder card must not stretch into empty space: {one_folders_height}"
        );
        assert!(
            four_folders_height > one_folders_height + 90.0 && four_folders_height < 340.0,
            "multi-folder card should grow by row height: 1={one_folders_height}, 4={four_folders_height}"
        );
    }
}

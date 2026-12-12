//! Push previews are local snapshots. Approval only retries the matching blocked target.
use super::*;
use crate::git_push::{self, PushTarget};

pub(super) struct Review {
    root: PathBuf,
    result: Option<Result<PushTarget, String>>,
    pending: Receiver<Result<PushTarget, String>>,
    retry: Option<SystemTime>,
}

type PendingRoot = (PathBuf, Result<Option<PushTarget>, String>);

pub(super) struct Enable {
    config: AppConfig,
    rows: Option<Vec<PendingRoot>>,
    pending: Receiver<Vec<PendingRoot>>,
}

fn scoped_roots(cfg: &AppConfig) -> Vec<PathBuf> {
    cfg.folders
        .iter()
        .filter(|root| {
            let policy = cfg.policy(root);
            cfg.notes_only.contains(root) && !policy.paused && !policy.local_only
        })
        .cloned()
        .collect()
}

impl NoteSyncApp {
    pub(super) fn set_auto_push(&mut self, on: bool) {
        if !on {
            self.update_config(|cfg| cfg.auto_push = false);
            return;
        }
        let config = self.config.lock().expect("讀取推送選項").clone();
        let roots = scoped_roots(&config);
        if roots.is_empty() {
            self.enable_reviewed(config);
            return;
        }
        let git = config.git_path.clone();
        let (tx, pending) = mpsc::channel();
        self.push_enable = Some(Enable {
            config,
            rows: None,
            pending,
        });
        std::thread::spawn(move || {
            let rows = roots
                .into_iter()
                .map(|root| {
                    let result = git_push::preview(&git, &root).map_err(|e| format!("{e:#}"));
                    (root, result)
                })
                .collect();
            let _ = tx.send(rows);
        });
    }

    fn enable_reviewed(&mut self, expected: AppConfig) {
        let saved = self.try_update_config(|cfg| {
            anyhow::ensure!(cfg == &expected, "資料夾或推送設定已變更，請重新確認。");
            cfg.auto_push = true;
            Ok(())
        });
        if saved && !self.scheduler.is_paused() {
            self.scheduler.request_now();
        }
    }

    pub(super) fn show_enable(&mut self, ctx: &egui::Context) {
        let Some(review) = self.push_enable.as_mut() else {
            return;
        };
        if review.rows.is_none() {
            match review.pending.try_recv() {
                Ok(rows) => review.rows = Some(rows),
                Err(mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(60))
                }
                Err(_) => {
                    self.folder_error = "檢查待推送歷史失敗，自動推送仍關閉。".into();
                    self.push_enable = None;
                    return;
                }
            }
        }
        let modal = egui::Modal::new(Id::new("enable-push")).show(ctx, |ui| {
            ui.set_width((ctx.screen_rect().width() - 80.).clamp(210., 540.));
            ui.heading("開啟自動推送前，先檢查歷史");
            ui.label("整庫備份會推送分支的所有待傳提交。以下資料夾只備份筆記與附件，若有範圍外變更，每批仍須另外確認。");
            if let Some(rows) = &review.rows {
                egui::ScrollArea::vertical().max_height(ctx.screen_rect().height() * 0.48).show(ui, |ui| {
                    for (root, row) in rows {
                        ui.separator();
                        ui.strong(root.display().to_string());
                        match row {
                            Err(message) => {
                                ui.colored_label(ui.visuals().warn_fg_color, format!("無法確認，暫停此庫推送。{message}"));
                            }
                            Ok(None) => {
                                ui.small("尚未設定上游，僅備份到本機");
                            }
                            Ok(Some(p)) => {
                                ui.label(format!("{} · {} 筆提交 · 範圍外 {} 個路徑", p.label(), p.commits, p.outside.len()));
                                for path in &p.outside {
                                    ui.colored_label(ui.visuals().warn_fg_color, path);
                                }
                            }
                        }
                    }
                });
            } else {
                ui.spinner();
            }
            ui.horizontal(|ui| {
                if ui.button("取消").clicked() {
                    return Some(false);
                }
                ui.add_enabled(review.rows.is_some(), egui::Button::new("開啟自動推送")).clicked().then_some(true)
            })
            .inner
        });
        if modal.should_close() || modal.inner == Some(false) {
            self.push_enable = None
        } else if modal.inner == Some(true) {
            if let Some(review) = self.push_enable.take() {
                self.enable_reviewed(review.config);
            }
        }
    }

    pub(super) fn inspect_push(&mut self, path: &Path, retry: Option<SystemTime>) {
        let root = path.to_owned();
        let git = self.config.lock().unwrap().git_path.clone();
        let (tx, pending) = mpsc::channel();
        self.push_review = Some(Review {
            root: root.clone(),
            result: None,
            pending,
            retry,
        });
        std::thread::spawn(move || {
            let result = git_push::preview(&git, &root)
                .map_err(|e| format!("{e:#}"))
                .and_then(|t| t.ok_or_else(|| "尚未設定遠端上游，僅保留本機備份。".to_owned()));
            let _ = tx.send(result);
        });
    }

    pub(super) fn show_review(&mut self, ctx: &egui::Context) {
        let Some(review) = self.push_review.as_mut() else {
            return;
        };
        let scoped = self
            .config
            .lock()
            .expect("讀取範圍")
            .notes_only
            .contains(&review.root);
        if review.result.is_none() {
            match review.pending.try_recv() {
                Ok(r) => review.result = Some(r),
                Err(mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(Duration::from_millis(60))
                }
                Err(_) => review.result = Some(Err("預覽已中止，請重新查詢。".into())),
            }
        }
        let mut close = false;
        let modal = egui::Modal::new(Id::new("push-review")).show(ctx, |ui| {
            ui.set_width((ctx.screen_rect().width() - 68.).clamp(220., 540.));
            ui.heading("待推送歷史");
            ui.label(review.root.display().to_string());
            match &review.result {
                None => {
                    ui.spinner();
                }
                Some(Err(message)) => {
                    ui.label(message);
                }
                Some(Ok(plan)) => {
                    ui.strong(plan.label());
                    let count = if scoped {
                        format!(" · 範圍外 {} 個", plan.outside.len())
                    } else {
                        " · 整庫備份".into()
                    };
                    ui.label(format!(
                        "{} 筆提交 · {} 個路徑{count}",
                        plan.commits,
                        plan.paths.len()
                    ));
                    ui.small(if plan.initial() {
                        "沒有可用的上游基準，已檢查整條分支。"
                    } else {
                        "依上次取得的上游版本計算，包含已刪除的路徑。"
                    });
                    if scoped && !plan.outside.is_empty() {
                        ui.colored_label(
                            ui.visuals().warn_fg_color,
                            "包含筆記與附件以外的檔案，推送後其他人可能讀取歷史內容。",
                        );
                    }
                    egui::ScrollArea::vertical()
                        .max_height(ctx.screen_rect().height() * 0.38)
                        .show(ui, |ui| {
                            for p in &plan.paths {
                                if scoped && plan.outside.binary_search(p).is_ok() {
                                    ui.colored_label(
                                        ui.visuals().warn_fg_color,
                                        format!("範圍外　{p}"),
                                    );
                                } else {
                                    ui.label(p);
                                }
                            }
                        });
                    if let Some(at) = review.retry {
                        let current = self.scheduler.failed_target(&review.root).as_ref()
                            == Some(plan)
                            && self
                                .scheduler
                                .last_report()
                                .is_some_and(|r| r.checked(&review.root) == at)
                            && self.config.lock().unwrap().may_push(&review.root);
                        if !current {
                            ui.label("備份或設定已變更，請重新備份。");
                        } else if ui
                            .add_enabled(
                                !self.scheduler.is_running() && !self.scheduler.is_pushing(),
                                egui::Button::new("確認推送這批歷史"),
                            )
                            .clicked()
                        {
                            self.scheduler.approve_push(&review.root, at, plan.clone());
                            close = true;
                        }
                    }
                }
            }
            close |= ui.button("關閉").clicked();
        });
        if close || modal.should_close() {
            self.push_review = None
        }
    }

    pub(super) fn folder_controls(&mut self, ui: &mut egui::Ui, path: &Path, cfg: &AppConfig) {
        let mut policy = cfg.policy(path);
        let old = policy.clone();
        ui.horizontal_wrapped(|ui| {
            ui.checkbox(&mut policy.paused, "暫停排程");
            ui.checkbox(&mut policy.local_only, "僅本機");
            egui::ComboBox::from_id_salt("backup-interval")
                .selected_text(
                    policy
                        .interval_secs
                        .map(|s| format!("每 {} 分鐘", s / 60))
                        .unwrap_or_else(|| "預設間隔".into()),
                )
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut policy.interval_secs, None, "預設間隔");
                    for min in [1, 5, 15, 30, 60] {
                        ui.selectable_value(
                            &mut policy.interval_secs,
                            Some(min * 60),
                            format!("每 {min} 分鐘"),
                        );
                    }
                });
            if ui.small_button("推送預覽").clicked() {
                self.inspect_push(path, None)
            }
        });
        if policy != old {
            self.try_update_config(|c| {
                anyhow::ensure!(
                    c.policy(path) == old && c.folders.iter().any(|p| p == path),
                    "資料夾設定已變更"
                );
                c.policies.retain(|p| p.folder != path);
                c.policies.push(policy);
                Ok(())
            });
        }
    }
}

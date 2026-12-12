//! 「AI 分析解決」: asks a local AI CLI about the backup problem on screen.

use super::NoteSyncApp;
use crate::ai_assist::{Answer, Problem};
use crate::status::first_problem_cause;
use crate::tab_bar::Tab;
use crate::theme;
use crate::widgets;
use eframe::egui::{self, RichText};

const ASK_LABEL: &str = "AI 分析解決";
const ASK_AGAIN_LABEL: &str = "重新分析";
const BUSY_LABEL: &str = "AI 分析中…";
const VIEW_LABEL: &str = "查看 AI 分析";
const ASK_HINT: &str = "把錯誤訊息與 Git 狀態（含 commit 訊息與檔名）交給已登入的 AI CLI（claude、codex 或 cursor-agent），由它的雲端服務分析。AI 只提供建議，不會改動資料夾。";

impl NoteSyncApp {
    /// The problem the status line shows, when it is about a folder the AI can look into.
    fn ai_problem(&self) -> Option<Problem> {
        if self.scheduler.backup_blocker().is_some() {
            return None;
        }
        let report = self.scheduler.last_report()?;
        let (folder, cause) = first_problem_cause(&report)?;
        let started_at = report.checked(&folder);
        (folder.is_dir() && self.folders().contains(&folder)).then_some(Problem {
            folder,
            cause,
            started_at,
        })
    }

    fn problem_is_current(&self, problem: &Problem) -> bool {
        if self.scheduler.backup_blocker().is_some()
            || !problem.folder.is_dir()
            || !self.folders().contains(&problem.folder)
        {
            return false;
        }
        let Some(mut report) = self.scheduler.last_report() else {
            return false;
        };
        if report.checked(&problem.folder) != problem.started_at {
            return false;
        }
        report
            .folders
            .retain(|(folder, _)| folder == &problem.folder);
        report
            .pushes
            .retain(|(folder, _)| folder == &problem.folder);
        first_problem_cause(&report)
            .is_some_and(|(folder, cause)| folder == problem.folder && cause == problem.cause)
    }

    fn start_ai_analysis(&mut self, problem: Problem) {
        let home = directories::BaseDirs::new()
            .map(|dirs| dirs.home_dir().to_path_buf())
            .unwrap_or_default();
        self.ai
            .send_reviewed(problem, crate::tool_path::command_path(&home));
    }

    pub(super) fn show_ai_shortcut(&mut self, ui: &mut egui::Ui) {
        let Some(problem) = self.ai_problem() else {
            return;
        };
        let has_answer =
            self.ai.asked_about.as_ref() == Some(&problem) && self.ai.outcome.is_some();
        let label = if has_answer { VIEW_LABEL } else { ASK_LABEL };
        if widgets::add_ghost_button(ui, label, theme::of(ui).accent_text).clicked() {
            if !has_answer {
                self.ai.consent = Some(problem);
            }
            self.request_tab(Tab::Backup);
        }
    }

    pub(super) fn show_folder_ai(
        &mut self,
        ui: &mut egui::Ui,
        folder: &std::path::Path,
        cause: &str,
        started_at: std::time::SystemTime,
    ) {
        let problem = Problem {
            folder: folder.to_path_buf(),
            cause: cause.into(),
            started_at,
        };
        if self.problem_is_current(&problem)
            && ui
                .add_enabled(!self.ai.is_busy(), egui::Button::new(ASK_LABEL))
                .clicked()
        {
            self.ai.consent = Some(problem);
        }
    }

    pub(super) fn show_ai_panel(&mut self, ui: &mut egui::Ui) {
        if self
            .ai
            .asked_about
            .as_ref()
            .is_some_and(|p| !self.problem_is_current(p))
        {
            self.ai.forget();
        }
        if self
            .ai
            .consent
            .as_ref()
            .is_some_and(|p| !self.problem_is_current(p))
        {
            self.ai.dismiss();
        }
        let problem = self.ai.asked_about.clone().or_else(|| self.ai_problem());
        if let Some(problem) = problem {
            ui.horizontal_wrapped(|ui| {
                let label = if self.ai.outcome.is_some() {
                    ASK_AGAIN_LABEL
                } else {
                    ASK_LABEL
                };
                if ui
                    .add_enabled(!self.ai.is_busy(), egui::Button::new(label))
                    .clicked()
                {
                    self.ai.consent = Some(problem.clone());
                }
                if self.ai.is_busy() {
                    ui.spinner();
                    widgets::secondary_label(ui, BUSY_LABEL);
                }
            });
        }
        if let Some(problem) = self.ai.consent.clone() {
            self.ai
                .prepare(self.config.lock().unwrap().git_path.clone(), &problem);
            let response = egui::Modal::new(egui::Id::new("ai-consent")).show(ui.ctx(), |ui| {
                ui.set_max_width(470.0);
                ui.heading("將診斷資訊交給 AI 分析？");
                ui.label(ASK_HINT);
                ui.label("請檢查路徑、檔名及提交訊息。可直接刪改，程式會從空白暫存目錄啟動 CLI，以下方文字作為輸入。CLI 仍使用自身的全域設定。");
                if let Some(draft) = self.ai.preview.as_mut() {
                    egui::ScrollArea::vertical().max_height(ui.ctx().screen_rect().height() * 0.30).show(ui, |ui| {
                        ui.add(egui::TextEdit::multiline(draft).desired_width(f32::INFINITY).font(egui::TextStyle::Monospace));
                    });
                    if ui.button("遮蔽資料夾與常見憑證").clicked() {
                        *draft = crate::ai_assist::mask_credentials(&draft.replace(problem.folder.to_string_lossy().as_ref(), "[資料夾]"));
                    }
                } else if self.ai.preview_failed {
                    ui.colored_label(ui.visuals().error_fg_color, "無法產生診斷預覽，請取消後重試。");
                } else {
                    ui.spinner();
                    ui.ctx().request_repaint_after(std::time::Duration::from_millis(50));
                }
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(self.ai.preview.as_ref().is_some_and(|s| !s.trim().is_empty()), egui::Button::new("同意並分析"))
                        .clicked()
                    {
                        Some(true)
                    } else if ui.button("取消").clicked() {
                        Some(false)
                    } else {
                        None
                    }
                })
                .inner
            });
            if response.inner == Some(true) && self.problem_is_current(&problem) {
                self.start_ai_analysis(problem);
            } else if response.inner == Some(false) || response.should_close() {
                self.ai.dismiss();
            }
        }
        if let Some(problem) = &self.ai.asked_about {
            ui.label(format!("分析資料夾　{}", problem.folder.display()));
        }
        match &self.ai.outcome {
            Some(Ok(answer)) => show_answer(ui, answer, &mut self.markdown_cache),
            Some(Err(reason)) => {
                ui.colored_label(ui.visuals().error_fg_color, reason);
            }
            None => {}
        }
    }
}

fn show_answer(ui: &mut egui::Ui, answer: &Answer, cache: &mut egui_commonmark::CommonMarkCache) {
    theme::recessed_box(ui, 12).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.label(RichText::new(format!("{} 的分析", answer.agent)).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("複製").clicked() {
                    ui.ctx().copy_text(answer.text.clone());
                }
            });
        });
        ui.separator();
        egui_commonmark::CommonMarkViewer::new().show(ui, cache, &answer.text);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;
    use crate::scheduler::Scheduler;
    use std::path::Path;
    use std::process::Command;
    use std::sync::atomic::AtomicBool;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    fn git(repo: &Path, args: &[&str]) {
        let out = Command::new("git")
            .args(args)
            .current_dir(repo)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn clone_as(remote: &Path, dir: &Path) {
        git(
            remote.parent().unwrap(),
            &[
                "clone",
                "-q",
                remote.to_str().unwrap(),
                dir.to_str().unwrap(),
            ],
        );
        git(dir, &["config", "user.email", "test@example.com"]);
        git(dir, &["config", "user.name", "Test"]);
    }

    /// A clone whose remote got a commit from elsewhere, plus a local note to push.
    fn folder_behind_its_remote(root: &Path) -> std::path::PathBuf {
        let remote = root.join("remote.git");
        std::fs::create_dir(&remote).unwrap();
        git(&remote, &["init", "-q", "--bare", "-b", "main"]);
        let notes = root.join("notes");
        let other = root.join("other");
        clone_as(&remote, &notes);
        std::fs::write(notes.join("a.md"), "a").unwrap();
        git(&notes, &["add", "."]);
        git(&notes, &["commit", "-qm", "a"]);
        git(&notes, &["push", "-q", "-u", "origin", "main"]);
        clone_as(&remote, &other);
        std::fs::write(other.join("b.md"), "b").unwrap();
        git(&other, &["add", "."]);
        git(&other, &["commit", "-qm", "b"]);
        git(&other, &["push", "-q", "origin", "main"]);
        std::fs::write(notes.join("c.md"), "c").unwrap();
        notes
    }

    #[test]
    fn a_rejected_push_offers_ai_analysis_in_both_places() {
        let temp = tempfile::tempdir().unwrap();
        let notes = folder_behind_its_remote(temp.path());
        let config = Arc::new(Mutex::new(AppConfig {
            folders: vec![notes.clone()],
            auto_push: true,
            ..AppConfig::default()
        }));
        let dirty = Arc::new(AtomicBool::new(false));
        let scheduler = Scheduler::start(config.clone(), dirty.clone());
        scheduler.request_now();
        let waited = Instant::now();
        let has_push_result = |s: &Scheduler| s.last_report().is_some_and(|r| !r.pushes.is_empty());
        while !has_push_result(&scheduler) && waited.elapsed() < Duration::from_secs(30) {
            std::thread::sleep(Duration::from_millis(100));
        }
        scheduler.set_paused(true);
        let mut app = NoteSyncApp::embedded(config, dirty, scheduler);
        let problem = app.ai_problem().expect("the rejected push is the problem");
        assert_eq!(problem.folder, notes);
        assert!(problem.cause.contains("rejected"), "{}", problem.cause);

        let ctx = egui::Context::default();
        crate::theme::apply_style(&ctx);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1040.0, 720.0));
        let frame = |app: &mut NoteSyncApp| {
            let input = egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            };
            ctx.run(input, |ctx| app.show_in_host(ctx))
        };
        let notes_frame = frame(&mut app);
        assert!(crate::app_ui::hub_tests::text_position(&notes_frame, ASK_LABEL).is_some());
        let _ = app.switch_tab(Tab::Backup);
        let backup_frame = frame(&mut app);
        assert!(crate::app_ui::hub_tests::text_position(&backup_frame, ASK_LABEL).is_some());
        let mut changed = problem.clone();
        changed.cause.push_str(" different");
        assert!(!app.problem_is_current(&changed));
        changed = problem.clone();
        changed.started_at += Duration::from_secs(1);
        assert!(!app.problem_is_current(&changed));
        assert!(app.problem_is_current(&problem));

        app.ai.asked_about = Some(changed.clone());
        app.ai.outcome = Some(Ok(Answer {
            agent: "Claude",
            text: "stale".into(),
        }));
        let _ = frame(&mut app);
        assert!(app.ai.outcome.is_none());

        app.ai.consent = Some(problem.clone());
        let _ = frame(&mut app);
        let dialog = frame(&mut app);
        assert!(
            crate::app_ui::hub_tests::text_position(&dialog, "將診斷資訊交給 AI 分析？").is_some()
        );
        assert!(!app.ai.is_busy() && app.ai.asked_about.is_none());
        let cancel = crate::app_ui::hub_tests::text_position(&dialog, "取消").unwrap();
        let button = |pressed| egui::Event::PointerButton {
            pos: cancel,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let _ = ctx.run(
            egui::RawInput {
                screen_rect: Some(screen),
                events: vec![
                    egui::Event::PointerMoved(cancel),
                    button(true),
                    button(false),
                ],
                ..Default::default()
            },
            |ctx| app.show_in_host(ctx),
        );
        assert!(app.ai.consent.is_none());
        assert!(!app.ai.is_busy() && app.ai.asked_about.is_none());
        app.ai.consent = Some(changed);
        let _ = frame(&mut app);
        assert!(app.ai.consent.is_none());
        app.finish_embedded();
    }

    /// Calls the real CLI on this Mac: `cargo test live_ai -- --ignored --nocapture`.
    #[test]
    #[ignore = "needs a signed-in AI CLI and network"]
    fn live_ai_explains_a_rejected_push() {
        let temp = tempfile::tempdir().unwrap();
        let notes = folder_behind_its_remote(temp.path());
        git(&notes, &["add", "."]);
        git(&notes, &["commit", "-qm", "c"]);
        let push = Command::new("git")
            .args(["push", "origin", "main"])
            .current_dir(&notes)
            .output()
            .unwrap();
        let cause = format!("git push failed: {}", String::from_utf8_lossy(&push.stderr));
        let mut assist = crate::ai_assist::AiAssist::default();
        let home = directories::BaseDirs::new()
            .unwrap()
            .home_dir()
            .to_path_buf();
        let problem = Problem {
            folder: notes,
            cause,
            started_at: std::time::SystemTime::now(),
        };
        assist.start("git".into(), problem, crate::tool_path::command_path(&home));
        while assist.is_busy() {
            std::thread::sleep(Duration::from_millis(200));
            assist.poll();
        }
        let answer = assist.outcome.take().unwrap().expect("the CLI answered");
        println!("--- {} ---\n{}", answer.agent, answer.text);
        assert!(answer.text.contains("pull") || answer.text.contains("fetch"));
    }
}

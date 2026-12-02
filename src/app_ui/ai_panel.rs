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
        folder.is_dir().then_some(Problem { folder, cause })
    }

    fn start_ai_analysis(&mut self) {
        let Some(problem) = self.ai_problem() else {
            return;
        };
        let git = self.config.lock().unwrap().git_path.clone();
        let home = directories::BaseDirs::new()
            .map(|dirs| dirs.home_dir().to_path_buf())
            .unwrap_or_default();
        self.ai
            .start(git, problem, crate::harness_runtime::command_path(&home));
    }

    /// Under the sidebar's problem banner; the answer opens in the backup tab.
    pub(super) fn show_ai_shortcut(&mut self, ui: &mut egui::Ui) {
        if self.ai_problem().is_none() {
            return;
        }
        if self.ai.is_busy() {
            ui.add_enabled(false, egui::Button::new(BUSY_LABEL).frame(false));
            return;
        }
        let accent = theme::of(ui).accent_text;
        let has_answer = self.ai.outcome.is_some();
        let label = if has_answer { VIEW_LABEL } else { ASK_LABEL };
        if widgets::add_ghost_button(ui, label, accent)
            .on_hover_text(ASK_HINT)
            .clicked()
        {
            if !has_answer {
                self.start_ai_analysis();
            }
            self.request_tab(Tab::Backup);
        }
    }

    /// Below the backup status: the ask button and the last answer.
    pub(super) fn show_ai_panel(&mut self, ui: &mut egui::Ui) {
        let problem = self.ai_problem();
        if self.ai.asked_about != problem.as_ref().map(|p| p.folder.clone()) {
            self.ai.forget();
        }
        let can_ask = problem.is_some() && !self.ai.is_busy();
        if !can_ask && !self.ai.is_busy() && self.ai.outcome.is_none() {
            return;
        }
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().interact_size.y = 26.0;
            let label = if self.ai.outcome.is_some() {
                ASK_AGAIN_LABEL
            } else {
                ASK_LABEL
            };
            if ui
                .add_enabled(can_ask, egui::Button::new(label))
                .on_hover_text(ASK_HINT)
                .clicked()
            {
                self.start_ai_analysis();
            }
            if self.ai.is_busy() {
                ui.spinner();
                widgets::secondary_label(ui, BUSY_LABEL);
            } else {
                let caption = RichText::new("AI 只提供建議，不會改動資料夾。").small();
                ui.label(caption.color(widgets::secondary_color(ui)));
            }
        });
        match &self.ai.outcome {
            Some(Ok(answer)) => show_answer(ui, answer, &mut self.markdown_cache),
            Some(Err(reason)) => {
                ui.add(
                    egui::Label::new(RichText::new(reason).color(ui.visuals().error_fg_color))
                        .wrap(),
                );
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
        };
        assist.start(
            "git".into(),
            problem,
            crate::harness_runtime::command_path(&home),
        );
        while assist.is_busy() {
            std::thread::sleep(Duration::from_millis(200));
            assist.poll();
        }
        let answer = assist.outcome.take().unwrap().expect("the CLI answered");
        println!("--- {} ---\n{}", answer.agent, answer.text);
        assert!(answer.text.contains("pull") || answer.text.contains("fetch"));
    }
}

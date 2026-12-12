use super::NoteSyncApp;
use crate::config::AppConfig;
use crate::editor::OpenNote;
use crate::scheduler::{BackupReport, Scheduler};
use eframe::egui;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// A press on the host's navigation makes TextEdit drop focus and its IME selection.
/// Keep that selection until the input method commits or cancels the candidate.
pub(super) fn show_composing_editor(
    ui: &mut egui::Ui,
    editor: &mut OpenNote,
    id: egui::Id,
    deferred: &mut Vec<egui::Event>,
) {
    crate::editor_view::replay_ime(ui.ctx(), deferred);
    let field = crate::editor_view::ComposingField::capture(ui.ctx(), id);
    super::show_text_editor(ui, editor, id);
    if field.restore_if_unfocused(ui.ctx(), deferred) {
        editor.is_composing = true;
    }
}

impl NoteSyncApp {
    /// Shares the Note Sync workspace with a host that owns the window and native menus.
    pub fn embedded(
        config: Arc<Mutex<AppConfig>>,
        dirty_editor: Arc<AtomicBool>,
        scheduler: Scheduler,
    ) -> Self {
        let mut app = Self::from_parts(config, dirty_editor, scheduler, None);
        let path = std::env::var_os("SDLC_HUB_PATH")
            .filter(|path| !path.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                directories::BaseDirs::new()
                    .map(|dirs| dirs.home_dir().join("Documents/code/ai-sdlc-hub"))
            });
        app.hub_folder = path
            .filter(|path| path.is_dir())
            .and_then(|path| path.canonicalize().ok());
        app
    }

    pub fn show_embedded(&mut self, ctx: &egui::Context) {
        self.show_workspace(ctx, true);
    }

    /// Renders inside a host window that already owns the top destination bar.
    pub fn show_in_host(&mut self, ctx: &egui::Context) {
        self.show_workspace(ctx, false);
    }

    pub fn active_tab(&self) -> crate::tab_bar::Tab {
        self.tab
    }

    /// Switches between Notes and Backup, flushing or guarding unsaved note edits first.
    pub fn switch_tab(&mut self, target: crate::tab_bar::Tab) -> bool {
        if self.tab == target {
            return true;
        }
        if self.tab == crate::tab_bar::Tab::Notes && !self.leave_embedded() {
            return false;
        }
        self.tab = target;
        true
    }

    /// A failed save leaves the editor open with the conflict or write error visible.
    pub fn leave_embedded(&mut self) -> bool {
        let can_leave = if self
            .editor
            .as_ref()
            .is_some_and(|editor| editor.is_composing)
        {
            self.open_error = "請先完成輸入法選字，再離開筆記。".into();
            false
        } else if self.editor_dirty() && self.scheduler.is_running() {
            self.open_error = "正在備份，請稍後再離開筆記。".into();
            false
        } else {
            self.save_before_leaving()
        };
        if can_leave {
            self.open_error.clear();
            self.history.forget();
        }
        self.scheduler.dirty_path(
            self.editor
                .as_ref()
                .filter(|_| self.has_unsaved_note())
                .map(|e| e.path.clone()),
        );
        self.dirty_editor
            .store(self.has_unsaved_note(), Ordering::Release);
        can_leave
    }

    pub fn has_unsaved_note(&self) -> bool {
        self.editor
            .as_ref()
            .is_some_and(|editor| editor.is_dirty() || editor.is_composing)
    }

    pub fn discard_unsaved_note(&mut self) {
        if let Some(editor) = self
            .editor
            .as_ref()
            .filter(|note| note.is_dirty() || note.is_composing)
        {
            let path = &editor.path;
            self.editor = match OpenNote::load(path) {
                Ok(note) => {
                    self.open_error.clear();
                    Some(note)
                }
                Err(err) => {
                    self.open_error = format!("無法重新讀取「{}」：{err}", path.display());
                    None
                }
            };
            self.clear_undo = true;
            self.history.forget();
        }
        self.pending = None;
        self.deferred_ime.clear();
        self.dirty_editor.store(false, Ordering::Relaxed);
    }

    pub fn finish_embedded(&mut self) {
        self.leave_embedded();
        self.scheduler.shutdown();
    }

    pub fn backup_active(&self) -> bool {
        self.scheduler.is_running() || self.scheduler.is_pushing()
    }

    pub fn last_backup_report(&self) -> Option<BackupReport> {
        self.scheduler.last_report()
    }

    pub(super) fn unwatched_hub_folder(&self) -> Option<PathBuf> {
        let path = self.hub_folder.as_ref()?;
        (!self.config.lock().unwrap().folders.contains(path)).then(|| path.clone())
    }

    /// Returns whether the suggested Hub was offered, so the folder picker can be secondary.
    pub(super) fn show_add_hub(&mut self, ui: &mut egui::Ui, primary: bool) -> bool {
        let Some(path) = self.unwatched_hub_folder() else {
            return false;
        };
        let label = "加入 AI SDLC Hub 備份";
        let response = if primary {
            ui.add(egui::Label::new(path.display().to_string()).wrap());
            crate::widgets::add_primary_button(
                ui,
                true,
                crate::widgets::primary_button(label, 14.0),
            )
        } else {
            ui.button(label).on_hover_text(path.display().to_string())
        };
        if response.clicked() {
            self.add_folder(path);
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn workspace() -> NoteSyncApp {
        let config = Arc::new(Mutex::new(AppConfig::default()));
        let dirty = Arc::new(AtomicBool::new(false));
        let scheduler = Scheduler::start(config.clone(), dirty.clone());
        scheduler.set_paused(true);
        NoteSyncApp::from_parts(config, dirty, scheduler, None)
    }

    #[test]
    fn backup_shortcut_saves_text_received_in_the_same_frame() {
        use crate::app_ui::hub_tests::frame;
        use crate::editor_view::ViewMode;
        use crate::tab_bar::Tab;

        let dir = tempdir().unwrap();
        let note = dir.path().join("draft.md");
        std::fs::write(&note, "").unwrap();
        let mut app = workspace();
        app.config.lock().unwrap().folders.push(dir.path().into());
        app.request_open_in_mode(note.clone(), ViewMode::Edit);
        let ctx = egui::Context::default();
        frame(&mut app, &ctx, vec![]);
        ctx.memory_mut(|memory| memory.request_focus(egui::Id::new(("note-editor", &note))));
        frame(&mut app, &ctx, vec![egui::Event::Text("先".into())]);
        assert_eq!(app.editor.as_ref().unwrap().text, "先");
        frame(
            &mut app,
            &ctx,
            vec![
                egui::Event::Text("最後輸入".into()),
                egui::Event::Key {
                    key: egui::Key::Num2,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::COMMAND,
                },
            ],
        );
        assert_eq!(app.active_tab(), Tab::Backup);
        assert_eq!(std::fs::read_to_string(note).unwrap(), "先最後輸入");
        app.finish_embedded();
    }

    #[test]
    fn a_conflicting_note_stays_open_until_discard_reads_the_disk_copy() {
        let dir = tempdir().unwrap();
        let note = dir.path().join("decision.md");
        std::fs::write(&note, "base").unwrap();
        let mut app = workspace();
        app.request_open(note.clone());
        app.editor.as_mut().unwrap().text = "draft".into();
        std::fs::write(&note, "updated outside").unwrap();

        assert!(!app.leave_embedded());
        assert!(app.dirty_editor.load(Ordering::Relaxed));
        assert!(app.editor.as_ref().unwrap().has_conflict);
        assert_eq!(app.editor.as_ref().unwrap().text, "draft");
        app.discard_unsaved_note();
        assert_eq!(app.editor.as_ref().unwrap().text, "updated outside");
        assert!(!app.has_unsaved_note());
        assert!(!app.dirty_editor.load(Ordering::Relaxed));
        app.finish_embedded();
        assert_eq!(std::fs::read_to_string(note).unwrap(), "updated outside");
    }

    #[test]
    fn discarding_after_a_file_was_removed_closes_its_editor() {
        let dir = tempdir().unwrap();
        let note = dir.path().join("removed.md");
        std::fs::write(&note, "base").unwrap();
        let mut app = workspace();
        app.request_open(note.clone());
        app.editor.as_mut().unwrap().text = "draft".into();
        std::fs::remove_file(&note).unwrap();

        assert!(!app.leave_embedded());
        app.discard_unsaved_note();
        assert!(app.editor.is_none());
        assert!(!app.has_unsaved_note());
        app.finish_embedded();
        assert!(!note.exists());
    }

    #[test]
    fn leaving_waits_for_composition_then_flushes_the_confirmed_text() {
        let dir = tempdir().unwrap();
        let note = dir.path().join("輸入法.md");
        std::fs::write(&note, "原文").unwrap();
        let mut app = workspace();
        app.request_open(note.clone());
        let editor = app.editor.as_mut().unwrap();
        editor.is_composing = true;
        editor.text = "未選字".into();

        assert!(app.has_unsaved_note());
        assert!(!app.leave_embedded());
        assert_eq!(std::fs::read_to_string(&note).unwrap(), "原文");
        let editor = app.editor.as_mut().unwrap();
        editor.is_composing = false;
        editor.text = "已選字".into();
        assert!(app.leave_embedded());
        assert!(!app.has_unsaved_note());
        assert!(!app.dirty_editor.load(Ordering::Relaxed));
        assert_eq!(std::fs::read_to_string(note).unwrap(), "已選字");
    }

    #[test]
    fn clicking_the_host_navigation_does_not_save_ime_preedit() {
        let dir = tempdir().unwrap();
        let note = dir.path().join("input.md");
        std::fs::write(&note, "").unwrap();
        let mut app = workspace();
        app.config.lock().unwrap().add_folder(dir.path().into());
        app.request_open_in_mode(note.clone(), crate::editor_view::ViewMode::Edit);
        let ctx = egui::Context::default();
        let mut frame = |events: Vec<egui::Event>| {
            let mut left = false;
            let mut pos = egui::Pos2::ZERO;
            let _ = ctx.run(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    let mut selected = false;
                    egui::TopBottomPanel::top("navigation").show(ctx, |ui| {
                        let response = ui.selectable_label(false, "版本總覽");
                        pos = response.rect.center();
                        selected = response.clicked();
                    });
                    app.show_embedded(ctx);
                    left = selected && app.leave_embedded();
                },
            );
            (pos, left)
        };
        let (pos, _) = frame(vec![]);
        ctx.memory_mut(|memory| memory.request_focus(egui::Id::new(("note-editor", &note))));
        frame(vec![]);
        frame(vec![
            egui::Event::Ime(egui::ImeEvent::Enabled),
            egui::Event::Ime(egui::ImeEvent::Preedit("ㄅ".into())),
        ]);
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let (_, left) = frame(vec![
            egui::Event::PointerMoved(pos),
            button(true),
            button(false),
        ]);
        assert!(!left);
        assert_eq!(std::fs::read_to_string(&note).unwrap(), "");
        frame(vec![egui::Event::Ime(egui::ImeEvent::Commit("筆".into()))]);
        frame(vec![
            egui::Event::Ime(egui::ImeEvent::Enabled),
            egui::Event::Ime(egui::ImeEvent::Preedit("ㄐ".into())),
        ]);
        let (_, left) = frame(vec![
            egui::Event::PointerMoved(pos),
            button(true),
            button(false),
            egui::Event::Ime(egui::ImeEvent::Commit("記".into())),
        ]);
        assert!(!left);
        frame(vec![]);
        let (_, left) = frame(vec![
            egui::Event::PointerMoved(pos),
            button(true),
            button(false),
        ]);
        assert!(left);
        assert_eq!(std::fs::read_to_string(note).unwrap(), "筆記");
    }

    #[test]
    fn the_suggested_hub_is_only_watched_after_clicking_add() {
        // Each case has its own HOME so AppConfig saves and reloads a real legacy config.
        const FIXTURE: &str = "NOTE_SYNC_TEST_ADD_HUB_HOME";
        let Some(home) = std::env::var_os(FIXTURE) else {
            for has_existing_folder in [false, true] {
                let temp = tempdir().unwrap();
                let mut child = std::process::Command::new(std::env::current_exe().unwrap());
                child
                    .args(["--exact", "app_ui::embedded::tests::the_suggested_hub_is_only_watched_after_clicking_add"])
                    .env(FIXTURE, temp.path())
                    .env("HOME", temp.path())
                    .env("XDG_CONFIG_HOME", temp.path().join("config"));
                if has_existing_folder {
                    child.env("SDLC_HUB_PATH", temp.path().join("custom-hub"));
                } else {
                    child.env_remove("SDLC_HUB_PATH");
                }
                let result = child.output().unwrap();
                let stdout = String::from_utf8_lossy(&result.stdout);
                assert!(
                    result.status.success() && stdout.contains("1 passed"),
                    "{stdout}"
                );
            }
            return;
        };

        use crate::app_ui::hub_tests::{click, frame, text_position};
        use std::time::{Duration, Instant};
        let home = PathBuf::from(home);
        assert!(AppConfig::config_path().unwrap().starts_with(&home));
        let mut original = AppConfig::default();
        let hub = match std::env::var_os("SDLC_HUB_PATH") {
            Some(custom) => {
                let other = home.join("existing");
                std::fs::create_dir(&other).unwrap();
                original.add_folder(other);
                PathBuf::from(custom)
            }
            None => home.join("Documents/code/ai-sdlc-hub"),
        };
        std::fs::create_dir_all(&hub).unwrap();
        original.save().unwrap();
        let config = Arc::new(Mutex::new(AppConfig::load().unwrap()));
        let dirty = Arc::new(AtomicBool::new(false));
        // Exercise the same guarded on-disk updates as the embedded app. The
        // unowned scheduler deliberately keeps preferences in memory only.
        use crate::note_owner::{NoteHost, NoteOwner, Ownership};
        let Ownership::Acquired(owner) = NoteOwner::acquire(NoteHost::Harness).unwrap() else {
            panic!("isolated test profile already owned");
        };
        let scheduler = Scheduler::start_owned(config.clone(), dirty.clone(), owner);
        scheduler.set_paused(true);
        let mut app = NoteSyncApp::embedded(config.clone(), dirty, scheduler);
        let ctx = egui::Context::default();
        let mut first = frame(&mut app, &ctx, vec![]);
        if original.folders.is_empty() {
            assert!(text_position(&first, "加入筆記資料夾").is_some());
            assert!(text_position(&first, "選擇其他資料夾…").is_some());
            assert!(text_position(
                &first,
                "可閱讀資料夾內的 Markdown 筆記。自動備份會把檔案變更存成這台 Mac 上的 Git 版本。"
            )
            .is_some());
        } else {
            click(&mut app, &ctx, text_position(&first, "備份").unwrap());
            first = frame(&mut app, &ctx, vec![]);
        }
        assert_eq!(config.lock().unwrap().folders, original.folders);
        assert_eq!(AppConfig::load().unwrap().folders, original.folders);

        let label = "加入 AI SDLC Hub 備份";
        let wait_for_confirmation = |app: &mut NoteSyncApp| {
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                let output = frame(app, &ctx, vec![]);
                if let Some(position) = text_position(&output, "確認加入備份") {
                    return position;
                }
                assert!(Instant::now() < deadline, "folder preview timed out");
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        let config_path = AppConfig::config_path().unwrap();
        let saved = config_path.with_extension("original");
        std::fs::rename(&config_path, &saved).unwrap();
        std::fs::create_dir(&config_path).unwrap();
        click(&mut app, &ctx, text_position(&first, label).unwrap());
        assert_eq!(config.lock().unwrap().folders, original.folders);
        let confirm = wait_for_confirmation(&mut app);
        click(&mut app, &ctx, confirm);
        assert!(!app.folder_error.is_empty());
        assert_eq!(config.lock().unwrap().folders, original.folders);
        std::fs::remove_dir(&config_path).unwrap();
        std::fs::rename(&saved, &config_path).unwrap();

        let confirm = wait_for_confirmation(&mut app);
        click(&mut app, &ctx, confirm);
        original.add_folder(hub);
        assert_eq!(config.lock().unwrap().folders, original.folders);
        assert_eq!(AppConfig::load().unwrap().folders, original.folders);
        assert!(
            config.lock().unwrap().notes_only.is_empty(),
            "Hub defaults to whole-repository backup"
        );
        assert!(text_position(&frame(&mut app, &ctx, vec![]), label).is_none());
        let ordinary = home.join("ordinary-notes");
        std::fs::create_dir(&ordinary).unwrap();
        app.preview_folder(ordinary.clone());
        let _ = wait_for_confirmation(&mut app);
        let output = frame(&mut app, &ctx, vec![]);
        click(&mut app, &ctx, text_position(&output, "取消").unwrap());
        assert!(app.folder_plan.is_none());
        assert_eq!(config.lock().unwrap().folders, original.folders);
        app.preview_folder(ordinary.clone());
        let confirm = wait_for_confirmation(&mut app);
        click(&mut app, &ctx, confirm);
        let current = config.lock().unwrap().clone();
        let ordinary = ordinary.canonicalize().unwrap();
        assert!(current.folders.contains(&ordinary));
        assert_eq!(current.notes_only, vec![ordinary.clone()]);
        app.preview_folder(ordinary.clone());
        assert!(app.folder_plan.is_none(), "duplicate must not change scope");
        assert_eq!(config.lock().unwrap().notes_only, current.notes_only);
        let note = ordinary.join("pinned.md");
        std::fs::write(&note, "Pinned text").unwrap();
        app.switch_tab(crate::tab_bar::Tab::Notes);
        app.open(&note, crate::editor_view::ViewMode::Preview);
        frame(&mut app, &ctx, vec![]);
        let output = frame(&mut app, &ctx, vec![]);
        click(&mut app, &ctx, text_position(&output, "釘選").unwrap());
        let persisted = AppConfig::load().unwrap();
        assert_eq!(persisted.pinned, vec![note.clone()]);
        assert_eq!(persisted.notes_only, vec![ordinary]);
        app.editor = None;
        let output = frame(&mut app, &ctx, vec![]);
        let pinned = text_position(&output, "釘選筆記").unwrap();
        click(&mut app, &ctx, pinned);
        assert_eq!(app.editor.as_ref().unwrap().path, note);
        let output = frame(&mut app, &ctx, vec![]);
        click(&mut app, &ctx, text_position(&output, "取消釘選").unwrap());
        assert!(AppConfig::load().unwrap().pinned.is_empty());
        app.scheduler.stop();
    }
}

//! Note creation, recovery and file-specific version information.
use super::{NoteSyncApp, OpenNote, ViewMode};
use crate::{git_ops, history_view, status::time_ago, widgets};
use eframe::egui;
use std::ffi::OsStr;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant, SystemTime};

#[derive(Default)]
pub(super) struct DocumentTools {
    dialog: Option<Dialog>,
    quick: bool,
    info: Option<FileInfo>,
    pending: Option<Receiver<FileInfo>>,
    checked: Option<Instant>,
    last_backup: Option<SystemTime>,
}

enum Dialog {
    New {
        root: PathBuf,
        name: String,
        error: String,
        focus: bool,
        composing: bool,
    },
    Compare {
        path: PathBuf,
        disk: String,
    },
    Restore(PathBuf),
}

struct FileInfo {
    backup: &'static str,
    modified: Option<SystemTime>,
}

impl DocumentTools {
    pub(super) fn reset_note(&mut self) {
        *self = Self::default();
    }

    pub(super) fn modal_open(&self) -> bool {
        self.dialog.is_some()
    }

    pub(super) fn invalidate(&mut self) {
        self.pending = None;
        self.info = None;
        self.checked = None;
    }

    fn refresh(&mut self, ctx: &egui::Context, git: &Path, root: Option<&Path>, path: &Path) {
        if let Some(receiver) = &self.pending {
            match receiver.try_recv() {
                Ok(info) => self.info = Some(info),
                Err(mpsc::TryRecvError::Empty) => return,
                Err(mpsc::TryRecvError::Disconnected) => self.info = None,
            }
            self.pending = None;
        }
        if self
            .checked
            .is_some_and(|at| at.elapsed() < Duration::from_secs(10))
        {
            return;
        }
        let (send, receive) = mpsc::channel();
        self.pending = Some(receive);
        self.checked = Some(Instant::now());
        let (git, root, path, ctx) = (
            git.to_owned(),
            root.map(Path::to_owned),
            path.to_owned(),
            ctx.clone(),
        );
        std::thread::spawn(move || {
            let info = FileInfo {
                backup: root.as_deref().map_or("不在備份資料夾", |root| {
                    version_state(&git, root, &path)
                }),
                modified: fs::metadata(path).and_then(|m| m.modified()).ok(),
            };
            if send.send(info).is_ok() {
                ctx.request_repaint();
            }
        });
    }
}

// A clean working tree alone says nothing about untracked or ignored notes.
fn version_state(git: &Path, root: &Path, path: &Path) -> &'static str {
    let Ok(relative) = path.strip_prefix(root) else {
        return "不在備份資料夾";
    };
    if !root.join(".git").exists() {
        return "尚未建立本機版本";
    }
    if !matches!(git_ops::outer_repo_root(git, root), Ok(None)) {
        return "無法確認 Git 根目錄";
    }
    // check-ignore rejects pathspec magic, including --literal-pathspecs.
    let relative = Path::new(".").join(relative);
    let code = |args: &[&str]| {
        let mut args: Vec<&OsStr> = args.iter().map(OsStr::new).collect();
        args.push(relative.as_os_str());
        git_ops::run_git(git, root, &args).ok()?.status.code()
    };
    match code(&["check-ignore", "-q", "--"]) {
        Some(0) => return "Git 已忽略，未備份",
        Some(1) => (),
        _ => return "無法確認備份狀態",
    }
    match code(&["--literal-pathspecs", "ls-files", "--error-unmatch", "--"]) {
        Some(1) => return "尚未追蹤",
        Some(0) => (),
        _ => return "無法確認備份狀態",
    }
    match code(&[
        "--literal-pathspecs",
        "diff",
        "--no-ext-diff",
        "--quiet",
        "HEAD",
        "--",
    ]) {
        Some(0) => "與本機版本一致",
        Some(1) => "有變更待備份",
        _ => "尚無可比對的版本",
    }
}

#[cfg(test)]
fn create_note(root: &Path, title: &str) -> Result<PathBuf, String> {
    create_with_text(root, title, "")
}

fn create_with_text(root: &Path, title: &str, body: &str) -> Result<PathBuf, String> {
    let title = title.trim();
    if title.is_empty()
        || title.starts_with('.')
        || title.contains(['/', '\\', ':'])
        || title.chars().any(char::is_control)
        || !matches!(
            Path::new(title).components().next(),
            Some(Component::Normal(_))
        )
    {
        return Err("請輸入檔名，不可使用隱藏檔名或路徑。".into());
    }
    let name = if title.to_ascii_lowercase().ends_with(".md")
        || title.to_ascii_lowercase().ends_with(".markdown")
    {
        title.to_owned()
    } else {
        format!("{title}.md")
    };
    let canonical = root.canonicalize().map_err(|e| e.to_string())?;
    if canonical != root {
        return Err("資料夾路徑已變更，請重新加入。".into());
    }
    let path = canonical.join(&name);
    let dir = crate::safe_files::directory(root).map_err(|e| e.to_string())?;
    crate::safe_files::create(&dir, &name, body).map_err(|err| match err.kind() {
        std::io::ErrorKind::AlreadyExists => "已有同名檔案，請換個名稱。".to_owned(),
        _ => format!("無法新增筆記：{err}"),
    })?;
    Ok(path)
}

impl NoteSyncApp {
    pub(super) fn begin_quick_note(&mut self) {
        self.begin_new_note();
        if let Some(Dialog::New { name, .. }) = &mut self.document.dialog {
            self.document.quick = true;
            *name = chrono::Local::now()
                .format("速記 %Y%m%d-%H%M%S")
                .to_string();
        }
    }
    pub(super) fn begin_new_note(&mut self) {
        self.document.quick = false;
        let folders = self.folders();
        let Some(root) = folders
            .iter()
            .find(|root| {
                self.editor
                    .as_ref()
                    .is_some_and(|e| e.path.starts_with(root))
            })
            .or_else(|| folders.first())
        else {
            self.folder_error = "請先加入筆記資料夾。".into();
            return;
        };
        if self.editor.as_ref().is_some_and(|e| e.is_composing) {
            self.open_error = "請先完成輸入法選字。".into();
            return;
        }
        self.document.dialog = Some(Dialog::New {
            root: root.clone(),
            name: String::new(),
            error: String::new(),
            focus: true,
            composing: false,
        });
    }

    pub(super) fn document_actions(&mut self, ui: &mut egui::Ui) {
        let Some(note) = &self.editor else { return };
        let path = note.path.clone();
        let report = self.scheduler.last_report().map(|r| r.finished_at);
        if self.document.last_backup != report {
            self.document.invalidate();
            self.document.last_backup = report;
        }
        let cfg = self.config.lock().unwrap();
        let root = cfg.folders.iter().find(|f| path.starts_with(f));
        let pinned = cfg.pinned.contains(&path);
        self.document
            .refresh(ui.ctx(), &cfg.git_path, root.map(PathBuf::as_path), &path);
        let can_pin = root.is_some();
        drop(cfg);
        let mut toggle = false;
        let mut copy = false;
        let mut compare = false;
        let mut restore = false;
        ui.horizontal_wrapped(|ui| {
            if can_pin {
                toggle = ui
                    .small_button(if pinned { "取消釘選" } else { "釘選" })
                    .clicked();
            }
            let label = if note.is_unreadable {
                "無法核對原檔"
            } else if note.has_conflict {
                "外部版本有變更"
            } else if note.is_dirty() {
                "編輯尚未備份"
            } else {
                self.document
                    .info
                    .as_ref()
                    .map_or("正在檢查版本…", |i| i.backup)
            };
            ui.small(label);
            ui.small(format!("{} 字", note.text.chars().count()));
            if let Some(age) = self
                .document
                .info
                .as_ref()
                .and_then(|info| info.modified)
                .and_then(|m| m.elapsed().ok())
            {
                ui.small(format!("修改於{}", time_ago(age)));
            }
        });
        if note.has_conflict || note.is_unreadable || (!note.error.is_empty() && note.is_dirty()) {
            ui.colored_label(ui.visuals().warn_fg_color, "保留中的內容尚未寫回原檔。");
            ui.add_enabled_ui(!note.is_composing && !self.scheduler.is_running(), |ui| {
                ui.horizontal_wrapped(|ui| {
                    if note.has_conflict {
                        compare = ui.button("比較差異").clicked();
                    }
                    copy = ui.button("保留我的副本").clicked();
                    if note.is_unreadable && matches!(path.try_exists(), Ok(false)) {
                        restore = ui.button("重新建立原檔…").clicked();
                    }
                });
            });
        }
        if copy {
            match note.save_copy() {
                Ok(new_path) => {
                    self.open(&new_path, ViewMode::Edit);
                    self.after_save();
                }
                Err(e) => self.open_error = format!("無法保留副本：{e}"),
            }
        } else if compare {
            match OpenNote::load(&path) {
                Ok(external) => {
                    self.document.dialog = Some(Dialog::Compare {
                        path: path.clone(),
                        disk: external.text,
                    })
                }
                Err(e) => self.open_error = format!("無法讀取外部版本：{e}"),
            }
        } else if restore {
            self.document.dialog = Some(Dialog::Restore(path.clone()));
        }
        if toggle {
            self.update_config(|cfg| {
                if pinned {
                    cfg.pinned.retain(|p| p != &path);
                } else if !cfg.pinned.contains(&path) {
                    cfg.pinned.push(path);
                }
            });
        }
    }

    pub(super) fn show_document_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut dialog) = self.document.dialog.take() else {
            return;
        };
        let modal = egui::Modal::new(egui::Id::new("document-action")).show(ctx, |ui| {
            ui.set_width((ctx.screen_rect().width() - 72.0).clamp(220.0, 540.0));
            match &mut dialog {
                Dialog::New { root, name, error, focus, composing } => {
                    let quick = self.document.quick;
                    ui.heading(if quick { "快速記錄" } else { "新增筆記" });
                    let folders = self.folders();
                    if !folders.contains(root) {
                        return true;
                    }
                    egui::ComboBox::from_id_salt("note-root").selected_text(crate::labels::folder_label(root, &folders)).show_ui(ui, |ui| {
                        for folder in &folders {
                            if ui.selectable_value(root, folder.clone(), crate::labels::folder_label(folder, &folders)).changed() {
                                error.clear();
                            }
                        }
                    });
                    ui.add(egui::Label::new(root.display().to_string()).wrap());
                    let id = ui.make_persistent_id(if quick { "quick-note-text" } else { "new-note-name" });
                    let focused = ui.memory(|memory| memory.has_focus(id));
                    let choosing = name_ime_active(ui, composing);
                    let field = if quick {
                        ui.add(egui::TextEdit::singleline(name).desired_width(f32::INFINITY));
                        ui.small("⌘Enter 儲存到上方資料夾，套用該資料夾的備份與推送設定。取消後保留草稿至本次程式結束。");
                        ui.add(
                            egui::TextEdit::multiline(&mut self.commands.quick_text)
                                .id(id)
                                .desired_width(f32::INFINITY)
                                .desired_rows(6)
                                .hint_text("記下想法…"),
                        )
                    } else {
                        ui.add(
                            egui::TextEdit::singleline(name)
                                .id(id)
                                .return_key(None)
                                .desired_width(f32::INFINITY)
                                .hint_text("筆記名稱，自動加上 .md"),
                        )
                    };
                    if field.changed() {
                        error.clear();
                    }
                    if std::mem::take(focus) {
                        field.request_focus();
                    }
                    if !error.is_empty() {
                        ui.colored_label(ui.visuals().error_fg_color, &*error);
                    }
                    let ready = !self.scheduler.is_running() && !name.trim().is_empty() && !*composing && (!quick || !self.commands.quick_text.trim().is_empty());
                    let submit =
                        focused && field.has_focus() && !choosing && ui.input_mut(|input| input.consume_key(if quick { egui::Modifiers::COMMAND } else { egui::Modifiers::NONE }, egui::Key::Enter));
                    let (cancel, create) = ui
                        .horizontal(|ui| {
                            let cancel = ui.button("取消").clicked();
                            let create = widgets::add_primary_button(ui, ready, widgets::primary_button("建立筆記", 13.5)).clicked();
                            (cancel, create)
                        })
                        .inner;
                    if cancel {
                        return true;
                    }
                    if ready && (create || submit) {
                        if !self.save_before_leaving() {
                            self.open_error = "請先處理目前筆記的儲存問題。".into();
                            return true;
                        }
                        let body = if quick { self.commands.quick_text.as_str() } else { "" };
                        match create_with_text(root, name, body) {
                            Ok(path) => {
                                if quick {
                                    self.commands.quick_text.clear();
                                }
                                self.open(&path, ViewMode::Edit);
                                self.was_editing = false;
                                self.after_save();
                                return true;
                            }
                            Err(reason) => {
                                *error = reason;
                                field.request_focus();
                            }
                        }
                    }
                }
                Dialog::Compare { path, disk } => {
                    let Some(note) = self.editor.as_mut().filter(|e| &e.path == path && e.has_conflict) else {
                        return true;
                    };
                    ui.heading("比較外部版本");
                    ui.label("使用外部版本會捨棄未儲存的編輯。可先取消，回到筆記保留副本。");
                    let action = ui
                        .horizontal_wrapped(|ui| {
                            if ui.button("取消").clicked() {
                                Some(false)
                            } else if ui.button("捨棄編輯並使用外部版本").clicked() {
                                Some(true)
                            } else {
                                None
                            }
                        })
                        .inner;
                    if let Some(discard) = action {
                        if discard && note.reload_if_unchanged(disk) {
                            self.clear_undo = true;
                            self.open_error.clear();
                            self.document.invalidate();
                        }
                        return true;
                    }
                    ui.allocate_ui(egui::vec2(ui.available_width(), (ctx.screen_rect().height() * 0.45).max(80.0)), |ui| {
                        history_view::show_diff(ui, &note.text, disk)
                    });
                }
                Dialog::Restore(path) => {
                    let Some(note) = self.editor.as_mut().filter(|e| &e.path == path) else {
                        return true;
                    };
                    ui.heading("在原位置重新建立筆記？");
                    widgets::secondary_label(ui, &path.display().to_string());
                    if ui.button("取消").clicked() {
                        return true;
                    }
                    if ui.button("重新建立").clicked() {
                        if note.restore_missing() {
                            self.after_save();
                        }
                        return true;
                    }
                }
            }
            false
        });
        if !modal.inner && !modal.should_close() {
            self.document.dialog = Some(dialog);
        }
    }
}

// Return can arrive in the same frame that commits the last candidate.
fn name_ime_active(ui: &egui::Ui, composing: &mut bool) -> bool {
    let mut choosing = *composing;
    ui.input(|input| {
        for event in &input.events {
            if let egui::Event::Ime(ime) = event {
                choosing = true;
                match ime {
                    egui::ImeEvent::Preedit(text) => *composing = !text.is_empty(),
                    egui::ImeEvent::Commit(_) | egui::ImeEvent::Disabled => *composing = false,
                    egui::ImeEvent::Enabled => {}
                }
            }
        }
    });
    choosing
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changing_the_destination_clears_the_old_duplicate_warning_without_creating() {
        use crate::{config::AppConfig, scheduler::Scheduler};
        use std::sync::{atomic::AtomicBool, Arc, Mutex};
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("work");
        let second = dir.path().join("private");
        fs::create_dir(&first).unwrap();
        fs::create_dir(&second).unwrap();
        let config = Arc::new(Mutex::new(AppConfig {
            folders: vec![first.clone(), second.clone()],
            ..Default::default()
        }));
        let dirty = Arc::new(AtomicBool::new(false));
        let scheduler = Scheduler::start(config.clone(), dirty.clone());
        scheduler.set_paused(true);
        let mut app = NoteSyncApp::embedded(config, dirty, scheduler);
        app.document.dialog = Some(Dialog::New {
            root: first,
            name: "plan".into(),
            error: "已有同名檔案，請換個名稱。".into(),
            focus: false,
            composing: false,
        });
        let ctx = egui::Context::default();
        ctx.style_mut(|style| style.animation_time = 0.0);
        let mut render = |events| {
            let input = egui::RawInput {
                events,
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(740.0, 500.0),
                )),
                ..Default::default()
            };
            ctx.run(input, |ctx| app.show_document_dialog(ctx))
        };
        for label in ["work", "private"] {
            render(vec![]);
            let pos = crate::app_ui::hub_tests::text_position(&render(vec![]), label).unwrap();
            let click = |pressed| egui::Event::PointerButton {
                pos,
                pressed,
                button: egui::PointerButton::Primary,
                modifiers: egui::Modifiers::NONE,
            };
            render(vec![
                egui::Event::PointerMoved(pos),
                click(true),
                click(false),
            ]);
        }
        assert!(
            matches!(&app.document.dialog, Some(Dialog::New { root, error, .. })
            if root == &second && error.is_empty())
        );
        assert!(!second.join("plan.md").exists());
        app.finish_embedded();
    }

    #[test]
    fn create_never_escapes_or_replaces() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        for invalid in [
            "..",
            "../outside",
            "/tmp/other",
            ".git",
            "ab/c",
            "a\\b",
            " ",
        ] {
            assert!(create_note(&root, invalid).is_err());
        }
        let note = create_note(&root, "測試").unwrap();
        fs::write(&note, "original").unwrap();
        assert!(create_note(&root, "測試.md").is_err());
        assert_eq!(fs::read_to_string(note).unwrap(), "original");
    }

    #[test]
    fn file_state_distinguishes_ignored_untracked_modified_and_committed() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let git = Path::new("git");
        let run =
            |args: &[&str]| assert!(git_ops::run_git(git, &root, args).unwrap().status.success());
        run(&["init", "-q"]);
        let path = create_note(&root, "筆記").unwrap();
        fs::write(root.join(".gitignore"), "*.md\n").unwrap();
        assert_eq!(version_state(git, &root, &path), "Git 已忽略，未備份");
        fs::write(root.join(".gitignore"), "").unwrap();
        assert_eq!(version_state(git, &root, &path), "尚未追蹤");
        run(&["add", "-A"]);
        run(&[
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-qm",
            "test",
        ]);
        assert_eq!(version_state(git, &root, &path), "與本機版本一致");
        fs::write(&path, "changed").unwrap();
        assert_eq!(version_state(git, &root, &path), "有變更待備份");
    }
}

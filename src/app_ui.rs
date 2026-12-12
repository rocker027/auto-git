//! Main window: note list on the left, the open note on the right.

use crate::ai_assist::AiAssist;
use crate::config::AppConfig;
use crate::editor::OpenNote;
use crate::editor_view::{
    forget_undo, resolve_note_link, show_editor_header, show_preview, show_text_editor,
    toggled_mode, ViewMode,
};
use crate::extra_search::{ExtraSearch, QmdSettings};
use crate::history_view::HistoryPanel;
use crate::notes::{self, FolderNotes};
use crate::platform::choose_folder;
use crate::scheduler::Scheduler;
use crate::tab_bar::{tab_after_keys, Tab, TabKeys};
use crate::theme::{self, CARD_RADIUS};
use crate::widgets;
use crate::window_life::{self, CloseAction};
use eframe::egui::{self, Id};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

mod ai_panel;
mod backup_tab;
mod commands;
mod document;
mod embedded;
mod folder_plan;
#[cfg(test)]
mod hub_tests;
mod navigation;
mod push_review;
mod recovery;
mod sidebar;
mod tasks;
mod watcher;

const RESCAN_EVERY: Duration = Duration::from_secs(120);
const SEARCH_ID: &str = "note-search";
/// Insets for the sidebar controls and list.
const SIDEBAR_MARGIN: egui::Margin = egui::Margin {
    left: 12,
    right: 12,
    top: 10,
    bottom: 10,
};
const DIALOG_TITLE_SIZE: f32 = 20.0;

/// Something waiting on the "save first?" question.
enum Pending {
    Open(PathBuf, ViewMode),
    /// Quit the app after the question.
    Close,
    /// Hide the window into the menu bar after the question.
    Hide,
}

enum Choice {
    Save,
    Discard,
    Cancel,
}

struct ScanResult {
    library: Vec<FolderNotes>,
    tasks: Vec<tasks::Task>,
}

pub struct NoteSyncApp {
    config: Arc<Mutex<AppConfig>>,
    scheduler: Scheduler,
    dirty_editor: Arc<AtomicBool>,
    library: Vec<FolderNotes>,
    scan: Option<Receiver<ScanResult>>,
    task_index: Vec<tasks::Task>,
    rescan_queued: bool,
    last_scan: Instant,
    query: String,
    search_cache: sidebar::SearchCache,
    full_index: bool,
    push_review: Option<push_review::Review>,
    push_enable: Option<push_review::Enable>,
    recovery: Option<recovery::Recovery>,
    board: Option<tasks::Board>,
    commands: commands::Commands,
    navigation: navigation::Navigation,
    page_size: usize,
    watcher: watcher::LibraryWatcher,
    document: document::DocumentTools,
    folder_plan: Option<folder_plan::FolderPlan>,
    extra: ExtraSearch,
    editor: Option<OpenNote>,
    open_error: String,
    recovery_notice: Option<String>,
    folder_error: String,
    pending: Option<Pending>,
    may_close: bool,
    /// Folders explicitly opened by the user; all start collapsed.
    expanded: HashSet<PathBuf>,
    recent_open: bool,
    /// Active note or backup workspace.
    tab: Tab,
    requested_tab: Option<Tab>,
    /// Editor, rendered Markdown, or backed-up versions of the open note.
    mode: ViewMode,
    /// The editor was shown last frame; when it comes back it gets the focus back.
    was_editing: bool,
    deferred_ime: Vec<egui::Event>,
    history: HistoryPanel,
    /// A local pass for B cannot clear a save waiting for a pass for A.
    last_saved: std::collections::HashMap<PathBuf, SystemTime>,
    markdown_cache: egui_commonmark::CommonMarkCache,
    /// The editor text was just (re)loaded; old undo steps must not come back.
    clear_undo: bool,
    menus: Option<SystemMenus>,
    hub_folder: Option<PathBuf>,
    ai: AiAssist,
}

/// Tray menu and app menu. Kept alive here so the system keeps showing them.
pub struct SystemMenus {
    pub tray: Option<tray_icon::TrayIcon>,
    pub show_item: tray_icon::menu::MenuItem,
    pub backup_status: crate::tray_status::TrayStatus,
    /// Tray "結束" and the app menu's ⌘Q item; both go through the unsaved-text check.
    pub quit_items: Vec<tray_icon::menu::MenuItem>,
    pub app_menu: Option<tray_icon::menu::Menu>,
    /// Set by the menu handler when Quit was chosen, so the close request ends the app.
    pub quitting: Arc<AtomicBool>,
}

impl NoteSyncApp {
    pub fn new(
        config: Arc<Mutex<AppConfig>>,
        dirty_editor: Arc<AtomicBool>,
        scheduler: Scheduler,
        menus: SystemMenus,
    ) -> Self {
        Self::from_parts(config, dirty_editor, scheduler, Some(menus))
    }

    fn from_parts(
        config: Arc<Mutex<AppConfig>>,
        dirty_editor: Arc<AtomicBool>,
        scheduler: Scheduler,
        menus: Option<SystemMenus>,
    ) -> Self {
        let mut app = Self {
            config,
            scheduler,
            dirty_editor,
            library: Vec::new(),
            scan: None,
            task_index: Vec::new(),
            rescan_queued: false,
            last_scan: Instant::now(),
            query: String::new(),
            search_cache: Default::default(),
            full_index: false,
            push_review: None,
            push_enable: None,
            recovery: None,
            board: None,
            commands: Default::default(),
            navigation: Default::default(),
            page_size: notes::MAX_NOTES_PER_FOLDER,
            watcher: Default::default(),
            document: Default::default(),
            folder_plan: None,
            extra: ExtraSearch::default(),
            editor: None,
            open_error: String::new(),
            recovery_notice: None,
            folder_error: String::new(),
            pending: None,
            may_close: false,
            clear_undo: false,
            expanded: HashSet::new(),
            recent_open: true,
            tab: Tab::Notes,
            requested_tab: None,
            mode: ViewMode::Edit,
            was_editing: true,
            deferred_ime: Vec::new(),
            history: HistoryPanel::default(),
            last_saved: Default::default(),
            markdown_cache: egui_commonmark::CommonMarkCache::default(),
            menus,
            hub_folder: None,
            ai: AiAssist::default(),
        };
        app.rescan();
        app
    }

    fn folders(&self) -> Vec<PathBuf> {
        self.config.lock().unwrap().folders.clone()
    }

    fn editor_dirty(&self) -> bool {
        self.editor.as_ref().is_some_and(OpenNote::is_dirty)
    }

    // ---- notes library ------------------------------------------------------

    fn rescan(&mut self) {
        if self.scan.is_some() {
            self.rescan_queued = true;
            return;
        }
        let folders = self.folders();
        self.watcher.set_roots(&folders);
        let page = self.page_size;
        let previous = self.library.clone();
        let (sender, receiver) = mpsc::channel();
        let limit = if self.full_index {
            usize::MAX
        } else {
            256 * 1024
        };
        std::thread::spawn(move || {
            let library = notes::scan_page(&folders, &previous, limit, page, 128 * 1024 * 1024);
            let tasks = tasks::tasks(&library);
            let _ = sender.send(ScanResult { library, tasks });
        });
        self.scan = Some(receiver);
        self.last_scan = Instant::now();
    }

    fn poll_library(&mut self) {
        if let Some(receiver) = &self.scan {
            match receiver.try_recv() {
                Ok(scan) => {
                    self.library = scan.library;
                    self.task_index = scan.tasks;
                    self.search_cache.clear();
                    self.scan = None;
                    self.last_scan = Instant::now();
                }
                Err(mpsc::TryRecvError::Disconnected) => self.scan = None,
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        let interval = if self.watcher.fallback {
            Duration::from_secs(10)
        } else {
            RESCAN_EVERY
        };
        if self.scan.is_none()
            && (self.rescan_queued || self.watcher.due() || self.last_scan.elapsed() > interval)
        {
            self.rescan_queued = false;
            self.rescan();
        }
    }

    // ---- folders ------------------------------------------------------------

    fn pick_and_add_folder(&mut self) {
        match choose_folder() {
            Ok(Some(path)) => self.add_folder(path),
            Ok(None) => {}
            Err(message) => self.folder_error = message,
        }
    }

    fn add_folder(&mut self, path: PathBuf) {
        if !path.is_dir() {
            self.folder_error = "這不是資料夾".into();
            return;
        }
        self.preview_folder(path);
    }

    fn remove_folder(&mut self, path: &Path) {
        if self.update_folders(|cfg| cfg.remove_folder(path)) {
            self.expanded.remove(path);
        }
    }

    fn update_folders(&mut self, change: impl FnOnce(&mut AppConfig)) -> bool {
        let saved = self.update_config(change);
        if saved {
            self.document.invalidate();
            self.rescan();
        }
        saved
    }

    fn update_config(&mut self, change: impl FnOnce(&mut AppConfig)) -> bool {
        self.try_update_config(|cfg| {
            change(cfg);
            Ok(())
        })
    }

    fn try_update_config(
        &mut self,
        change: impl FnOnce(&mut AppConfig) -> anyhow::Result<()>,
    ) -> bool {
        let mut config = self.config.lock().unwrap();
        let saved = self
            .scheduler
            .config_for_update(&config)
            .and_then(|mut updated| {
                let original = updated.clone();
                change(&mut updated)?;
                if self.scheduler.uses_profile() {
                    updated.save_if_current(&original)?;
                }
                Ok(updated)
            });
        match saved {
            Ok(updated) => {
                *config = updated;
                self.folder_error.clear();
                true
            }
            Err(err) => {
                self.folder_error = format!("無法儲存設定：{err}");
                false
            }
        }
    }

    // ---- editor -------------------------------------------------------------

    fn request_open(&mut self, path: PathBuf) {
        let mode = if self.menus.is_none() {
            ViewMode::Preview
        } else {
            self.mode
        };
        self.request_open_in_mode(path, mode);
    }

    fn request_open_in_mode(&mut self, path: PathBuf, mode: ViewMode) {
        if self.editor.as_ref().is_some_and(|note| note.is_composing) {
            self.navigation.cancel();
            return;
        }
        let same = self.editor.as_ref().is_some_and(|e| e.path == path);
        if same {
            self.navigation.cancel();
            return;
        }
        if self.save_before_leaving() {
            self.open(&path, mode);
        } else {
            self.pending = Some(Pending::Open(path, mode));
        }
    }

    /// Saves unsaved text before switching away or closing.
    /// False only when the text was not written (conflict, unreadable file, or write error).
    fn save_before_leaving(&mut self) -> bool {
        let Some(editor) = self.editor.as_mut() else {
            return true;
        };
        if !editor.is_dirty() {
            return true;
        }
        // Unattended: refuses when the file cannot be read, so the dialog asks instead.
        let saved = editor.save_if_dirty();
        if saved {
            self.after_save();
        }
        saved
    }

    fn after_save(&mut self) {
        self.collect_recovery_notice();
        self.document.invalidate();
        if let Some(note) = &self.editor {
            for root in self
                .folders()
                .into_iter()
                .filter(|root| note.path.starts_with(root))
            {
                self.last_saved.insert(root, SystemTime::now());
            }
        }
        self.rescan();
    }

    fn open(&mut self, path: &Path, mode: ViewMode) {
        match OpenNote::load(path) {
            Ok(note) => {
                self.navigation.opened(
                    path,
                    self.editor.as_ref().map(|e| (e.path.as_path(), self.mode)),
                );
                self.document.reset_note();
                self.history.forget();
                self.mode = mode;
                self.editor = Some(note);
                self.deferred_ime.clear();
                self.open_error.clear();
                self.clear_undo = true;
                self.was_editing = false;
            }
            Err(err) => {
                self.navigation.cancel();
                self.open_error = format!("打不開「{}」：{err}", notes::note_title(path));
            }
        }
    }

    fn save(&mut self) -> bool {
        let saved = self.editor.as_mut().is_some_and(OpenNote::save);
        if saved {
            self.after_save();
        }
        saved
    }

    fn resolve_pending(&mut self, choice: Choice, ctx: &egui::Context) {
        let Some(pending) = self.pending.take() else {
            return;
        };
        let go_on = match choice {
            Choice::Cancel => false,
            // A retry observes the same conflict checks as an automatic save.
            Choice::Save => !self.editor_dirty() || self.save(),
            Choice::Discard => {
                self.discard_unsaved_note();
                true
            }
        };
        if !go_on {
            self.navigation.cancel();
            return;
        }
        match pending {
            Pending::Open(path, mode) => self.open(&path, mode),
            Pending::Close => {
                self.may_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
            Pending::Hide => window_life::hide_app(ctx),
        }
    }

    // ---- window events ------------------------------------------------------

    /// The close button hides the window; Quit ends the app.
    /// Either way unsaved text is saved first, or the user is asked.
    fn guard_close(&mut self, ctx: &egui::Context) {
        if !ctx.input(|input| input.viewport().close_requested()) {
            return;
        }
        let Some(menus) = &self.menus else { return };
        let is_quitting = menus.quitting.swap(false, Ordering::SeqCst);
        let may_close = self.may_close;
        let action =
            window_life::on_close_request(is_quitting, may_close, || self.save_before_leaving());
        if action != CloseAction::Allow {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        }
        match action {
            CloseAction::Allow => {}
            CloseAction::Hide => window_life::hide_app(ctx),
            // A quit question already on screen stays a quit.
            CloseAction::AskThenHide if matches!(self.pending, Some(Pending::Close)) => {}
            CloseAction::AskThenHide => self.pending = Some(Pending::Hide),
            CloseAction::AskThenQuit => {
                window_life::show_app(ctx);
                self.pending = Some(Pending::Close);
            }
        }
    }

    fn request_tab(&mut self, target: Tab) {
        if self.tab == Tab::Notes {
            // Render the editor before saving so this frame's text and IME events reach it.
            self.requested_tab = Some(target);
        } else {
            // ⌘F needs the Notes search box to exist in this frame to receive focus.
            self.tab = target;
        }
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        if self.command_keys(ctx) {
            return;
        }
        let command = egui::Modifiers::COMMAND;
        if ctx.input_mut(|input| input.consume_key(command, egui::Key::N)) {
            self.request_tab(Tab::Notes);
            self.begin_new_note();
        }
        let (save, toggle_preview, tab_keys) = ctx.input_mut(|input| {
            (
                input.consume_key(command, egui::Key::S),
                input.consume_key(command, egui::Key::E),
                TabKeys {
                    find: input.consume_key(command, egui::Key::F),
                    notes: input.consume_key(command, egui::Key::Num1),
                    backup: input.consume_key(command, egui::Key::Num2),
                },
            )
        });
        // Before the focus request below: the search field is only drawn in the notes tab.
        let requested_tab = tab_after_keys(self.tab, tab_keys);
        if requested_tab != self.tab {
            self.request_tab(requested_tab);
        }
        if toggle_preview
            && self.tab == Tab::Notes
            && self.editor.as_ref().is_some_and(|e| !e.is_composing)
        {
            self.mode = toggled_mode(self.mode);
        }
        let can_save = self
            .editor
            .as_ref()
            .is_some_and(|e| e.is_dirty() && !e.has_conflict && !e.is_composing);
        if save && can_save {
            self.save();
        }
        if tab_keys.find {
            ctx.memory_mut(|memory| memory.request_focus(Id::new(SEARCH_ID)));
        }
    }

    // ---- editor panel -------------------------------------------------------

    fn show_editor(&mut self, ui: &mut egui::Ui) {
        self.collect_recovery_notice();
        if let Some(notice) = &self.recovery_notice {
            ui.colored_label(ui.visuals().warn_fg_color, notice);
            if ui.small_button("已記下復原路徑").clicked() {
                self.recovery_notice = None;
            }
        }
        if !self.open_error.is_empty() {
            ui.colored_label(ui.visuals().error_fg_color, &self.open_error);
        }
        self.navigation_strip(ui);
        ui.horizontal_wrapped(|ui| {
            self.document_menu(ui);
            self.document_actions(ui);
        });
        let clear_undo = std::mem::take(&mut self.clear_undo);
        let Some(editor) = self.editor.as_mut() else {
            show_empty_note_sheet(ui);
            return;
        };
        let composing = editor.is_composing;
        show_editor_header(ui, editor, &mut self.mode);
        if composing && self.mode != ViewMode::Split {
            self.mode = ViewMode::Edit;
        }
        let editor_id = Id::new(("note-editor", &editor.path));
        if clear_undo {
            forget_undo(ui.ctx(), editor_id);
        }
        let mut linked = None;
        let mut restored = None;
        if self.mode != ViewMode::History {
            self.history.forget();
        }
        match self.mode {
            ViewMode::Preview => {
                editor.is_composing = false;
                let links = ui
                    .push_id(&editor.path, |ui| {
                        show_preview(ui, &editor.text, &mut self.markdown_cache)
                    })
                    .inner;
                linked = links
                    .iter()
                    .find_map(|url| resolve_note_link(&editor.path, url));
            }
            ViewMode::History => {
                editor.is_composing = false;
                let git = self.config.lock().unwrap().git_path.clone();
                let can_write = !self.scheduler.is_running();
                restored =
                    self.history
                        .show_with_current(ui, &editor.path, &git, can_write, &editor.text);
            }
            ViewMode::Split if ui.available_width() >= 560.0 => {
                ui.columns(2, |columns| {
                    if composing {
                        embedded::show_composing_editor(
                            &mut columns[0],
                            editor,
                            editor_id,
                            &mut self.deferred_ime,
                        );
                    } else {
                        show_text_editor(&mut columns[0], editor, editor_id);
                    }
                    let links = columns[1]
                        .push_id(&editor.path, |ui| {
                            show_preview(ui, &editor.text, &mut self.markdown_cache)
                        })
                        .inner;
                    linked = links
                        .iter()
                        .find_map(|url| resolve_note_link(&editor.path, url));
                });
                if !self.was_editing {
                    ui.ctx()
                        .memory_mut(|memory| memory.request_focus(editor_id));
                }
            }
            ViewMode::Edit | ViewMode::Split => {
                if self.mode == ViewMode::Split {
                    ui.small("加寬視窗即可並排預覽，目前顯示編輯器。");
                }
                if composing {
                    embedded::show_composing_editor(ui, editor, editor_id, &mut self.deferred_ime);
                } else {
                    show_text_editor(ui, editor, editor_id);
                }
                // After the TextEdit: a click on 「編輯」 this frame would otherwise drop the focus again.
                if !self.was_editing {
                    ui.ctx()
                        .memory_mut(|memory| memory.request_focus(editor_id));
                }
            }
        }
        self.was_editing = matches!(self.mode, ViewMode::Edit | ViewMode::Split);
        if let Some(path) = restored {
            // The copy of an old version is a new unsaved-to-git file; open it to edit.
            self.after_save();
            self.request_open_in_mode(path, ViewMode::Edit);
        } else if let Some(path) = linked {
            self.request_open(path);
        }
    }

    fn autosave(&mut self) {
        // A backup run may be reading the folder; a half-written file would land in a commit.
        if self.scheduler.is_running() {
            return;
        }
        if self
            .editor
            .as_mut()
            .is_some_and(|e| e.autosave(Instant::now()))
        {
            self.after_save();
        }
    }

    // ---- first run ----------------------------------------------------------

    fn show_welcome(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let top_space = ((ui.available_height() - 290.0) * 0.36).clamp(16.0, 110.0);
                ui.add_space(top_space);
                theme::centered_column(ui, 480.0, |ui| {
                    theme::section_card(ui).inner_margin(28).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.spacing_mut().item_spacing.y = 10.0;
                        show_welcome_heading(ui);
                        widgets::secondary_label(
                            ui,
                            "可閱讀資料夾內的 Markdown 筆記。自動備份會把檔案變更存成這台 Mac 上的 Git 版本。",
                        );
                        if self.config.lock().unwrap().auto_push {
                            widgets::secondary_label(
                                ui,
                                "目前已開啟自動推送，備份也會傳到資料夾設定的 Git 遠端。",
                            );
                        }
                        self.show_welcome_actions(ui);
                        if let Some(reason) = self.scheduler.backup_blocker() {
                            ui.colored_label(ui.visuals().error_fg_color, reason);
                        }
                        self.show_folder_error(ui);
                    });
                });
            });
    }

    fn show_welcome_actions(&mut self, ui: &mut egui::Ui) {
        if let Some(path) = self.unwatched_hub_folder() {
            theme::recessed_box(ui, 10).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(path.display().to_string())
                            .monospace()
                            .size(12.5),
                    )
                    .wrap(),
                );
            });
            ui.add_space(2.0);
            ui.horizontal_wrapped(|ui| {
                let hub_btn = widgets::primary_button("加入 AI SDLC Hub 備份", 14.0);
                if widgets::add_primary_button(ui, true, hub_btn).clicked() {
                    self.add_folder(path);
                }
                if ui.button("選擇其他資料夾…").clicked() {
                    self.pick_and_add_folder();
                }
            });
        } else {
            ui.add_space(2.0);
            let choose_btn = widgets::primary_button("選擇資料夾…", 14.0);
            if widgets::add_primary_button(ui, true, choose_btn).clicked() {
                self.pick_and_add_folder();
            }
        }
    }

    fn show_unsaved_dialog(&mut self, ctx: &egui::Context) {
        if self.pending.is_none() {
            return;
        }
        let Some(editor) = self.editor.as_ref() else {
            self.pending = None;
            return;
        };
        // A retry in the background may already have saved it.
        if !editor.is_dirty() {
            self.resolve_pending(Choice::Save, ctx);
            return;
        }
        let title = notes::note_title(&editor.path);
        let can_retry = !editor.has_conflict && !editor.is_unreadable;
        let reason = if editor.has_conflict {
            "這則筆記在別的地方被改過了。".to_string()
        } else if editor.is_unreadable {
            format!(
                "{}\n取消後可保留副本。原檔已移除時，也可選擇重新建立。",
                editor.error
            )
        } else {
            editor.error.clone()
        };
        let mut choice = None;
        // Only shown when saving failed; normal edits are saved on their own.
        let frame = egui::Frame::popup(&ctx.style())
            .inner_margin(20.0)
            .corner_radius(CARD_RADIUS);
        let modal = egui::Modal::new(Id::new("unsaved"))
            .frame(frame)
            .show(ctx, |ui| {
                ui.set_width(360.0);
                let heading = egui::RichText::new(format!("「{title}」存不進去"))
                    .size(DIALOG_TITLE_SIZE)
                    .strong();
                ui.add(egui::Label::new(heading).wrap());
                if !reason.is_empty() {
                    ui.label(&reason);
                }
                ui.add_space(16.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let retry = widgets::primary_button("再試一次", 15.0);
                    if can_retry && widgets::add_primary_button(ui, true, retry).clicked() {
                        choice = Some(Choice::Save);
                    }
                    if ui.button("放棄修改").clicked() {
                        choice = Some(Choice::Discard);
                    }
                    if ui.button("取消").clicked() {
                        choice = Some(Choice::Cancel);
                    }
                });
            });
        if modal.should_close() && choice.is_none() {
            choice = Some(Choice::Cancel);
        }
        if let Some(choice) = choice {
            self.resolve_pending(choice, ctx);
        }
    }

    fn refresh_editor(&mut self) {
        if self.editor.as_mut().is_some_and(OpenNote::poll_disk) {
            self.document.invalidate();
            self.clear_undo = true;
        }
        self.scheduler.dirty_path(
            self.editor
                .as_ref()
                .filter(|_| self.has_unsaved_note())
                .map(|e| e.path.clone()),
        );
        self.dirty_editor
            .store(self.has_unsaved_note(), Ordering::Release);
    }

    fn collect_recovery_notice(&mut self) {
        if let Some(notice) = self
            .editor
            .as_mut()
            .and_then(|note| note.recovery_notice.take())
        {
            self.recovery_notice = Some(notice);
        }
    }

    fn tick_extra_search(&mut self) {
        let config = self.config.clone();
        self.extra.tick(|| {
            let cfg = config.lock().unwrap();
            QmdSettings {
                qmd: cfg.qmd_path.clone(),
                limit: cfg.search_limit,
                collection: cfg.qmd_collection.clone(),
            }
        });
    }
}

impl NoteSyncApp {
    /// A resizable sidebar and a full-height document pane share the system window.
    fn show_panels(&mut self, ctx: &egui::Context, line: &crate::status::StatusLine) {
        let colors = theme::palette(ctx.style().visuals.dark_mode);
        egui::SidePanel::left("notes")
            .resizable(true)
            .default_width(272.0)
            // Reserve room for the document; its controls wrap independently of the title.
            .width_range(220.0..=(ctx.screen_rect().width() - 360.0).clamp(220.0, 480.0))
            .show_separator_line(true)
            .frame(
                egui::Frame::new()
                    .fill(colors.background)
                    .inner_margin(SIDEBAR_MARGIN),
            )
            .show(ctx, |ui| self.show_sidebar(ui, line));
        let doc_margin = egui::Margin {
            left: 24,
            right: 24,
            top: 18,
            bottom: 16,
        };
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(colors.surface)
                    .inner_margin(doc_margin),
            )
            .show(ctx, |ui| self.show_editor(ui));
    }

    fn show_standalone_bar(&mut self, ctx: &egui::Context, line: &crate::status::StatusLine) {
        let colors = theme::palette(ctx.style().visuals.dark_mode);
        let bar_margin = egui::Margin {
            left: 14,
            right: 14,
            top: 6,
            bottom: 6,
        };
        egui::TopBottomPanel::top("note-sync-tabs")
            .frame(
                egui::Frame::new()
                    .fill(colors.background)
                    .inner_margin(bar_margin),
            )
            .show_separator_line(true)
            .show(ctx, |ui| {
                ui.horizontal_wrapped(|ui| {
                    if let Some(next) = crate::tab_bar::show(ui, self.tab) {
                        self.request_tab(next);
                    }
                    if self.tab == Tab::Notes && line.tone == crate::status::Tone::Problem {
                        crate::controls::status_pill(ui, &line.text, colors.error);
                    }
                });
            });
    }

    pub(super) fn show_workspace(&mut self, ctx: &egui::Context, show_own_bar: bool) {
        self.handle_shortcuts(ctx);
        self.refresh_editor();
        self.poll_library();
        self.tick_extra_search();
        self.ai.poll();

        let colors = theme::palette(ctx.style().visuals.dark_mode);
        let line = self.status_line();
        let needs_editor = self.has_unsaved_note();
        let has_folders = !self.folders().is_empty();
        if show_own_bar {
            self.show_standalone_bar(ctx, &line);
        }
        if self.tab == Tab::Backup {
            let margin = egui::Margin {
                left: 20,
                right: 20,
                top: 14,
                bottom: 14,
            };
            egui::CentralPanel::default()
                .frame(
                    egui::Frame::new()
                        .fill(colors.background)
                        .inner_margin(margin),
                )
                .show(ctx, |ui| self.show_backup_workspace(ui, &line));
        } else if !has_folders && !needs_editor {
            egui::CentralPanel::default()
                .frame(egui::Frame::new().fill(colors.background))
                .show(ctx, |ui| self.show_welcome(ui));
        } else {
            self.show_panels(ctx, &line);
        }
        if let Some(target) = self.requested_tab.take() {
            self.switch_tab(target);
            ctx.request_repaint();
        }
        self.show_unsaved_dialog(ctx);
        if self.pending.is_none() {
            self.show_document_dialog(ctx);
            self.show_folder_plan(ctx);
            self.show_review(ctx);
            self.show_enable(ctx);
            self.show_recovery(ctx);
            self.show_tasks(ctx);
            self.show_commands(ctx);
        }
        self.autosave();
        self.scheduler.dirty_path(
            self.editor
                .as_ref()
                .filter(|_| self.has_unsaved_note())
                .map(|e| e.path.clone()),
        );
        self.dirty_editor
            .store(self.has_unsaved_note(), Ordering::Release);

        let waiting = self.scan.is_some()
            || self.folder_plan.is_some()
            || self.extra.is_busy()
            || self.scheduler.is_running()
            || self.scheduler.is_pushing()
            || self.ai.is_busy()
            || self
                .editor
                .as_ref()
                .is_some_and(|e| e.is_dirty() && !e.has_conflict);
        let next = if waiting { 200 } else { 1000 };
        ctx.request_repaint_after(Duration::from_millis(next));
    }
}

impl eframe::App for NoteSyncApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.hotkey(ctx);
        if let Some(menus) = &mut self.menus {
            menus
                .backup_status
                .refresh(self.scheduler.last_report().as_ref());
        }
        self.guard_close(ctx);
        self.show_workspace(ctx, true);
    }

    /// Last chance for Dock "Quit" and logout, which skip the close request.
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        if let Some(editor) = self.editor.as_mut() {
            editor.save_if_dirty();
        }
        self.scheduler.shutdown();
    }
}

/// Searching always shows matches, even inside folders the user closed.
fn is_folder_open(expanded: &HashSet<PathBuf>, folder: &Path, is_searching: bool) -> bool {
    is_searching || expanded.contains(folder)
}

fn show_welcome_heading(ui: &mut egui::Ui) {
    let colors = theme::of(ui);
    ui.horizontal(|ui| {
        let (icon_rect, _) = ui.allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::hover());
        let stroke = egui::Stroke::new(1.5_f32, colors.accent_text);
        ui.painter()
            .rect_stroke(icon_rect.shrink(1.5), 3.0, stroke, egui::StrokeKind::Inside);
        let left = icon_rect.left() + 5.0;
        let right = icon_rect.right() - 5.0;
        for offset in [-2.5_f32, 1.5] {
            let line_y = icon_rect.center().y + offset;
            ui.painter().line_segment(
                [egui::pos2(left, line_y), egui::pos2(right, line_y)],
                stroke,
            );
        }
        ui.heading("加入筆記資料夾");
    });
}

fn show_empty_note_sheet(ui: &mut egui::Ui) {
    let colors = theme::of(ui);
    let top_space = ((ui.available_height() - 180.0) * 0.38).clamp(24.0, 180.0);
    ui.vertical_centered(|ui| {
        ui.add_space(top_space);
        let (sheet, _) = ui.allocate_exact_size(egui::vec2(36.0, 44.0), egui::Sense::hover());
        let stroke = egui::Stroke::new(1.5_f32, colors.separator);
        ui.painter().rect_filled(sheet, 5.0, colors.subtle);
        ui.painter()
            .rect_stroke(sheet, 5.0, stroke, egui::StrokeKind::Inside);
        for (line_idx, width_ratio) in [(0, 0.55_f32), (1, 0.45), (2, 0.35)] {
            let line_y = sheet.top() + 13.0 + (line_idx as f32) * 8.0;
            let left = sheet.left() + 8.0;
            let right = left + sheet.width() * width_ratio;
            ui.painter().line_segment(
                [egui::pos2(left, line_y), egui::pos2(right, line_y)],
                egui::Stroke::new(1.5_f32, colors.secondary.gamma_multiply(0.55)),
            );
        }
        ui.add_space(12.0);
        ui.heading("選擇一則筆記");
        ui.add_space(4.0);
        widgets::secondary_label(ui, "從左側列表選取，或按 ⌘F 搜尋。");
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closed_folders_open_while_searching() {
        let notes = PathBuf::from("/n");
        let expanded: HashSet<PathBuf> = [notes.clone()].into();
        assert!(is_folder_open(&expanded, &notes, false));
        assert!(!is_folder_open(&HashSet::new(), &notes, false));
        assert!(is_folder_open(&HashSet::new(), &notes, true));
    }
}

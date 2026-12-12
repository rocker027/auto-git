use super::*;
#[cfg(target_os = "macos")]
use global_hotkey::{
    hotkey::{Code, HotKey, Modifiers},
    GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState,
};

#[derive(Default)]
pub(super) struct Commands {
    open: bool,
    query: String,
    focus: bool,
    selected: usize,
    pub settings: Option<&'static str>,
    pub quick: bool,
    pub quick_text: String,
    #[cfg(target_os = "macos")]
    registered: Option<Result<(GlobalHotKeyManager, HotKey), String>>,
}
#[cfg(target_os = "macos")]
impl Drop for Commands {
    fn drop(&mut self) {
        if let Some(Ok((manager, key))) = self.registered.take() {
            let _ = manager.unregister(key);
        }
    }
}
#[derive(Clone)]
enum Action {
    New,
    Quick,
    Notes,
    Backup,
    Recover,
    Tasks,
    Settings(&'static str),
    File(PathBuf),
    Search(String),
}
impl NoteSyncApp {
    pub(crate) fn open_palette(&mut self) {
        self.commands.open = true;
        self.commands.query.clear();
        self.commands.focus = true;
        self.commands.selected = 0;
    }
    pub(crate) fn settings_request(&mut self) -> Option<&'static str> {
        self.commands.settings.take()
    }
    pub(crate) fn hotkey(&mut self, ctx: &egui::Context) -> bool {
        #[cfg(target_os = "macos")]
        if self.scheduler.uses_profile() && !cfg!(test) {
            static PRESSED: AtomicBool = AtomicBool::new(false);
            self.commands.registered.get_or_insert_with(|| {
                let manager = GlobalHotKeyManager::new().map_err(|e| e.to_string())?;
                let key = HotKey::new(Some(Modifiers::SUPER | Modifiers::SHIFT), Code::KeyN);
                manager.register(key).map_err(|e| e.to_string())?;
                let ctx = ctx.clone();
                GlobalHotKeyEvent::set_event_handler(Some(move |e: GlobalHotKeyEvent| {
                    if e.id == key.id() && e.state == HotKeyState::Pressed {
                        PRESSED.store(true, Ordering::Release);
                        window_life::show_app(&ctx);
                        ctx.request_repaint();
                    }
                }));
                Ok((manager, key))
            });
            if PRESSED.swap(false, Ordering::AcqRel) {
                self.commands.quick = true;
            }
        }
        self.commands.quick
    }
    fn quick_note(&mut self) {
        self.request_tab(Tab::Notes);
        self.begin_quick_note();
    }
    pub(super) fn modal_active(&self) -> bool {
        self.document.modal_open()
            || self.folder_plan.is_some()
            || self.pending.is_some()
            || self.ai.consent.is_some()
            || self.board.is_some()
            || self.push_review.is_some()
            || self.push_enable.is_some()
            || self.recovery.is_some()
    }
    pub(super) fn command_keys(&mut self, ctx: &egui::Context) -> bool {
        if self.modal_active() {
            return true;
        }
        if self.editor.as_ref().is_some_and(|e| e.is_composing) {
            return false;
        }
        if std::mem::take(&mut self.commands.quick) {
            self.commands.open = false;
            self.quick_note();
            return true;
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::K)) {
            self.open_palette()
        }
        if self.commands.open {
            return true;
        }
        if ctx.input_mut(|i| {
            i.consume_key(
                egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
                egui::Key::N,
            )
        }) {
            self.quick_note();
            return true;
        }
        if self.tab == Tab::Notes {
            for (key, delta) in [(egui::Key::OpenBracket, -1), (egui::Key::CloseBracket, 1)] {
                if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, key)) {
                    self.travel(delta);
                }
            }
        }
        false
    }
    pub(super) fn show_commands(&mut self, ctx: &egui::Context) {
        if !self.commands.open || self.modal_active() {
            return;
        }
        let mut chosen = None;
        let state = &mut self.commands;
        let modal = egui::Modal::new(Id::new("command-search")).show(ctx, |ui| {
            ui.set_width((ctx.screen_rect().width() - 72.).clamp(200., 580.));
            ui.heading("快速指令");
            let input = ui.add(
                egui::TextEdit::singleline(&mut state.query)
                    .return_key(None)
                    .desired_width(f32::INFINITY)
                    .hint_text("搜尋指令、任務或筆記"),
            );
            if std::mem::take(&mut state.focus) {
                input.request_focus();
            }
            if input.changed() {
                state.selected = 0;
            }
            let q = state.query.trim().to_lowercase();
            let mut results = vec![
                ("新增筆記　⌘N".into(), Action::New),
                ("快速記錄　⇧⌘N".into(), Action::Quick),
                ("任務工作台與週報".into(), Action::Tasks),
                ("時間軸與復原".into(), Action::Recover),
                ("筆記　⌘1".into(), Action::Notes),
                ("備份與推送　⌘2".into(), Action::Backup),
            ];
            if self.menus.is_none() {
                for (label, page) in [
                    ("Harness 設定與健康檢查", "overview"),
                    ("指令與技能", "editor"),
                    ("發布變更與比較", "publish"),
                    ("版本管理與清理", "versions"),
                ] {
                    results.push((label.to_owned(), Action::Settings(page)));
                }
            }
            results.extend(
                self.config
                    .lock()
                    .unwrap()
                    .saved_searches
                    .iter()
                    .map(|s| (format!("搜尋 · {s}"), Action::Search(s.clone()))),
            );
            results.retain(|(name, _)| name.to_lowercase().contains(&q));
            results.extend(
                self.task_index
                    .iter()
                    .filter(|task| task.matches(&q))
                    .filter_map(|task| {
                        let path = task.next()?.clone();
                        Some((format!("接續 · {}", task.summary()), Action::File(path)))
                    })
                    .take(12),
            );
            results.extend(
                self.library
                    .iter()
                    .flat_map(|g| &g.notes)
                    .filter_map(|n| {
                        let label = format!("{}　{}", n.title, n.folder_label);
                        label
                            .to_lowercase()
                            .contains(&q)
                            .then(|| (label, Action::File(n.path.clone())))
                    })
                    .take(40),
            );
            let enter = ctx.input_mut(|i| {
                if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown) {
                    state.selected += 1
                }
                if i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp) {
                    state.selected = state.selected.saturating_sub(1)
                }
                i.key_pressed(egui::Key::Enter)
                    && !i.events.iter().any(|e| matches!(e, egui::Event::Ime(_)))
            });
            state.selected = state.selected.min(results.len().saturating_sub(1));
            egui::ScrollArea::vertical()
                .max_height(ctx.screen_rect().height() * 0.48)
                .show(ui, |ui| {
                    if results.is_empty() {
                        ui.label("找不到符合項目");
                    }
                    for (i, (label, action)) in results.into_iter().enumerate() {
                        let row = ui.selectable_label(i == state.selected, label);
                        if i == state.selected
                            && ctx.input(|i| {
                                i.key_pressed(egui::Key::ArrowDown)
                                    || i.key_pressed(egui::Key::ArrowUp)
                            })
                        {
                            row.scroll_to_me(None);
                        }
                        if row.clicked() || (enter && i == state.selected) {
                            chosen = Some(action)
                        }
                    }
                });
            #[cfg(target_os = "macos")]
            if let Some(Err(e)) = &state.registered {
                ui.label(format!("無法註冊全域 ⇧⌘N，仍可在視窗內速記。{e}"));
            }
        });
        if modal.should_close() || chosen.is_some() {
            state.open = false
        }
        match chosen {
            Some(Action::New) => {
                self.request_tab(Tab::Notes);
                self.begin_new_note();
            }
            Some(Action::Quick) => self.quick_note(),
            Some(Action::Tasks) => {
                self.request_tab(Tab::Notes);
                self.open_tasks();
            }
            Some(Action::Recover) => {
                if let Some(p) = self.folders().first() {
                    self.open_recovery(p.clone(), false)
                } else {
                    self.folder_error = "請先加入資料夾。".into()
                }
            }
            Some(Action::Notes) => self.request_tab(Tab::Notes),
            Some(Action::Backup) => self.request_tab(Tab::Backup),
            Some(Action::Settings(page)) => self.commands.settings = Some(page),
            Some(Action::File(path)) => {
                self.request_tab(Tab::Notes);
                if self.folders().iter().any(|root| path.starts_with(root))
                    && crate::safe_files::regular(&path).is_ok()
                {
                    self.request_open(path);
                } else {
                    self.open_error = "文件已移動或不在監看範圍。".into();
                }
            }
            Some(Action::Search(text)) => {
                self.request_tab(Tab::Notes);
                self.query = text;
            }
            None => (),
        }
    }
}

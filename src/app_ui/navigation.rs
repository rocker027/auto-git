//! Tab identity is the absolute path. History moves only after a successful open.
use super::*;
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct Navigation {
    tabs: Vec<PathBuf>,
    visits: Vec<PathBuf>,
    index: usize,
    target: Option<usize>,
    modes: HashMap<PathBuf, ViewMode>,
}
impl Navigation {
    pub fn opened(&mut self, path: &Path, previous: Option<(&Path, ViewMode)>) {
        if let Some((old, mode)) = previous {
            self.modes.insert(old.to_owned(), mode);
        }
        if !self.tabs.iter().any(|p| p == path) {
            self.tabs.push(path.to_owned())
        }
        if let Some(i) = self
            .target
            .take()
            .filter(|&i| self.visits.get(i).is_some_and(|p| p == path))
        {
            self.index = i;
            return;
        }
        self.visits.truncate(self.index + 1);
        if self.visits.last().is_none_or(|p| p != path) {
            self.visits.push(path.to_owned());
        }
        if self.visits.len() > 200 {
            self.visits.remove(0);
        }
        self.index = self.visits.len() - 1;
    }
    pub fn cancel(&mut self) {
        self.target = None;
    }
}

fn headings(text: &str) -> Vec<(usize, String)> {
    let mut offset = 0;
    let mut fence = None;
    let mut rows = vec![];
    for line in text.split_inclusive('\n') {
        let trimmed = line.trim_start();
        if let Some(marker) = ["\x60\x60\x60", "~~~"]
            .into_iter()
            .find(|s| trimmed.starts_with(s))
        {
            if fence.is_none() {
                fence = Some(marker)
            } else if fence == Some(marker) {
                fence = None
            }
        } else if fence.is_none() {
            let label = trimmed.trim_start_matches('#');
            let level = trimmed.len() - label.len();
            if (1..=6).contains(&level)
                && label.starts_with(char::is_whitespace)
                && !label.trim().is_empty()
            {
                rows.push((
                    offset,
                    format!("{}{}", "  ".repeat(level - 1), label.trim()),
                ));
            }
        }
        offset += line.chars().count();
    }
    rows
}
fn wiki(text: &str) -> impl Iterator<Item = &str> {
    text.split("[[").skip(1).filter_map(|s| {
        let key = s.split_once("]]")?.0.split(['|', '#']).next()?.trim();
        (!key.is_empty()
            && !key.contains(['\n', '\r', ':', '\\'])
            && !key.starts_with('/')
            && key.split('/').all(|c| !matches!(c, "" | "." | "..")))
        .then_some(key)
    })
}
fn references(path: &Path, key: &str) -> bool {
    path.ends_with(key) || path.with_extension("").ends_with(key)
}

impl NoteSyncApp {
    pub(super) fn travel(&mut self, delta: isize) {
        let Some(i) = self.navigation.index.checked_add_signed(delta) else {
            return;
        };
        let Some(path) = self.navigation.visits.get(i).cloned() else {
            return;
        };
        if self.editor.as_ref().is_some_and(|e| e.is_composing) {
            return;
        }
        self.navigation.target = Some(i);
        self.open_tab(path);
    }
    fn open_tab(&mut self, path: PathBuf) {
        let mode = self
            .navigation
            .modes
            .get(&path)
            .copied()
            .unwrap_or(ViewMode::Preview);
        self.request_open_in_mode(path, mode);
    }
    fn close_tab(&mut self, path: &Path) {
        if self.editor.as_ref().is_some_and(|e| e.path == path) {
            if !self.leave_embedded() {
                return;
            }
            let next = self
                .navigation
                .tabs
                .iter()
                .rev()
                .find(|p| *p != path)
                .cloned();
            if let Some(other) = next {
                self.open_tab(other);
                if self.editor.as_ref().is_some_and(|e| e.path == path) {
                    return;
                }
            } else {
                self.editor = None;
                self.document.reset_note();
                self.history.forget();
            }
        }
        self.navigation.tabs.retain(|p| p != path);
        self.navigation.modes.remove(path);
    }
    pub(super) fn navigation_strip(&mut self, ui: &mut egui::Ui) {
        if self.navigation.tabs.len() > 1 {
            let mut open = None;
            let mut close = None;
            egui::ScrollArea::horizontal()
                .id_salt("open-docs")
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        for path in &self.navigation.tabs {
                            let selected = self.editor.as_ref().is_some_and(|e| e.path == *path);
                            ui.push_id(path, |ui| {
                                if ui
                                    .selectable_label(selected, notes::note_title(path))
                                    .on_hover_text(path.display().to_string())
                                    .clicked()
                                {
                                    open = Some(path.clone());
                                }
                                if ui.small_button("×").on_hover_text("關閉這個分頁").clicked()
                                {
                                    close = Some(path.clone());
                                }
                            });
                        }
                    });
                });
            if let Some(p) = open {
                self.open_tab(p)
            }
            if let Some(p) = close {
                self.close_tab(&p)
            }
        }
    }
    pub(super) fn document_menu(&mut self, ui: &mut egui::Ui) {
        let Some(editor) = self.editor.as_ref() else {
            return;
        };
        let mut target = None;
        let mut heading = None;
        ui.menu_button("大綱與連結", |ui| {
            ui.set_max_width(370.);
            egui::ScrollArea::vertical()
                .max_height(350.)
                .show(ui, |ui| {
                    ui.strong("大綱");
                    let rows = headings(&editor.text);
                    if rows.is_empty() {
                        ui.small("目前沒有標題");
                    }
                    for (offset, title) in rows {
                        if ui.button(title).clicked() {
                            heading = Some(offset);
                            ui.close_menu();
                        }
                    }
                    ui.separator();
                    ui.strong("連結與反向連結");
                    let links: HashSet<_> = wiki(&editor.text).collect();
                    let mut found = false;
                    for note in self
                        .library
                        .iter()
                        .flat_map(|g| &g.notes)
                        .filter(|n| n.path != editor.path)
                    {
                        let out = links.iter().any(|key| references(&note.path, key));
                        let incoming = wiki(&note.body).any(|key| references(&editor.path, key));
                        if out || incoming {
                            found = true;
                            let label = if out && incoming {
                                "雙向"
                            } else if out {
                                "連出"
                            } else {
                                "引用我"
                            };
                            if ui
                                .button(format!("{label} · {} / {}", note.folder_label, note.title))
                                .on_hover_text(note.path.display().to_string())
                                .clicked()
                            {
                                target = Some(note.path.clone());
                                ui.close_menu();
                            }
                        }
                    }
                    if !found {
                        ui.small("使用 [[筆記名稱]] 或 [[資料夾/筆記|別名]] 建立連結。");
                    }
                });
        });
        if let Some(at) = heading {
            let id = Id::new(("note-editor", &editor.path));
            crate::editor_view::jump_to(ui.ctx(), id, at);
            self.mode = ViewMode::Edit;
        }
        if let Some(path) = target {
            if crate::safe_files::regular(&path).is_ok() {
                self.request_open(path);
            }
        }
    }
    pub(super) fn nav_buttons(&mut self, ui: &mut egui::Ui) {
        if ui
            .add_enabled(self.navigation.index > 0, egui::Button::new("←"))
            .on_hover_text("返回 ⌘[")
            .clicked()
        {
            self.travel(-1)
        }
        if ui
            .add_enabled(
                self.navigation.index + 1 < self.navigation.visits.len(),
                egui::Button::new("→"),
            )
            .on_hover_text("前進 ⌘]")
            .clicked()
        {
            self.travel(1)
        }
        if ui.button("指令 ⌘K").clicked() {
            self.open_palette();
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn workbench_outline_wiki_and_history() {
        let s = "# 開頭\n~~~\n# code\n~~~\n## 結尾";
        let h = headings(s);
        assert_eq!(h.len(), 2);
        assert_eq!(s.chars().nth(h[1].0), Some('#'));
        assert_eq!(
            wiki("[[A]] [[b/筆記|標題]] [[../a]] [[/etc/passwd]]").collect::<Vec<_>>(),
            ["A", "b/筆記"]
        );
        let mut nav = Navigation::default();
        for path in ["a", "b", "c"] {
            nav.opened(Path::new(path), None);
        }
        nav.target = Some(1);
        nav.opened(Path::new("b"), None);
        assert_eq!(nav.index, 1);
        assert_eq!(nav.tabs.len(), 3);
        nav.opened(Path::new("d"), None);
        assert_eq!(nav.visits, ["a", "b", "d"].map(PathBuf::from));
    }
}

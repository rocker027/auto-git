//! Dedicated notes sidebar: search box, single-row backup status shortcut, and folder lists.

use super::{is_folder_open, NoteSyncApp, SEARCH_ID};
use crate::controls;
use crate::labels::{folder_label, hit_rows};
use crate::notes::{self, FolderNotes};
use crate::qmd_ops::SearchHit;
use crate::status::{self, BackupState, StatusLine, Tone};
use crate::tab_bar::Tab;
use crate::theme::{self, CONTROL_RADIUS};
use crate::widgets;
use eframe::egui::{self, Id, Margin, RichText};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

const CAPTION_ROW_HEIGHT: f32 = 26.0;
/// The left padding holds the magnifier.
const SEARCH_MARGIN: Margin = Margin {
    left: 28,
    right: 8,
    top: 4,
    bottom: 4,
};

#[derive(Default)]
pub(super) struct SearchCache {
    recent: Vec<notes::Note>,
    warnings: usize,
    details: String,
    query: Option<String>,
    matches: HashMap<PathBuf, Vec<usize>>,
}

impl SearchCache {
    pub(super) fn clear(&mut self) {
        *self = Self::default();
    }

    fn refresh(&mut self, query: &str, library: &[FolderNotes]) {
        if self.query.is_none() {
            self.recent = notes::recent_notes(library).into_iter().cloned().collect();
            let warnings = library.iter().flat_map(|g| &g.notes).filter_map(|note| {
                note.index_warning
                    .as_ref()
                    .map(|reason| (&note.path, reason))
            });
            self.warnings = warnings.clone().count();
            self.details = warnings
                .take(10)
                .map(|(path, reason)| format!("{}：{reason}", path.display()))
                .collect::<Vec<_>>()
                .join("\n");
        }
        if self.query.as_deref() == Some(query) {
            return;
        }
        let words = notes::search_words(query);
        self.matches = library
            .iter()
            .map(|group| {
                (
                    group.folder.clone(),
                    group
                        .notes
                        .iter()
                        .enumerate()
                        .filter_map(|(index, note)| notes::matches(note, &words).then_some(index))
                        .collect(),
                )
            })
            .collect();
        self.query = Some(query.to_owned());
    }
}

/// What the note list is narrowed to this frame.
struct ListFilter {
    folders: Vec<PathBuf>,
    words: Vec<String>,
    is_searching: bool,
}

/// What the user did in the note list this frame; applied after the list is drawn.
#[derive(Default)]
struct ListActions {
    chosen: Option<PathBuf>,
    removed: Option<PathBuf>,
    toggled: Option<PathBuf>,
    add_folder: bool,
    shown: usize,
}

impl NoteSyncApp {
    pub(super) fn show_sidebar(&mut self, ui: &mut egui::Ui, line: &StatusLine) {
        if ui.button("＋ 新增筆記").clicked() {
            self.begin_new_note();
        }
        self.show_search_field(ui);
        ui.add_space(4.0);
        egui::ScrollArea::vertical()
            .id_salt("notes-list")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 3.0;
                if show_status_link(ui, line) {
                    self.request_tab(Tab::Backup);
                }
                if line.tone == Tone::Problem {
                    self.show_ai_shortcut(ui);
                }
                self.show_folder_error(ui);
                ui.add_space(2.0);
                self.show_note_list(ui);
            });
    }

    pub(super) fn status_line(&self) -> StatusLine {
        if let Some(reason) = self.scheduler.backup_blocker() {
            return StatusLine {
                tone: Tone::Problem,
                text: reason,
                detail: None,
            };
        }
        let folders = self.folders();
        let report = self
            .scheduler
            .last_report()
            .filter(|report| report.folders.iter().map(|(p, _)| p).eq(folders.iter()));
        let state = BackupState {
            report: report.as_ref(),
            is_running: self.scheduler.is_running(),
            is_pushing: self.scheduler.is_pushing(),
            is_paused: self.scheduler.is_paused(),
            editor_dirty: self.editor_dirty(),
            last_saved_at: self.last_saved_at,
        };
        status::backup_status(&state, SystemTime::now())
    }

    pub(super) fn show_folder_error(&self, ui: &mut egui::Ui) {
        if !self.folder_error.is_empty() {
            ui.colored_label(ui.visuals().error_fg_color, &self.folder_error);
        }
    }

    fn show_search_field(&mut self, ui: &mut egui::Ui) {
        let response =
            show_search_box(ui, &mut self.query).on_hover_text("搜尋檔名、資料夾或內容 · ⌘F");
        let was_focused = response.has_focus() || response.lost_focus();
        if was_focused && ui.input(|input| input.key_pressed(egui::Key::Escape)) {
            self.query.clear();
        }
        self.extra.set_query(&self.query);
    }

    fn show_note_list(&mut self, ui: &mut egui::Ui) {
        let query = self.query.trim().to_string();
        let filter = ListFilter {
            folders: self.folders(),
            words: notes::search_words(&query),
            is_searching: !query.is_empty(),
        };
        self.search_cache.refresh(&query, &self.library);
        let mut actions = ListActions::default();
        if !filter.is_searching {
            let pins = self.config.lock().unwrap().pinned.clone();
            if !pins.is_empty() {
                section_label(ui, "釘選");
                for path in pins {
                    if self.note_row(ui, &path, &notes::note_title(&path), "釘選筆記", None) {
                        actions.chosen = Some(path);
                    }
                }
            }
            self.show_recent(ui, &mut actions);
        }
        for group in &self.library {
            self.show_folder(ui, group, &filter, &mut actions);
        }
        actions.shown += self.show_extra_hits(ui, &mut actions.chosen);
        self.show_list_footer(ui, &filter, &mut actions);
        if self.scan.is_some() {
            ui.label("正在更新內容索引…");
        }
        let warnings = self.search_cache.warnings;
        if warnings > 0 {
            let details = &self.search_cache.details;
            ui.label(RichText::new(format!("{warnings} 則筆記的內容索引不完整")).small())
                .on_hover_text(format!("單檔預設索引前 256 KiB，擴大搜尋最多 16 MiB。每輪總讀取上限 128 MiB。無法讀取的檔案只搜尋檔名。\n{details}"));
            if !self.full_index && ui.button("搜尋完整內容（最多 16 MiB／檔）").clicked()
            {
                self.full_index = true;
                self.rescan();
            }
        }
        if self
            .library
            .iter()
            .any(|g| g.notes.len() >= notes::MAX_NOTES_PER_FOLDER)
        {
            ui.label("每個資料夾最多列出 5,000 則，結果可能不完整。");
        }
        self.apply_list_actions(actions);
    }

    fn show_recent(&mut self, ui: &mut egui::Ui, actions: &mut ListActions) {
        let mut is_open = self.recent_open;
        let chosen = widgets::recent_rows(
            ui,
            self.search_cache.recent.iter(),
            &mut is_open,
            |ui, note| {
                self.note_row(
                    ui,
                    &note.path,
                    &note.title,
                    &note.folder_label,
                    note.updated_at(),
                )
            },
        );
        if chosen.is_some() {
            actions.chosen = chosen;
        }
        self.recent_open = is_open;
    }

    fn show_folder(
        &self,
        ui: &mut egui::Ui,
        group: &FolderNotes,
        filter: &ListFilter,
        actions: &mut ListActions,
    ) {
        let matching = self
            .search_cache
            .matches
            .get(&group.folder)
            .map_or(&[][..], Vec::as_slice);
        if filter.is_searching && matching.is_empty() {
            return;
        }
        actions.shown += matching.len();
        let is_open = is_folder_open(&self.expanded, &group.folder, filter.is_searching);
        ui.add_space(4.0);
        ui.separator();
        show_folder_header(ui, group, filter, is_open, actions);
        if is_open {
            let row_height = widgets::note_row_height(ui);
            let height = matching.len() as f32 * (row_height + ui.spacing().item_spacing.y);
            let start_y = ui.cursor().min.y;
            let clip = ui.clip_rect();
            let stride = row_height + ui.spacing().item_spacing.y;
            let range = visible_note_range(matching.len(), start_y, clip, stride);
            let first = range.start;
            let last = range.end;
            ui.add_space(first as f32 * stride);
            for &index in &matching[first..last] {
                let note = &group.notes[index];
                let meta = if filter.is_searching {
                    notes::snippet(note, &filter.words)
                } else {
                    note.folder_label.clone()
                };
                if self.note_row(ui, &note.path, &note.title, &meta, note.modified) {
                    actions.chosen = Some(note.path.clone());
                }
            }
            let consumed = ui.cursor().min.y - start_y;
            if height > consumed {
                ui.add_space(height - consumed);
            }
        }
    }

    /// Returns true when clicked.
    fn note_row(
        &self,
        ui: &mut egui::Ui,
        path: &Path,
        title: &str,
        folder: &str,
        modified: Option<SystemTime>,
    ) -> bool {
        let open = self.editor.as_ref().filter(|e| e.path == path);
        let title = match open {
            Some(editor) if editor.is_dirty() => format!("● {title}"),
            _ => title.to_string(),
        };
        let age = modified
            .and_then(|at| SystemTime::now().duration_since(at).ok())
            .map(status::time_ago);
        let meta = age.map_or_else(|| folder.to_owned(), |age| format!("{folder} · {age}"));
        let row = widgets::note_row_highlighted(
            ui,
            &title,
            &meta,
            open.is_some(),
            &notes::search_words(&self.query),
        );
        widgets::note_context_menu(&row, path);
        row.on_hover_text(path.display().to_string()).clicked()
    }

    fn show_extra_hits(&self, ui: &mut egui::Ui, chosen: &mut Option<PathBuf>) -> usize {
        let results = self.extra.hits();
        if results.is_empty() {
            return 0;
        }
        let mut outside: HashSet<_> = results.iter().map(|hit| &hit.file).collect();
        for note in self.library.iter().flat_map(|folder| &folder.notes) {
            outside.remove(&note.path);
        }
        let hits: Vec<&SearchHit> = results
            .iter()
            .filter(|hit| outside.contains(&hit.file))
            .collect();
        if hits.is_empty() {
            return 0;
        }
        ui.add_space(4.0);
        ui.separator();
        section_label(ui, "其他地方");
        for (hit, (heading, folder)) in hits.iter().zip(hit_rows(&hits)) {
            if self.note_row(ui, &hit.file, &heading, &folder, None) {
                *chosen = Some(hit.file.clone());
            }
        }
        hits.len()
    }

    fn show_list_footer(&self, ui: &mut egui::Ui, filter: &ListFilter, actions: &mut ListActions) {
        if filter.is_searching && actions.shown == 0 && !self.extra.is_busy() && self.scan.is_none()
        {
            ui.add_space(20.0);
            ui.vertical_centered(|ui| {
                ui.label(
                    RichText::new("目前索引中沒有符合的筆記").color(widgets::secondary_color(ui)),
                )
            });
        }
        if let Some(failure) = &self.extra.failure {
            ui.label(RichText::new("其他地方的搜尋失敗").color(widgets::secondary_color(ui)))
                .on_hover_text(failure);
        }
        if !filter.is_searching {
            ui.add_space(4.0);
            actions.add_folder =
                widgets::add_ghost_button(ui, "＋ 加入資料夾", theme::of(ui).accent_text).clicked();
        }
    }

    fn apply_list_actions(&mut self, actions: ListActions) {
        if let Some(folder) = actions.toggled {
            if !self.expanded.remove(&folder) {
                self.expanded.insert(folder);
            }
        }
        if let Some(path) = actions.chosen {
            self.request_open(path);
        }
        if let Some(folder) = actions.removed {
            self.remove_folder(&folder);
        }
        if actions.add_folder {
            self.pick_and_add_folder();
        }
    }
}

fn visible_note_range(
    total: usize,
    top: f32,
    clip: egui::Rect,
    stride: f32,
) -> std::ops::Range<usize> {
    let first = (((clip.top() - top) / stride).floor().max(0.0) as usize).min(total);
    let last = ((((clip.bottom() - top) / stride).ceil().max(0.0) as usize).saturating_add(1))
        .min(total)
        .max(first);
    first..last
}

/// Folder title with its right-click menu, and a warning when the folder is gone.
fn show_folder_header(
    ui: &mut egui::Ui,
    group: &FolderNotes,
    filter: &ListFilter,
    is_open: bool,
    actions: &mut ListActions,
) {
    let header = widgets::folder_header(ui, &folder_label(&group.folder, &filter.folders), is_open);
    if header.clicked() && !filter.is_searching {
        actions.toggled = Some(group.folder.clone());
    }
    header.context_menu(|ui| {
        theme::compact_menu(ui);
        if ui.button("移除這個資料夾").clicked() {
            actions.removed = Some(group.folder.clone());
            ui.close_menu();
        }
    });
    if !group.scan_errors.is_empty() {
        caption_row(ui, |ui| {
            ui.colored_label(ui.visuals().warn_fg_color, "部分資料夾無法讀取")
                .on_hover_text(group.scan_errors.join("\n"))
        });
    }
    if !group.exists {
        let error = ui.visuals().error_fg_color;
        caption_row(ui, |ui| ui.colored_label(error, "找不到這個資料夾"));
    }
}

/// The search field with its magnifier and focus ring. Returns the field's response.
fn show_search_box(ui: &mut egui::Ui, query: &mut String) -> egui::Response {
    let hint = RichText::new("搜尋筆記").color(widgets::secondary_color(ui));
    let field = egui::TextEdit::singleline(query)
        .id(Id::new(SEARCH_ID))
        .hint_text(hint)
        .margin(SEARCH_MARGIN)
        .min_size(egui::vec2(0.0, theme::TOUCH))
        .vertical_align(egui::Align::Center)
        .desired_width(f32::INFINITY);
    let response = ui.add(field);
    let field_rect = response.rect + SEARCH_MARGIN;
    controls::paint_search_icon(ui, search_icon_center(field_rect));
    if response.has_focus() {
        let ring = egui::Stroke::new(theme::FOCUS_RING, theme::of(ui).accent_text);
        ui.painter()
            .rect_stroke(field_rect, CONTROL_RADIUS, ring, egui::StrokeKind::Inside);
    }
    response
}

/// In the middle of the field's left padding, clear of the text.
fn search_icon_center(field_rect: egui::Rect) -> egui::Pos2 {
    egui::pos2(
        field_rect.left() + f32::from(SEARCH_MARGIN.left) / 2.0,
        field_rect.center().y,
    )
}

/// The backup state in one row; a click opens the backup destination.
fn show_status_link(ui: &mut egui::Ui, line: &StatusLine) -> bool {
    let hint = line.detail.as_deref().unwrap_or("查看備份");
    let row = if line.tone == Tone::Problem {
        controls::problem_banner(ui, &line.text)
    } else {
        controls::link_row(ui, &line.text, widgets::secondary_color(ui))
    };
    row.on_hover_text(hint).clicked()
}

/// Heading for search results outside the watched folders.
pub(super) fn section_label(ui: &mut egui::Ui, text: &str) {
    let color = widgets::secondary_color(ui);
    caption_row(ui, |ui| ui.label(RichText::new(text).small().color(color)));
}

/// A text-only caption aligned with the list.
fn caption_row(ui: &mut egui::Ui, add_text: impl FnOnce(&mut egui::Ui) -> egui::Response) {
    let size = egui::vec2(ui.available_width(), CAPTION_ROW_HEIGHT);
    ui.allocate_ui_with_layout(
        size,
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.add_space(10.0);
            add_text(ui);
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_lists_only_render_the_visible_rows() {
        let clip = egui::Rect::from_min_max(egui::pos2(0.0, 600.0), egui::pos2(196.0, 1020.0));
        assert_eq!(visible_note_range(5000, 0.0, clip, 50.0), 12..22);
        assert_eq!(visible_note_range(3, 0.0, clip, 50.0), 3..3);
        assert_eq!(visible_note_range(5000, 2000.0, clip, 50.0), 0..1);
    }

    #[test]
    fn search_cache_reuses_query_until_the_library_is_invalidated() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("one.md"), "needle").unwrap();
        let roots = [dir.path().to_path_buf()];
        let mut cache = SearchCache::default();
        cache.refresh("needle", &notes::scan(&roots));
        assert_eq!(cache.matches[dir.path()].len(), 1);
        std::fs::write(dir.path().join("one.md"), "gone").unwrap();
        let updated = notes::scan(&roots);
        cache.refresh("needle", &updated);
        assert_eq!(cache.matches[dir.path()].len(), 1);
        cache.clear();
        cache.refresh("needle", &updated);
        assert!(cache.matches[dir.path()].is_empty());
    }

    /// The sidebar's narrowest inner width.
    const NARROW: f32 = 196.0;

    fn status_link_frame(
        ctx: &egui::Context,
        line: &StatusLine,
        events: Vec<egui::Event>,
    ) -> (bool, f32) {
        let mut clicked = false;
        let mut height = 0.0;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(NARROW, 420.0),
            )),
            events,
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default()
                .frame(egui::Frame::new())
                .show(ctx, |ui| {
                    let top = ui.cursor().min.y;
                    clicked = show_status_link(ui, line);
                    height = ui.cursor().min.y - top - ui.spacing().item_spacing.y;
                });
        });
        (clicked, height)
    }

    fn click(pos: egui::Pos2) -> Vec<egui::Event> {
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        vec![egui::Event::PointerMoved(pos), button(true), button(false)]
    }

    #[test]
    fn the_search_icon_sits_in_the_padding_and_never_over_the_text() {
        let ctx = egui::Context::default();
        crate::theme::apply_style(&ctx);
        let mut text_area = egui::Rect::NOTHING;
        let mut panel_left = 0.0;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(NARROW, 420.0),
            )),
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default()
                .frame(egui::Frame::new())
                .show(ctx, |ui| {
                    panel_left = ui.cursor().min.x;
                    text_area = show_search_box(ui, &mut String::new()).rect;
                });
        });
        let field = text_area + SEARCH_MARGIN;
        let icon = search_icon_center(field);
        assert!(
            icon.x + 6.0 < text_area.left(),
            "icon {icon:?} vs text {text_area:?}"
        );
        assert!(icon.x - 6.5 > field.left());
        assert!(
            (field.left() - panel_left).abs() < 0.5,
            "the field starts at the panel edge"
        );
        assert!(field.height() >= theme::TOUCH, "{}", field.height());
    }

    fn line(tone: Tone, text: &str) -> StatusLine {
        StatusLine {
            tone,
            text: text.into(),
            detail: None,
        }
    }

    #[test]
    fn the_status_row_is_touch_sized_and_reports_a_click() {
        let ctx = egui::Context::default();
        let good = line(Tone::Good, "backed up 3 minutes ago");
        let (clicked, height) = status_link_frame(&ctx, &good, vec![]);
        assert!(!clicked);
        assert!(height >= theme::TOUCH, "{height}");
        let (clicked, _) = status_link_frame(&ctx, &good, click(egui::pos2(NARROW / 2.0, 20.0)));
        assert!(clicked);
    }

    #[test]
    fn a_long_problem_wraps_instead_of_being_cut_off_and_still_takes_the_click() {
        let ctx = egui::Context::default();
        let short = line(Tone::Problem, "push refused");
        let long = line(Tone::Problem, &"push was refused by the remote ".repeat(6));
        let (_, short_height) = status_link_frame(&ctx, &short, vec![]);
        let (_, long_height) = status_link_frame(&ctx, &long, vec![]);
        assert!(short_height >= theme::TOUCH, "{short_height}");
        assert!(
            long_height > short_height * 2.0,
            "wrapped onto more lines: {long_height}"
        );
        let (clicked, _) = status_link_frame(&ctx, &long, click(egui::pos2(40.0, 24.0)));
        assert!(clicked);
    }
}

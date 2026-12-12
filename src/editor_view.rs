//! Pieces of the editor panel: editorial header, conflict banner, and centered document sheet.

use crate::editor::OpenNote;
use crate::labels::file_name;
use crate::theme;
use eframe::egui::{self, vec2, Id, RichText, Sense};
use std::path::Path;
use std::time::Instant;

/// Maximum reading and writing column width inside wide windows.
const DOC_MAX_WIDTH: f32 = 700.0;
/// Width at which the title and mode switcher sit comfortably on one row.
const WIDE_HEADER_WIDTH: f32 = 540.0;

/// TextEdit clears its selection when a navigation control takes focus during IME input.
pub(crate) struct ComposingField {
    id: Id,
    state: Option<egui::text_edit::TextEditState>,
    events: Vec<egui::Event>,
}

impl ComposingField {
    pub(crate) fn capture(ctx: &egui::Context, id: Id) -> Self {
        let state = egui::text_edit::TextEditState::load(ctx, id);
        let events = ctx.input(|input| {
            input
                .events
                .iter()
                .filter(|event| matches!(event, egui::Event::Ime(_)))
                .cloned()
                .collect()
        });
        Self { id, state, events }
    }

    pub(crate) fn focused(ctx: &egui::Context) -> Option<Self> {
        let id = ctx.memory(|memory| memory.focused())?;
        let field = Self::capture(ctx, id);
        field.state.is_some().then_some(field)
    }

    pub(crate) fn restore_if_unfocused(
        self,
        ctx: &egui::Context,
        deferred: &mut Vec<egui::Event>,
    ) -> bool {
        if ctx.memory(|memory| memory.has_focus(self.id)) {
            return false;
        }
        if let Some(state) = self.state {
            state.store(ctx, self.id);
        }
        ctx.memory_mut(|memory| memory.request_focus(self.id));
        // TextEdit ignored this frame's events. Replay them once after focus returns.
        *deferred = self.events;
        ctx.request_repaint();
        true
    }
}

pub(crate) fn replay_ime(ctx: &egui::Context, deferred: &mut Vec<egui::Event>) {
    if !deferred.is_empty() {
        ctx.input_mut(|input| {
            input.events.splice(..0, deferred.drain(..));
        });
    }
}

/// What the editor panel shows for the open note.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ViewMode {
    Edit,
    Preview,
    Split,
    /// Backed-up versions, read only.
    History,
}

pub fn show_editor_header(ui: &mut egui::Ui, editor: &OpenNote, mode: &mut ViewMode) {
    theme::centered_column(ui, DOC_MAX_WIDTH, |ui| {
        if ui.available_width() >= WIDE_HEADER_WIDTH {
            show_wide_header(ui, editor, mode);
        } else {
            show_narrow_header(ui, editor, mode);
        }
        if !editor.error.is_empty() {
            ui.colored_label(ui.visuals().error_fg_color, &editor.error);
        }
        ui.add_space(4.0);
        ui.separator();
        ui.add_space(10.0);
    });
}

fn show_wide_header(ui: &mut egui::Ui, editor: &OpenNote, mode: &mut ViewMode) {
    ui.horizontal(|ui| {
        let controls_reserve = 308.0;
        let title_width = (ui.available_width() - controls_reserve).max(120.0);
        ui.allocate_ui_with_layout(
            vec2(title_width, 30.0),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.set_min_width(title_width);
                ui.set_max_width(title_width);
                show_note_title(ui, editor);
            },
        );
        show_mode_switch(ui, mode);
        ui.add_space(6.0);
        show_save_state(ui, editor.is_dirty());
    });
}

fn show_narrow_header(ui: &mut egui::Ui, editor: &OpenNote, mode: &mut ViewMode) {
    show_note_title(ui, editor);
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        show_mode_switch(ui, mode);
        ui.add_space(4.0);
        show_save_state(ui, editor.is_dirty());
    });
}

fn show_note_title(ui: &mut egui::Ui, editor: &OpenNote) {
    let context = RichText::new(note_context_label(&editor.path))
        .size(13.0)
        .color(theme::of(ui).secondary);
    ui.add(egui::Label::new(context).truncate())
        .on_hover_text(editor.path.display().to_string());
}

fn note_context_label(path: &Path) -> String {
    let file = file_name(path);
    match path.parent().and_then(Path::file_name) {
        Some(folder) if !folder.is_empty() => format!("{} / {file}", folder.to_string_lossy()),
        _ => file,
    }
}

fn show_save_state(ui: &mut egui::Ui, is_dirty: bool) {
    let colors = theme::of(ui);
    let dot_color = if is_dirty {
        colors.warning
    } else {
        colors.success
    };
    let label = if is_dirty { "編輯中" } else { "已儲存" };
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 5.0;
        let (dot_rect, _) = ui.allocate_exact_size(vec2(6.0, 6.0), Sense::hover());
        ui.painter()
            .circle_filled(dot_rect.center(), 3.0, dot_color);
        ui.label(RichText::new(label).small().color(colors.secondary));
    });
}

/// 編輯｜預覽｜歷史 switch; ⌘E flips between 編輯 and 預覽.
fn show_mode_switch(ui: &mut egui::Ui, mode: &mut ViewMode) {
    let segments = [
        (ViewMode::Edit, "編輯", "⌘E"),
        (ViewMode::Preview, "預覽", "⌘E"),
        (ViewMode::Split, "並排", "同時編輯與預覽"),
        (ViewMode::History, "歷史", "已備份的版本"),
    ];
    crate::controls::segmented(ui, mode, &segments);
}

/// ⌘E: 編輯 ↔ 預覽; from 歷史 it goes back to 編輯.
pub fn toggled_mode(mode: ViewMode) -> ViewMode {
    match mode {
        ViewMode::Edit => ViewMode::Preview,
        ViewMode::Preview | ViewMode::History | ViewMode::Split => ViewMode::Edit,
    }
}

/// The note text editor; records edits for autosave inside a centered reading column.
pub(crate) fn jump_to(ctx: &egui::Context, id: Id, at: usize) {
    ctx.data_mut(|d| d.insert_temp(id.with("outline"), at));
    ctx.memory_mut(|m| m.request_focus(id));
}

pub fn show_text_editor(ui: &mut egui::Ui, editor: &mut OpenNote, editor_id: Id) {
    track_composing(ui, editor);
    let jump = ui
        .ctx()
        .data_mut(|d| d.remove_temp::<usize>(editor_id.with("outline")))
        .map(egui::text::CCursor::new);
    if let Some(cursor) = jump {
        let mut state =
            egui::text_edit::TextEditState::load(ui.ctx(), editor_id).unwrap_or_default();
        state
            .cursor
            .set_char_range(Some(egui::text::CCursorRange::one(cursor)));
        state.store(ui.ctx(), editor_id);
    }
    let min_height = ui.available_height().max(180.0);
    let edited: egui::Response = egui::ScrollArea::vertical()
        .id_salt(editor_id)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            theme::centered_column(ui, DOC_MAX_WIDTH, |ui| {
                let output = egui::TextEdit::multiline(&mut editor.text)
                    .desired_width(ui.available_width())
                    .min_size(vec2(ui.available_width(), min_height))
                    .id(editor_id)
                    .lock_focus(true)
                    .frame(false)
                    .font(egui::FontId::proportional(15.5))
                    .show(ui);
                if let Some(cursor) = jump {
                    let rect = output
                        .galley
                        .pos_from_cursor(&output.galley.from_ccursor(cursor))
                        .translate(output.galley_pos.to_vec2());
                    ui.scroll_to_rect(rect, Some(egui::Align::Center));
                }
                output.response
            })
        })
        .inner;
    if edited.changed() {
        editor.mark_edited(Instant::now());
    }
    if !edited.has_focus() {
        editor.is_composing = false;
    }
}

/// Larger notes are not rendered: the viewer lays out the whole text every frame.
const PREVIEW_MAX_BYTES: usize = 100_000;
/// Least height of a line, task box or table row in the preview.
const PREVIEW_ROW_HEIGHT: f32 = 22.0;
/// Heading size for the rendered document, visually dominant over the 13pt context bar.
const PREVIEW_HEADING_SIZE: f32 = 24.0;

/// Rendered Markdown of the open note. Read only.
/// Returns the non-web links clicked this frame; they are not opened here.
pub fn show_preview(
    ui: &mut egui::Ui,
    text: &str,
    cache: &mut egui_commonmark::CommonMarkCache,
) -> Vec<String> {
    if text.len() > PREVIEW_MAX_BYTES {
        theme::centered_column(ui, DOC_MAX_WIDTH, |ui| {
            crate::widgets::secondary_label(ui, "筆記太大，請用編輯模式");
        });
        return Vec::new();
    }
    ui.style_mut().url_in_tooltip = true;
    let before = ui.ctx().output(|output| output.commands.len());
    egui::ScrollArea::both()
        .id_salt("note-preview")
        .auto_shrink([false, false])
        .show_viewport(ui, |ui, viewport| {
            ui.set_width(viewport.width());
            theme::centered_column(ui, DOC_MAX_WIDTH, |ui| {
                let col_width = ui.available_width();
                show_markdown(ui, cache, text, col_width);
            });
        });
    take_local_links(ui.ctx(), before)
}

/// The preview gives paragraphs, task boxes and table rows document line spacing.
fn show_markdown(
    ui: &mut egui::Ui,
    cache: &mut egui_commonmark::CommonMarkCache,
    text: &str,
    width: f32,
) {
    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
    ui.spacing_mut().item_spacing.y = 4.0;
    ui.spacing_mut().interact_size.y = PREVIEW_ROW_HEIGHT;
    // CommonMark's table grid inherits the minimum column width from this spacing.
    let em = egui::TextStyle::Body.resolve(ui.style()).size;
    ui.spacing_mut().interact_size.x = (width / 4.0).clamp(4.0 * em, 5.0 * em);
    // Grid paints stripes to the last column's minimum width, past the
    // CommonMark frame when its last cell is short. Keep the table outline.
    ui.visuals_mut().faint_bg_color = egui::Color32::TRANSPARENT;
    ui.style_mut().text_styles.insert(
        egui::TextStyle::Heading,
        egui::FontId::proportional(PREVIEW_HEADING_SIZE),
    );
    egui_commonmark::CommonMarkViewer::new()
        .max_image_width(Some(width as usize))
        .show(ui, cache, text);
}

/// Keeps web and mail links for the system; pulls every other link the preview
/// added (from index `from` on) out of egui's output.
fn take_local_links(ctx: &egui::Context, from: usize) -> Vec<String> {
    ctx.output_mut(|output| {
        let mut local = Vec::new();
        let mut index = 0;
        output.commands.retain(|command| {
            let is_mine = index >= from;
            index += 1;
            match command {
                egui::OutputCommand::OpenUrl(open) if is_mine && !is_web_link(&open.url) => {
                    local.push(open.url.clone());
                    false
                }
                _ => true,
            }
        });
        local
    })
}

fn is_web_link(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    ["https://", "http://", "mailto:"]
        .iter()
        .any(|scheme| lower.starts_with(scheme))
}

/// Decodes %XX escapes (UTF-8), leaving malformed ones as they are.
fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = bytes
            .get(i + 1..i + 3)
            .and_then(|h| std::str::from_utf8(h).ok());
        match (bytes[i], hex.and_then(|h| u8::from_str_radix(h, 16).ok())) {
            (b'%', Some(value)) => {
                out.push(value);
                i += 3;
            }
            (byte, _) => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Removes `.` and `..` by the text of the path, without touching the disk,
/// so the result compares equal to the paths in the note list.
fn tidy_path(path: &std::path::Path) -> std::path::PathBuf {
    use std::path::Component;
    path.components()
        .fold(std::path::PathBuf::new(), |mut tidy, part| {
            match part {
                Component::ParentDir => {
                    tidy.pop();
                }
                Component::CurDir => {}
                other => tidy.push(other),
            }
            tidy
        })
}

/// A relative link to another Markdown note, resolved next to the open note.
/// Anything else (file://, app schemes, missing files) gives None.
pub fn resolve_note_link(note: &std::path::Path, url: &str) -> Option<std::path::PathBuf> {
    if url.contains("://") || url.starts_with('/') || url.contains(':') {
        return None;
    }
    let target = percent_decode(url.split(['#', '?']).next()?);
    let target = target.trim_start_matches('<').trim_end_matches('>');
    if target.is_empty() {
        return None;
    }
    let path = tidy_path(&note.parent()?.join(target));
    let is_markdown = path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("markdown"));
    (is_markdown && path.is_file()).then_some(path)
}

/// Follows input-method composition so autosave never writes unpicked candidates.
fn track_composing(ui: &egui::Ui, editor: &mut OpenNote) {
    ui.input(|input| {
        for event in &input.events {
            match event {
                egui::Event::Ime(egui::ImeEvent::Preedit(text)) => {
                    editor.is_composing = !text.is_empty();
                }
                egui::Event::Ime(egui::ImeEvent::Commit(_) | egui::ImeEvent::Disabled) => {
                    editor.is_composing = false;
                }
                _ => {}
            }
        }
    });
}

pub fn forget_undo(ctx: &egui::Context, id: Id) {
    if let Some(mut state) = egui::text_edit::TextEditState::load(ctx, id) {
        state.clear_undoer();
        state.store(ctx, id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn note_links_resolve_next_to_the_open_note_only() {
        let dir = tempdir().unwrap();
        let note = dir.path().join("a.md");
        fs::write(&note, "x").unwrap();
        fs::create_dir(dir.path().join("sub")).unwrap();
        fs::write(dir.path().join("sub/other note.md"), "y").unwrap();
        assert_eq!(
            resolve_note_link(&note, "sub/other%20note.md#part"),
            Some(dir.path().join("sub/other note.md"))
        );
        assert_eq!(resolve_note_link(&note, "missing.md"), None);
        assert_eq!(resolve_note_link(&note, "file:///etc/hosts"), None);
        assert_eq!(resolve_note_link(&note, "/etc/hosts"), None);
        assert_eq!(
            resolve_note_link(&note, "x-apple.systempreferences:com.apple"),
            None
        );
        assert_eq!(resolve_note_link(&note, "#heading"), None);
        assert_eq!(
            resolve_note_link(&note, "../sub/../a.md"),
            None,
            "outside the temp dir"
        );
        assert_eq!(
            resolve_note_link(&dir.path().join("sub/other note.md"), "../a.md?x=1"),
            Some(dir.path().join("a.md")),
            "`..` is folded so the path matches the note list"
        );
        fs::write(dir.path().join("中文.md"), "z").unwrap();
        assert_eq!(
            resolve_note_link(&note, "%E4%B8%AD%E6%96%87.md"),
            Some(dir.path().join("中文.md"))
        );
        fs::write(dir.path().join("run.sh"), "echo").unwrap();
        assert_eq!(resolve_note_link(&note, "run.sh"), None);
    }

    /// Height the preview takes for `text` under the app's style.
    fn preview_height(text: &str) -> f32 {
        let ctx = egui::Context::default();
        crate::theme::apply_style(&ctx);
        let mut cache = egui_commonmark::CommonMarkCache::default();
        let mut height = 0.0;
        for _ in 0..2 {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let top = ui.cursor().min.y;
                    show_markdown(ui, &mut cache, text, 600.0);
                    height = ui.cursor().min.y - top;
                });
            });
        }
        height
    }

    #[test]
    fn preview_keeps_short_table_cells_together_with_room_to_spare() {
        let ctx = egui::Context::default();
        crate::desktop_shell::install_cjk_fallback(&ctx);
        crate::theme::apply_style(&ctx);
        let mut cache = egui_commonmark::CommonMarkCache::default();
        let table = "| 項目 | 負責人 | 期限 |\n|---|---|---|\n| 首頁 | 產品組 | 12/16 |\n";
        let mut cells = vec![];
        for _ in 0..3 {
            let frame = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    ui.set_width(360.0);
                    show_preview(ui, table, &mut cache);
                });
            });
            cells = frame
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t)
                        if matches!(t.galley.text(), "負責人" | "產品組" | "12/16") =>
                    {
                        Some(t.galley.rows.len())
                    }
                    _ => None,
                })
                .collect::<Vec<_>>();
        }
        assert_eq!(cells, [1, 1, 1]);
    }

    #[test]
    fn preview_rows_are_sized_by_their_text_not_by_the_touch_height() {
        let touch = crate::theme::TOUCH;
        let tasks = preview_height("- [ ] one\n- [x] two\n- [ ] three\n- [ ] four\n");
        assert!(tasks > 40.0 && tasks < touch * 4.0, "task list: {tasks}");
        let table = preview_height("| a | b |\n|---|---|\n| 1 | 2 |\n| 3 | 4 |\n| 5 | 6 |\n");
        assert!(
            table > 40.0 && table < touch * 4.0,
            "table of four rows: {table}"
        );
        let lines = preview_height("one\n\ntwo\n\nthree\n\nfour\n");
        assert!(
            lines > 40.0 && lines < touch * 4.0,
            "four paragraphs: {lines}"
        );
    }

    #[test]
    fn command_e_leaves_history_for_the_editor() {
        assert_eq!(toggled_mode(ViewMode::Edit), ViewMode::Preview);
        assert_eq!(toggled_mode(ViewMode::Preview), ViewMode::Edit);
        assert_eq!(toggled_mode(ViewMode::History), ViewMode::Edit);
    }

    #[test]
    fn only_web_links_go_to_the_browser() {
        assert!(is_web_link("https://example.com"));
        assert!(is_web_link("http://example.com"));
        assert!(is_web_link("HTTPS://example.com"));
        assert!(is_web_link("mailto:a@example.com"));
        assert!(!is_web_link("file:///etc/hosts"));
        assert!(!is_web_link("other.md"));
    }

    #[test]
    fn document_modes_keep_their_visual_order_at_both_widths() {
        let fixture = tempfile::tempdir().unwrap();
        let path = fixture.path().join("每週工作報告.md");
        std::fs::write(&path, "內容").unwrap();
        let note = OpenNote::load(&path).unwrap();
        let ctx = egui::Context::default();
        theme::apply_style(&ctx);
        for width in [440.0, 700.0] {
            let rendered = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        vec2(width, 300.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        show_editor_header(ui, &note, &mut ViewMode::Preview);
                    });
                },
            );
            let center = |name: &str| {
                rendered
                    .shapes
                    .iter()
                    .find_map(|shape| match &shape.shape {
                        egui::Shape::Text(text) if text.galley.text() == name => {
                            Some(text.visual_bounding_rect().center())
                        }
                        _ => None,
                    })
                    .expect(name)
            };
            let [edit, preview, history] = ["編輯", "預覽", "歷史"].map(center);
            assert!(
                edit.x < preview.x && preview.x < history.x,
                "{width}: {edit:?} {preview:?} {history:?}"
            );
            assert!(history.x < width && edit.y == history.y);
        }
    }

    #[test]
    fn document_header_shows_quiet_folder_context_subordinate_to_markdown_heading() {
        let fixture = tempfile::tempdir().unwrap();
        let folder = fixture.path().join("工程筆記");
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("每週站會.md");
        std::fs::write(&path, "# 每週站會\n\n本週先完成設定檢查。").unwrap();
        let note = OpenNote::load(&path).unwrap();
        let ctx = egui::Context::default();
        theme::apply_style(&ctx);
        let mut cache = egui_commonmark::CommonMarkCache::default();
        let mut rendered = egui::FullOutput::default();
        for _ in 0..2 {
            rendered = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        vec2(720.0, 480.0),
                    )),
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        show_editor_header(ui, &note, &mut ViewMode::Preview);
                        show_preview(ui, &note.text, &mut cache);
                    });
                },
            );
        }
        let find_font_and_rect = |label: &str| {
            rendered
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) if text.galley.text() == label => {
                        let size = text.galley.job.sections[0].format.font_id.size;
                        let color = text.galley.job.sections[0].format.color;
                        Some((size, color, text.visual_bounding_rect()))
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing {label}"))
        };
        let (context_size, context_color, context_rect) =
            find_font_and_rect("工程筆記 / 每週站會.md");
        let (heading_size, heading_color, heading_rect) = find_font_and_rect("每週站會");
        assert!(context_rect.bottom() < heading_rect.top());
        assert!(
            context_size <= 13.5 && heading_size >= 22.0,
            "context size {context_size} vs H1 size {heading_size}"
        );
        assert_eq!(
            context_color,
            theme::palette(ctx.style().visuals.dark_mode).secondary
        );
        assert_ne!(heading_color, context_color);
    }
}

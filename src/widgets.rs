//! Rows of the note list: folder headers, note rows, ghost buttons and context menus.

use crate::theme::{self, CONTROL_RADIUS, FOCUS_RING, ROW_RADIUS};
use eframe::egui::{
    self, pos2, text::LayoutJob, vec2, Color32, FontId, Response, Sense, Stroke, StrokeKind,
    TextStyle, Ui, WidgetInfo, WidgetType,
};

const ROW_HEIGHT: f32 = 46.0;
const ROW_PADDING: f32 = 10.0;

/// Shared by recent notes, folder rows and search results; right-click never opens the note.
pub fn note_context_menu(row: &Response, path: &std::path::Path) {
    row.context_menu(|ui| {
        theme::compact_menu(ui);
        let error_id = egui::Id::new(("note-finder-error", path));
        if ui.button("複製筆記路徑").clicked() {
            ui.ctx().copy_text(path.to_string_lossy().into_owned());
            ui.close_menu();
        }
        if ui.button("在 Finder 中顯示").clicked() {
            match crate::platform::reveal_in_finder(path) {
                Ok(()) => {
                    ui.data_mut(|memory| memory.remove::<String>(error_id));
                    ui.close_menu();
                }
                Err(error) => ui.data_mut(|memory| memory.insert_temp(error_id, error)),
            }
        }
        if let Some(error) = ui.data(|memory| memory.get_temp::<String>(error_id)) {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
    });
}

/// A virtual group using the same header and note actions as watched folders.
pub fn recent_notes(
    ui: &mut Ui,
    library: &[crate::notes::FolderNotes],
    is_open: &mut bool,
    row: impl FnMut(&mut Ui, &crate::notes::Note) -> bool,
) -> Option<std::path::PathBuf> {
    recent_rows(
        ui,
        crate::notes::recent_notes(library).into_iter(),
        is_open,
        row,
    )
}

pub(crate) fn recent_rows<'a>(
    ui: &mut Ui,
    notes: impl ExactSizeIterator<Item = &'a crate::notes::Note>,
    is_open: &mut bool,
    mut row: impl FnMut(&mut Ui, &crate::notes::Note) -> bool,
) -> Option<std::path::PathBuf> {
    let mut chosen = None;
    ui.push_id("recent-notes", |ui| {
        if folder_header(ui, "最近更新", *is_open).clicked() {
            *is_open = !*is_open;
        }
        if *is_open {
            if notes.len() == 0 {
                secondary_label(ui, "尚無筆記");
            }
            for note in notes {
                if row(ui, note) {
                    chosen = Some(note.path.clone());
                }
            }
        }
    });
    chosen
}

/// Secondary information stays readable against the opaque sidebar and document surfaces.
pub fn secondary_color(ui: &Ui) -> Color32 {
    theme::of(ui).secondary
}

/// The one action the current screen is about, drawn in the accent color without border clutter.
pub fn primary_button<'a>(text: &str, size: f32) -> egui::Button<'a> {
    let label = egui::RichText::new(text)
        .size(size)
        .strong()
        .color(theme::ON_ACCENT);
    egui::Button::new(label)
        .fill(theme::ACCENT)
        .stroke(Stroke::NONE)
}

/// Adds a `primary_button`. Its focus ring is drawn inside, in the label colour:
/// the app-wide accent ring would vanish against the accent fill.
pub fn add_primary_button(ui: &mut Ui, is_enabled: bool, button: egui::Button<'_>) -> Response {
    let response = ui.add_enabled(is_enabled, button);
    if response.has_focus() {
        let ring = Stroke::new(FOCUS_RING, theme::ON_ACCENT);
        let inset = 2.5;
        ui.painter().rect_stroke(
            response.rect.shrink(inset),
            (f32::from(CONTROL_RADIUS) - inset).max(2.0),
            ring,
            StrokeKind::Inside,
        );
    }
    response
}

/// Secondary text that stays readable; egui's own "weak" text is too faint on these surfaces.
pub fn secondary_label(ui: &mut Ui, text: &str) -> Response {
    ui.label(egui::RichText::new(text).color(secondary_color(ui)))
}

/// Borderless quiet action at rest; reveals hover surface and keyboard focus ring on interaction.
pub fn add_ghost_button(ui: &mut Ui, text: &str, color: Color32) -> Response {
    ui.scope(|ui| {
        let visuals = ui.visuals_mut();
        visuals.widgets.inactive.bg_fill = Color32::TRANSPARENT;
        visuals.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
        visuals.widgets.inactive.bg_stroke = Stroke::NONE;
        visuals.widgets.hovered.bg_stroke = Stroke::NONE;
        ui.add(egui::Button::new(egui::RichText::new(text).color(color)))
    })
    .inner
}

/// A secondary action as accent text without a resting box outline.
pub fn quiet_button<'a>(ui: &Ui, text: &str) -> egui::Button<'a> {
    let label = egui::RichText::new(text).color(theme::of(ui).accent_text);
    egui::Button::new(label).fill(Color32::TRANSPARENT)
}

/// Folder title in the note list. Click to show or hide its notes.
pub fn folder_header(ui: &mut Ui, label: &str, is_open: bool) -> Response {
    let size = vec2(ui.available_width(), 28.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| {
        WidgetInfo::selected(
            WidgetType::CollapsingHeader,
            ui.is_enabled(),
            is_open,
            label,
        )
    });
    if !ui.is_rect_visible(rect) {
        return response;
    }
    if response.hovered() {
        ui.painter()
            .rect_filled(rect, ROW_RADIUS, theme::of(ui).hover);
    }
    paint_focus_ring(ui, &response);
    let color = secondary_color(ui);
    paint_chevron(
        ui,
        pos2(rect.left() + 11.0, rect.center().y),
        is_open,
        color,
    );
    let font = FontId::proportional(12.5);
    let galley =
        ui.fonts(|fonts| fonts.layout_job(single_line(label, font, color, rect.width() - 32.0)));
    let pos = pos2(rect.left() + 24.0, rect.center().y - galley.size().y / 2.0);
    ui.painter().galley(pos, galley, color);
    response
}

/// Thin chevron: pointing down when open, right when closed.
pub fn paint_chevron(ui: &Ui, center: egui::Pos2, is_open: bool, color: Color32) {
    let r = 3.8;
    let points = if is_open {
        vec![
            center + vec2(-r, -r * 0.5),
            center + vec2(0.0, r * 0.5),
            center + vec2(r, -r * 0.5),
        ]
    } else {
        vec![
            center + vec2(-r * 0.5, -r),
            center + vec2(r * 0.5, 0.0),
            center + vec2(-r * 0.5, r),
        ]
    };
    ui.painter()
        .add(egui::Shape::line(points, Stroke::new(1.5_f32, color)));
}

/// Keyboard focus on a custom-painted row.
pub fn paint_focus_ring(ui: &Ui, response: &Response) {
    if response.has_focus() {
        let stroke = Stroke::new(FOCUS_RING, theme::of(ui).accent_text);
        ui.painter().rect_stroke(
            response.rect.shrink(1.0),
            ROW_RADIUS,
            stroke,
            StrokeKind::Inside,
        );
    }
}

/// Two-line note row keeps titles and folder disambiguation crisp in narrow sidebars.
pub fn note_row_height(ui: &Ui) -> f32 {
    note_row_size(ui, false).y
}

pub(crate) fn note_row_size(ui: &Ui, with_excerpt: bool) -> egui::Vec2 {
    let lines = if with_excerpt { 2.0 } else { 1.0 };
    let text = ui.text_style_height(&TextStyle::Body)
        + lines * (ui.text_style_height(&TextStyle::Small) + 2.0);
    vec2(ui.available_width(), ROW_HEIGHT.max(text + 10.0))
}

pub fn note_row(ui: &mut Ui, title: &str, meta: &str, selected: bool) -> Response {
    note_row_highlighted(ui, title, meta, selected, &[])
}

pub fn note_row_highlighted(
    ui: &mut Ui,
    title: &str,
    meta: &str,
    selected: bool,
    words: &[String],
) -> Response {
    note_row_with_excerpt(ui, title, meta, None, selected, words)
}

pub(crate) fn note_row_with_excerpt(
    ui: &mut Ui,
    title: &str,
    meta: &str,
    excerpt: Option<&str>,
    selected: bool,
    words: &[String],
) -> Response {
    let title_font = TextStyle::Body.resolve(ui.style());
    let meta_font = TextStyle::Small.resolve(ui.style());
    let (title_height, meta_height) =
        ui.fonts(|fonts| (fonts.row_height(&title_font), fonts.row_height(&meta_font)));
    let lines = if excerpt.is_some() { 2.0 } else { 1.0 };
    let text_height = title_height + lines * (meta_height + 2.0);
    let size = note_row_size(ui, excerpt.is_some());
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| {
        let name = if let Some(hit) = excerpt {
            format!("{title}，{meta}，{hit}")
        } else if meta.is_empty() {
            title.to_owned()
        } else {
            format!("{title}，{meta}")
        };
        WidgetInfo::selected(WidgetType::SelectableLabel, ui.is_enabled(), selected, name)
    });
    if !ui.is_rect_visible(rect) {
        return response;
    }
    paint_note_row_surface(ui, rect, &response, selected);
    let colors = theme::of(ui);
    let left_inset = if selected {
        ROW_PADDING + 3.0
    } else {
        ROW_PADDING
    };
    let width = (rect.width() - left_inset - ROW_PADDING).max(0.0);
    let painter = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    let title_pos = pos2(
        rect.left() + left_inset,
        rect.center().y - text_height / 2.0,
    );
    let meta_pos = title_pos + vec2(0.0, title_height + 2.0);
    let paint = |pos, text: &str, font: FontId, color| {
        let job = highlighted_line(text, font, color, colors.accent_text, width, words);
        painter.galley(pos, ui.fonts(|fonts| fonts.layout_job(job)), color);
    };
    paint(title_pos, title, title_font, colors.text);
    if let Some(hit) = excerpt {
        let folder = compact_source(ui, meta, &meta_font, width);
        paint(meta_pos, &folder, meta_font.clone(), colors.secondary);
        paint(
            meta_pos + vec2(0.0, meta_height + 2.0),
            hit,
            meta_font,
            colors.text,
        );
    } else {
        paint(meta_pos, meta, meta_font, colors.secondary);
    }
    response
}

// The scanner has already removed common directories. Keep the distinctive
// end of a long project name instead of showing just its shared date prefix.
fn compact_source(ui: &Ui, label: &str, font: &FontId, width: f32) -> String {
    let project = label.split('/').next().unwrap_or(label);
    ui.fonts(|fonts| {
        let mut used = 0.0;
        for (pos, ch) in project.char_indices().rev() {
            used += fonts.glyph_width(font, ch);
            if used + fonts.glyph_width(font, '…') > width {
                return format!("…{}", &project[pos + ch.len_utf8()..]);
            }
        }
        label.to_owned()
    })
}

fn highlighted_line(
    text: &str,
    font: egui::FontId,
    color: egui::Color32,
    accent: egui::Color32,
    width: f32,
    words: &[String],
) -> egui::text::LayoutJob {
    let mut job = single_line(text, font, color, width);
    if words.is_empty() {
        return job;
    }
    let lower = text.to_lowercase();
    let ranges: Vec<_> = words
        .iter()
        .filter(|w| !w.is_empty())
        .flat_map(|word| {
            lower
                .match_indices(word)
                .map(|(at, value)| at..at + value.len())
        })
        .collect();
    let format = job
        .sections
        .first()
        .map(|s| s.format.clone())
        .unwrap_or_default();
    job.sections.clear();
    let mut offset = 0;
    for (at, ch) in text.char_indices() {
        let len = ch.to_lowercase().map(char::len_utf8).sum::<usize>();
        let mut format = format.clone();
        if ranges
            .iter()
            .any(|r| r.start < offset + len && r.end > offset)
        {
            format.color = accent;
            format.background = accent.gamma_multiply(0.12);
        }
        job.sections.push(egui::text::LayoutSection {
            leading_space: 0.0,
            byte_range: at..at + ch.len_utf8(),
            format,
        });
        offset += len;
    }
    job
}

fn paint_note_row_surface(ui: &Ui, rect: egui::Rect, response: &Response, selected: bool) {
    let colors = theme::of(ui);
    if selected {
        ui.painter()
            .rect_filled(rect, ROW_RADIUS, colors.text_selection);
        let indicator_x = rect.left() + 3.5;
        ui.painter().line_segment(
            [
                pos2(indicator_x, rect.top() + 7.0),
                pos2(indicator_x, rect.bottom() - 7.0),
            ],
            Stroke::new(2.5_f32, colors.accent_text),
        );
    } else if response.hovered() {
        ui.painter().rect_filled(rect, ROW_RADIUS, colors.hover);
    }
    paint_focus_ring(ui, response);
}

fn single_line(text: &str, font: FontId, color: Color32, width: f32) -> LayoutJob {
    let mut job = LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(width.max(0.0));
    job
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyword_highlighting_preserves_unicode_byte_boundaries() {
        let job = highlighted_line(
            "İ雞蛋 NEEDLE",
            egui::FontId::proportional(14.0),
            egui::Color32::WHITE,
            egui::Color32::YELLOW,
            120.0,
            &["雞蛋".into(), "needle".into()],
        );
        for section in &job.sections {
            assert!(job.text.is_char_boundary(section.byte_range.start));
            assert!(job.text.is_char_boundary(section.byte_range.end));
        }
        let marked: String = job
            .sections
            .iter()
            .filter(|s| s.format.color == egui::Color32::YELLOW)
            .map(|s| &job.text[s.byte_range.clone()])
            .collect();
        assert_eq!(marked, "雞蛋NEEDLE");
    }

    #[test]
    fn a_narrow_note_row_keeps_both_lines_inside_its_bounds() {
        let ctx = egui::Context::default();
        theme::apply_style(&ctx);
        let title = "an-extremely-long-filename-for-the-same-document";
        let meta = "release/review/engineering-notes/for-the-workspace · yesterday";
        let mut row = egui::Rect::NOTHING;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                vec2(140.0, 180.0),
            )),
            ..Default::default()
        };
        let output = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                row = note_row(ui, title, meta, true).rect;
            });
        });
        let bounds = |label: &str| {
            output
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) if text.galley.text() == label => {
                        assert!(
                            text.galley.elided,
                            "expected {label} to be shortened in {row:?}"
                        );
                        Some(text.visual_bounding_rect())
                    }
                    _ => None,
                })
                .expect("both lines of a note row are visible")
        };
        let (first, second) = (bounds(title), bounds(meta));
        assert!(row.contains_rect(first) && row.contains_rect(second));
        assert!(first.bottom() <= second.top());
    }

    #[test]
    fn recent_header_collapses_and_reopens_without_changing_note_actions() {
        let dir = tempfile::tempdir().unwrap();
        let note = dir.path().join("test.md");
        std::fs::write(&note, "test").unwrap();
        let library = crate::notes::scan(&[dir.path().to_path_buf()]);
        let ctx = egui::Context::default();
        let mut open = true;
        let mut header = egui::Pos2::ZERO;
        let mut frame = |events: Vec<egui::Event>| {
            let mut rows = 0;
            let mut chosen = None;
            let _ = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        vec2(300.0, 300.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        header = ui.cursor().min + vec2(20.0, 13.0);
                        chosen = recent_notes(ui, &library, &mut open, |_, _| {
                            rows += 1;
                            true
                        });
                    });
                },
            );
            (rows, chosen, open, header)
        };
        let (rows, chosen, _, header) = frame(vec![]);
        assert_eq!(rows, 1);
        assert_eq!(chosen, Some(note.clone()));
        let click = || {
            vec![
                egui::Event::PointerMoved(header),
                egui::Event::PointerButton {
                    pos: header,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::PointerButton {
                    pos: header,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ]
        };
        let (rows, chosen, open, _) = frame(click());
        assert_eq!((rows, chosen, open), (0, None, false));
        let (rows, chosen, open, _) = frame(click());
        assert_eq!((rows, chosen, open), (1, Some(note), true));
    }

    #[test]
    fn add_folder_shows_a_ring_with_keyboard_focus() {
        let ctx = egui::Context::default();
        theme::apply_style(&ctx);
        let mut id = egui::Id::NULL;
        let mut rect = egui::Rect::NOTHING;
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let action = ui.add(quiet_button(ui, "＋ 加入資料夾"));
                id = action.id;
                rect = action.rect;
            });
        });
        ctx.memory_mut(|m| m.request_focus(id));
        let focused = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let response = ui.add(quiet_button(ui, "＋ 加入資料夾"));
                assert!(response.has_focus());
            });
        });
        assert!(
            focused.shapes.iter().any(|shape| match &shape.shape {
                egui::Shape::Rect(painted) =>
                    painted.rect == rect && painted.stroke.width >= FOCUS_RING,
                _ => false,
            }),
            "No visible focus ring on the folder action"
        );
    }
}

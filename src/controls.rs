//! Shared macOS-style segmented tracks, underline section tabs, status badges and banners.

use crate::theme::{self, CONTROL_RADIUS, FOCUS_RING, TOUCH};
use crate::widgets::{paint_chevron, paint_focus_ring};
use eframe::egui::{
    self, pos2, vec2, Color32, FontId, Pos2, Response, Sense, Stroke, TextStyle, Ui, WidgetInfo,
    WidgetType,
};

/// Applies recessed-track visuals so unselected segments sit flush and the chosen one lifts.
pub fn apply_segmented_visuals(ui: &mut Ui) {
    let colors = theme::of(ui);
    let visuals = ui.visuals_mut();
    visuals.widgets.inactive.bg_fill = Color32::TRANSPARENT;
    visuals.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
    visuals.widgets.inactive.bg_stroke = Stroke::NONE;
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, colors.secondary);
    visuals.widgets.hovered.bg_fill = colors.hover;
    visuals.widgets.hovered.weak_bg_fill = colors.hover;
    visuals.widgets.hovered.bg_stroke = Stroke::NONE;
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, colors.text);
    visuals.selection.bg_fill = colors.control;
    visuals.selection.stroke = Stroke::new(1.0_f32, colors.text);
    visuals.widgets.active.bg_stroke = Stroke::new(FOCUS_RING, colors.accent_text);
}

/// Mutually exclusive modes in a recessed macOS pill track, preserving keyboard focus.
pub fn segmented<T: Copy + PartialEq>(ui: &mut Ui, current: &mut T, options: &[(T, &str, &str)]) {
    let colors = theme::of(ui);
    egui::Frame::new()
        .fill(colors.subtle)
        .stroke(Stroke::new(1.0_f32, colors.separator))
        .corner_radius(CONTROL_RADIUS + 1)
        .inner_margin(2)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                ui.spacing_mut().interact_size.y = 26.0;
                apply_segmented_visuals(ui);
                for &(value, label, hint) in options {
                    let response = ui.selectable_value(current, value, label);
                    if !hint.is_empty() {
                        response.on_hover_text(hint);
                    }
                }
            });
        });
}

/// Quiet underline section bar for secondary navigation without adding another pill box.
pub fn underline_tabs<T: Copy + PartialEq>(ui: &mut Ui, current: &mut T, options: &[(T, &str)]) {
    let colors = theme::of(ui);
    let row = ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        for &(value, label) in options {
            if underline_tab(ui, label, *current == value).clicked() {
                *current = value;
            }
        }
    });
    let line_y = row.response.rect.bottom();
    let right = row.response.rect.left() + ui.available_width().max(row.response.rect.width());
    ui.painter().line_segment(
        [pos2(row.response.rect.left(), line_y), pos2(right, line_y)],
        Stroke::new(1.0_f32, colors.separator),
    );
}

fn underline_tab(ui: &mut Ui, label: &str, selected: bool) -> Response {
    let colors = theme::of(ui);
    let font = FontId::proportional(14.0);
    let text_color = if selected { colors.text } else { colors.secondary };
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, text_color);
    let size = vec2(galley.size().x + 20.0, 30.0);
    let (rect, mut response) = ui.allocate_exact_size(size, Sense::click());
    if response.has_focus()
        && ui.input(|i| i.key_pressed(egui::Key::Enter) || i.key_pressed(egui::Key::Space))
    {
        response.mark_changed();
    }
    response.widget_info(|| {
        WidgetInfo::selected(WidgetType::SelectableLabel, ui.is_enabled(), selected, label)
    });
    if response.hovered() && !selected {
        ui.painter()
            .rect_filled(rect.shrink2(vec2(0.0, 3.0)), theme::ROW_RADIUS, colors.hover);
    }
    paint_focus_ring(ui, &response);
    let fg = if selected || response.hovered() { colors.text } else { colors.secondary };
    ui.painter()
        .galley(rect.center() - galley.size() * 0.5, galley, fg);
    if selected {
        let bar_y = rect.bottom() - 1.0;
        ui.painter().line_segment(
            [pos2(rect.left() + 6.0, bar_y), pos2(rect.right() - 6.0, bar_y)],
            Stroke::new(2.5_f32, colors.accent_text),
        );
    }
    response
}

/// Compact pill indicator with a painted status dot; keeps the label galley exact for tests.
pub fn status_pill(ui: &mut Ui, label: &str, dot_color: Color32) -> Response {
    let colors = theme::of(ui);
    egui::Frame::new()
        .fill(theme::tint(dot_color, ui))
        .stroke(Stroke::new(1.0_f32, colors.separator))
        .corner_radius(99)
        .inner_margin(egui::Margin { left: 10, right: 10, top: 3, bottom: 3 })
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let (dot_rect, _) = ui.allocate_exact_size(vec2(6.0, 6.0), Sense::hover());
                ui.painter().circle_filled(dot_rect.center(), 3.0, dot_color);
                ui.label(egui::RichText::new(label).small().color(colors.text));
            });
        })
        .response
}

/// A full-width row that leads somewhere else: text on the left and right chevron.
pub fn link_row(ui: &mut Ui, text: &str, color: Color32) -> Response {
    let (rect, response) =
        ui.allocate_exact_size(vec2(ui.available_width(), TOUCH), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), text));
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let colors = theme::of(ui);
    let fill = if response.hovered() { colors.hover } else { colors.subtle };
    ui.painter().rect_filled(rect, theme::ROW_RADIUS, fill);
    paint_focus_ring(ui, &response);
    let font = TextStyle::Small.resolve(ui.style());
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width((rect.width() - 36.0).max(24.0));
    let galley = ui.fonts(|fonts| fonts.layout_job(job));
    let pos = pos2(rect.left() + 10.0, rect.center().y - galley.size().y / 2.0);
    ui.painter().galley(pos, galley, color);
    paint_chevron(
        ui,
        pos2(rect.right() - 12.0, rect.center().y),
        false,
        colors.secondary,
    );
    response
}

/// A warning banner that wraps its text so a long cause is never cut off.
pub fn problem_banner(ui: &mut Ui, text: &str) -> Response {
    const PADDING: f32 = 10.0;
    let color = ui.visuals().error_fg_color;
    let frame = egui::Frame::new()
        .fill(theme::tint(color, ui))
        .stroke(Stroke::new(1.0_f32, color.gamma_multiply(0.35)))
        .corner_radius(CONTROL_RADIUS)
        .inner_margin(PADDING)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.set_min_height(TOUCH - PADDING * 2.0);
            let label = egui::RichText::new(text).color(color);
            ui.add(egui::Label::new(label).wrap().selectable(false));
        });
    let response = ui.interact(
        frame.response.rect,
        ui.id().with("problem-banner"),
        Sense::click(),
    );
    response.widget_info(|| WidgetInfo::labeled(WidgetType::Button, ui.is_enabled(), text));
    paint_focus_ring(ui, &response);
    response
}

/// Magnifier drawn inside the left padding of the search field.
pub fn paint_search_icon(ui: &Ui, center: Pos2) {
    let stroke = Stroke::new(1.5_f32, theme::of(ui).secondary);
    let lens = center + vec2(-1.5, -1.5);
    ui.painter().circle_stroke(lens, 4.8, stroke);
    ui.painter()
        .line_segment([lens + vec2(3.4, 3.4), lens + vec2(7.0, 7.0)], stroke);
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::Rect;

    #[derive(Clone, Copy, PartialEq, Debug)]
    enum Pick {
        One,
        Two,
    }

    fn run(ctx: &egui::Context, events: Vec<egui::Event>, add: impl FnMut(&mut Ui)) {
        let mut add = add;
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(220.0, 420.0))),
            events,
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| add(ui));
        });
    }

    fn click(pos: Pos2) -> Vec<egui::Event> {
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        vec![egui::Event::PointerMoved(pos), button(true), button(false)]
    }

    #[test]
    fn document_mode_can_be_changed_with_the_pointer_and_keyboard() {
        let ctx = egui::Context::default();
        theme::apply_style(&ctx);
        let options = [(Pick::One, "Editor", ""), (Pick::Two, "Preview", "")];
        let mut pick = Pick::One;
        let first = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| segmented(ui, &mut pick, &options));
        });
        let target = first
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == "Preview" => {
                    Some(text.visual_bounding_rect().center())
                }
                _ => None,
            })
            .unwrap();
        run(&ctx, click(target), |ui| segmented(ui, &mut pick, &options));
        assert_eq!(pick, Pick::Two);
        let keypress = |key, modifiers| egui::Event::Key {
            key,
            modifiers,
            physical_key: None,
            pressed: true,
            repeat: false,
        };
        let ctx = egui::Context::default();
        theme::apply_style(&ctx);
        run(&ctx, vec![], |ui| segmented(ui, &mut pick, &options));
        run(
            &ctx,
            vec![keypress(egui::Key::Tab, egui::Modifiers::NONE)],
            |ui| segmented(ui, &mut pick, &options),
        );
        run(
            &ctx,
            vec![keypress(egui::Key::Enter, egui::Modifiers::NONE)],
            |ui| segmented(ui, &mut pick, &options),
        );
        assert_eq!(pick, Pick::One);
    }

    #[test]
    fn underline_section_tabs_switch_on_click() {
        let ctx = egui::Context::default();
        theme::apply_style(&ctx);
        let options = [(Pick::One, "目前版本"), (Pick::Two, "套用設定")];
        let mut pick = Pick::One;
        let first = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| underline_tabs(ui, &mut pick, &options));
        });
        let target = first
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == "套用設定" => {
                    Some(text.visual_bounding_rect().center())
                }
                _ => None,
            })
            .unwrap();
        run(&ctx, click(target), |ui| underline_tabs(ui, &mut pick, &options));
        assert_eq!(pick, Pick::Two);
    }

    #[test]
    fn link_rows_are_touch_sized() {
        let ctx = egui::Context::default();
        let mut height = 0.0;
        run(&ctx, vec![], |ui| {
            height = link_row(ui, "backed up", Color32::GRAY).rect.height()
        });
        assert!(height >= TOUCH, "{height}");
    }
}

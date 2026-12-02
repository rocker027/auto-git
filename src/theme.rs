//! Shared desktop typography, tonal surfaces, control sizes and focus colours.

use eframe::egui::{self, vec2, Color32, FontId, Margin, Shadow, Stroke, TextStyle, Ui};

/// Inset grouped cards and floating dialogs.
pub const CARD_RADIUS: u8 = 10;
/// Push buttons, text fields, segmented tracks and banners.
pub const CONTROL_RADIUS: u8 = 6;
/// Rows in navigation and version lists.
pub const ROW_RADIUS: u8 = 6;
/// Standard height for interactive desktop controls, in logical points.
pub const TOUCH: f32 = 32.0;
/// Width of the keyboard focus ring.
pub const FOCUS_RING: f32 = 2.0;

pub const ACCENT: Color32 = Color32::from_rgb(15, 94, 198);
pub const ON_ACCENT: Color32 = Color32::WHITE;

/// Colours of one appearance. Every text colour meets >= 4.5:1 against its surfaces.
pub struct Palette {
    /// Warm window canvas and sidebar background.
    pub background: Color32,
    /// Document sheet, inset grouped cards and dialogs.
    pub surface: Color32,
    /// Recessed segmented tracks, search wells and code/path chips.
    pub subtle: Color32,
    /// Resting keycap fill of buttons, inputs and raised segments.
    pub control: Color32,
    pub hover: Color32,
    /// Whisper hairline separating panes and inset cards.
    pub separator: Color32,
    /// Tactile border on resting buttons, inputs and active keycaps.
    pub control_border: Color32,
    pub text: Color32,
    pub secondary: Color32,
    /// Accent used as text, icon or focus ring colour on surfaces.
    pub accent_text: Color32,
    /// Text selection and the active row in navigation lists.
    pub text_selection: Color32,
    pub error: Color32,
    pub warning: Color32,
    pub success: Color32,
}

const LIGHT: Palette = Palette {
    background: Color32::from_rgb(243, 242, 238),
    surface: Color32::from_rgb(255, 255, 253),
    subtle: Color32::from_rgb(233, 231, 225),
    control: Color32::from_rgb(255, 255, 253),
    hover: Color32::from_rgb(225, 223, 217),
    separator: Color32::from_rgb(218, 215, 208),
    control_border: Color32::from_rgb(204, 201, 193),
    text: Color32::from_rgb(26, 27, 30),
    secondary: Color32::from_rgb(86, 87, 92),
    accent_text: Color32::from_rgb(12, 88, 190),
    text_selection: Color32::from_rgb(216, 230, 248),
    error: Color32::from_rgb(176, 36, 32),
    warning: Color32::from_rgb(150, 74, 0),
    success: Color32::from_rgb(22, 118, 68),
};

const DARK: Palette = Palette {
    background: Color32::from_rgb(23, 24, 27),
    surface: Color32::from_rgb(33, 35, 40),
    subtle: Color32::from_rgb(42, 45, 51),
    control: Color32::from_rgb(48, 52, 59),
    hover: Color32::from_rgb(57, 61, 69),
    separator: Color32::from_rgb(52, 56, 64),
    control_border: Color32::from_rgb(68, 73, 82),
    text: Color32::from_rgb(238, 240, 244),
    secondary: Color32::from_rgb(176, 180, 188),
    accent_text: Color32::from_rgb(112, 182, 255),
    text_selection: Color32::from_rgb(38, 58, 84),
    error: Color32::from_rgb(255, 142, 134),
    warning: Color32::from_rgb(250, 184, 76),
    success: Color32::from_rgb(98, 208, 142),
};

pub fn palette(dark: bool) -> &'static Palette {
    if dark { &DARK } else { &LIGHT }
}

/// The palette of the appearance this `ui` is drawn in.
pub fn of(ui: &Ui) -> &'static Palette {
    palette(ui.visuals().dark_mode)
}

/// Soft surface wash for semantic banners and status badges.
pub fn tint(color: Color32, ui: &Ui) -> Color32 {
    let strength = if ui.visuals().dark_mode { 0.16 } else { 0.11 };
    of(ui).surface.lerp_to_gamma(color, strength)
}

/// Inset grouped card used in settings, onboarding and structured panels.
pub fn section_card(ui: &Ui) -> egui::Frame {
    let colors = of(ui);
    egui::Frame::new()
        .fill(colors.surface)
        .stroke(Stroke::new(1.0_f32, colors.separator))
        .corner_radius(CARD_RADIUS)
        .inner_margin(16)
}

/// Denser inset card for narrow sidebars and stacked control groups.
pub fn compact_card(ui: &Ui) -> egui::Frame {
    section_card(ui).inner_margin(12)
}

/// Recessed tonal container for segmented tracks, paths and code blocks.
pub fn recessed_box(ui: &Ui, margin: i8) -> egui::Frame {
    egui::Frame::new()
        .fill(of(ui).subtle)
        .corner_radius(CONTROL_RADIUS)
        .inner_margin(margin)
}

/// Centers a bounded workspace column while keeping full-pane scrollbars.
pub fn centered_column<R>(
    ui: &mut Ui,
    max_width: f32,
    add_contents: impl FnOnce(&mut Ui) -> R,
) -> R {
    let available = ui.available_width();
    let content_spacing = ui.spacing().item_spacing.x;
    let width = available.min(max_width);
    let side_space = ((available - width) * 0.5).floor().max(0.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        if side_space > 0.0 {
            ui.add_space(side_space);
        }
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.x = content_spacing;
            ui.set_width(width);
            ui.set_max_width(width);
            add_contents(ui)
        })
        .inner
    })
    .inner
}

/// Only floating windows and popups cast a shadow.
fn soft_shadow(dark: bool) -> Shadow {
    Shadow {
        offset: [0, 2],
        blur: 12,
        spread: 0,
        color: Color32::from_black_alpha(if dark { 90 } else { 22 }),
    }
}

/// Right-click menus are pointer-only, so their rows stay at the denser macOS height.
pub fn compact_menu(ui: &mut Ui) {
    ui.spacing_mut().interact_size.y = 28.0;
}

/// Applies sizes and colours to the light and the dark style.
pub fn apply_style(ctx: &egui::Context) {
    ctx.all_styles_mut(|style| {
        set_sizes(style);
        let colors = palette(style.visuals.dark_mode);
        set_surfaces(&mut style.visuals, colors);
        set_controls(&mut style.visuals, colors);
    });
}

fn set_sizes(style: &mut egui::Style) {
    style.text_styles = [
        (TextStyle::Heading, FontId::proportional(20.0)),
        (TextStyle::Body, FontId::proportional(14.5)),
        (TextStyle::Button, FontId::proportional(13.5)),
        (TextStyle::Small, FontId::proportional(12.0)),
        (TextStyle::Monospace, FontId::monospace(13.0)),
    ]
    .into();
    style.spacing.button_padding = vec2(11.0, 5.0);
    style.spacing.item_spacing = vec2(8.0, 7.0);
    style.spacing.interact_size.y = TOUCH;
    style.spacing.window_margin = Margin::same(18);
    style.spacing.menu_margin = Margin::same(6);
}

fn set_surfaces(visuals: &mut egui::Visuals, colors: &Palette) {
    let shadow = soft_shadow(visuals.dark_mode);
    visuals.panel_fill = colors.background;
    visuals.window_fill = colors.surface;
    visuals.window_stroke = Stroke::new(1.0_f32, colors.separator);
    visuals.window_corner_radius = CARD_RADIUS.into();
    visuals.menu_corner_radius = CONTROL_RADIUS.into();
    visuals.window_shadow = shadow;
    visuals.popup_shadow = shadow;
    visuals.extreme_bg_color = colors.control;
    visuals.faint_bg_color = colors.subtle;
    visuals.code_bg_color = colors.subtle;
    visuals.hyperlink_color = colors.accent_text;
    visuals.error_fg_color = colors.error;
    visuals.warn_fg_color = colors.warning;
    visuals.selection.bg_fill = colors.text_selection;
    visuals.selection.stroke = Stroke::new(1.0_f32, colors.accent_text);
}

fn set_controls(visuals: &mut egui::Visuals, colors: &Palette) {
    visuals.widgets.noninteractive.fg_stroke.color = colors.text;
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, colors.separator);
    for widget in [
        &mut visuals.widgets.inactive,
        &mut visuals.widgets.hovered,
        &mut visuals.widgets.active,
        &mut visuals.widgets.open,
    ] {
        widget.corner_radius = CONTROL_RADIUS.into();
        widget.bg_stroke = Stroke::new(1.0_f32, colors.control_border);
        widget.fg_stroke = Stroke::new(1.0_f32, colors.text);
        widget.bg_fill = colors.control;
        widget.weak_bg_fill = colors.control;
        widget.expansion = 0.0;
    }
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, colors.accent_text);
    // egui draws a control with keyboard focus in its `active` style, so this is the focus ring.
    visuals.widgets.active.bg_stroke = Stroke::new(FOCUS_RING, colors.accent_text);
    for widget in [&mut visuals.widgets.hovered, &mut visuals.widgets.active] {
        widget.bg_fill = colors.hover;
        widget.weak_bg_fill = colors.hover;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contrast(text: Color32, surface: Color32) -> f32 {
        let luminance = |color: Color32| {
            let channel = |value: u8| {
                let value = f32::from(value) / 255.0;
                if value <= 0.03928 {
                    value / 12.92
                } else {
                    ((value + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * channel(color.r()) + 0.7152 * channel(color.g()) + 0.0722 * channel(color.b())
        };
        let (a, b) = (luminance(text), luminance(surface));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn text_colours_reach_normal_text_contrast_on_their_surfaces() {
        for colors in [&LIGHT, &DARK] {
            let surfaces = [
                colors.background,
                colors.surface,
                colors.subtle,
                colors.control,
                colors.hover,
            ];
            for surface in surfaces {
                assert!(contrast(colors.text, surface) >= 4.5);
                assert!(contrast(colors.secondary, surface) >= 4.5);
            }
            for surface in [colors.background, colors.surface, colors.subtle] {
                assert!(contrast(colors.accent_text, surface) >= 4.5);
                assert!(contrast(colors.error, surface) >= 4.5);
                assert!(contrast(colors.warning, surface) >= 4.5);
            }
            assert!(contrast(colors.secondary, colors.text_selection) >= 4.5);
            assert!(contrast(colors.text, colors.text_selection) >= 4.5);
        }
        assert!(contrast(ON_ACCENT, ACCENT) >= 4.5);
    }

    #[test]
    fn a_focused_control_gets_a_ring_that_shows_on_its_surface() {
        let ctx = egui::Context::default();
        apply_style(&ctx);
        for theme in [egui::Theme::Light, egui::Theme::Dark] {
            let style = ctx.style_of(theme);
            let colors = palette(style.visuals.dark_mode);
            let ring = style.visuals.widgets.active.bg_stroke;
            assert!(ring.width >= FOCUS_RING);
            for surface in [colors.background, colors.surface, colors.subtle] {
                assert!(contrast(ring.color, surface) >= 3.0);
            }
        }
    }

    #[test]
    fn tinted_surfaces_keep_their_text_readable() {
        for (dark, strength) in [(false, 0.11), (true, 0.16)] {
            let colors = palette(dark);
            let wash = |color: Color32| colors.surface.lerp_to_gamma(color, strength);
            assert!(contrast(colors.accent_text, wash(colors.accent_text)) >= 4.5);
            assert!(contrast(colors.error, wash(colors.error)) >= 4.5);
            assert!(contrast(colors.text, wash(colors.warning)) >= 4.5);
        }
    }
}

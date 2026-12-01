//! Shared window menus, fonts and template icon for the desktop tools.

use eframe::egui;
use tray_icon::menu::accelerator::{Accelerator, Code, Modifiers};
use tray_icon::menu::{Menu, MenuItem, PredefinedMenuItem, Submenu};
use tray_icon::Icon;

/// Replaces winit's default app menu, whose Quit ends the app without asking
/// about unsaved text. Our ⌘Q item is handled like the tray "結束".
pub fn make_app_menu(name: &str) -> (Option<Menu>, MenuItem) {
    let quit = MenuItem::new(
        format!("結束 {name}"),
        true,
        Some(Accelerator::new(Some(Modifiers::SUPER), Code::KeyQ)),
    );
    if !cfg!(target_os = "macos") {
        return (None, quit);
    }
    let app = Submenu::with_items(
        name,
        true,
        &[
            &PredefinedMenuItem::hide(None),
            &PredefinedMenuItem::hide_others(None),
            &PredefinedMenuItem::show_all(None),
            &PredefinedMenuItem::separator(),
            &quit,
        ],
    );
    let menu = Menu::new();
    match app.and_then(|app| menu.append(&app)) {
        Ok(()) => {
            #[cfg(target_os = "macos")]
            menu.init_for_nsapp();
            (Some(menu), quit)
        }
        Err(err) => {
            eprintln!("{name}: app menu not installed, ⌘Q will not ask about unsaved text: {err}");
            (None, quit)
        }
    }
}

pub fn install_cjk_fallback(ctx: &egui::Context) {
    let Some(bytes) = crate::platform::shared_cjk_font() else {
        return;
    };
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        "cjk".to_owned(),
        std::sync::Arc::new(egui::FontData::from_static(bytes)),
    );
    for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
        if let Some(list) = fonts.families.get_mut(&family) {
            list.push("cjk".to_owned());
        }
    }
    // Use locally installed macOS fonts; no system font is bundled or redistributed.
    for (name, bytes, family) in [
        (
            "macos-ui",
            crate::platform::shared_system_ui_font(),
            egui::FontFamily::Proportional,
        ),
        (
            "macos-mono",
            crate::platform::shared_system_mono_font(),
            egui::FontFamily::Monospace,
        ),
    ] {
        if let Some(bytes) = bytes {
            fonts.font_data.insert(
                name.into(),
                std::sync::Arc::new(egui::FontData::from_static(bytes)),
            );
            fonts
                .families
                .entry(family)
                .or_default()
                .insert(0, name.into());
        }
    }
    ctx.set_fonts(fonts);
}

pub fn make_icon() -> Icon {
    let size = 32u32;
    let mut pixels = vec![0u8; (size * size * 4) as usize];
    for row in 0..size {
        for column in 0..size {
            let edge = column == 9 || column == 22 || row == 7 || row == 25;
            let inside = (9..=22).contains(&column) && (7..=25).contains(&row);
            if inside && edge {
                let index = ((row * size + column) * 4) as usize;
                pixels[index + 3] = 255;
            }
        }
    }
    Icon::from_rgba(pixels, size, size).expect("icon")
}

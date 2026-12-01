#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use eframe::egui;
use note_sync::app_ui::{NoteSyncApp, SystemMenus};
use note_sync::config::AppConfig;
use note_sync::note_owner::{NoteHost, NoteOwner, Ownership};
use note_sync::scheduler::Scheduler;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use tray_icon::menu::{Menu, MenuItem, PredefinedMenuItem};
use tray_icon::TrayIconBuilder;
use note_sync::desktop_shell::{install_cjk_fallback, make_app_menu, make_icon};

fn main() -> eframe::Result {
    let app_error = |error: anyhow::Error| eframe::Error::AppCreation(error.into());
    let owner = match NoteOwner::acquire(NoteHost::Standalone).map_err(app_error)? {
        Ownership::Acquired(owner) => owner,
        Ownership::Busy(existing) => return existing.activate().map_err(app_error),
    };
    let config = Arc::new(Mutex::new(AppConfig::load().map_err(app_error)?));
    let dirty_editor = Arc::new(AtomicBool::new(false));
    let scheduler = Scheduler::start_owned(config.clone(), dirty_editor.clone(), owner);

    let tray_holder: Rc<RefCell<Option<tray_icon::TrayIcon>>> = Rc::new(RefCell::new(None));
    let tray_c = tray_holder.clone();

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1000.0, 680.0])
            .with_min_inner_size([640.0, 420.0])
            .with_title("Note Sync"),
        ..Default::default()
    };

    eframe::run_native(
        "note-sync",
        options,
        Box::new(move |cc| {
            let icon = make_icon();
            let menu = Menu::new();
            let backup_status = note_sync::tray_status::TrayStatus::default();
            let show_item = MenuItem::new("顯示視窗", true, None);
            let quit_item = MenuItem::new("結束", true, None);
            let _ = menu.append(&backup_status.item);
            let _ = menu.append(&PredefinedMenuItem::separator());
            let _ = menu.append(&show_item);
            let _ = menu.append(&PredefinedMenuItem::separator());
            let _ = menu.append(&quit_item);

            let tray = TrayIconBuilder::new()
                .with_menu(Box::new(menu))
                .with_tooltip("Note Sync")
                .with_icon(icon)
                .with_icon_as_template(true)
                .build()
                .ok();
            *tray_c.borrow_mut() = tray;

            install_cjk_fallback(&cc.egui_ctx);
            note_sync::theme::apply_style(&cc.egui_ctx);
            let (app_menu, app_quit) = make_app_menu("Note Sync");
            let quitting = Arc::new(AtomicBool::new(false));
            note_sync::window_life::install_menu_handler(
                cc.egui_ctx.clone(),
                show_item.id().clone(),
                vec![quit_item.id().clone(), app_quit.id().clone()],
                quitting.clone(),
            );
            let menus = SystemMenus {
                tray: tray_c.borrow_mut().take(),
                show_item,
                backup_status,
                quit_items: vec![quit_item, app_quit],
                app_menu,
                quitting,
            };
            let app = NoteSyncApp::new(config, dirty_editor, scheduler, menus);
            Ok(Box::new(app))
        }),
    )
}

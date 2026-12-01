#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use eframe::egui;
use note_sync::desktop_shell::{install_cjk_fallback, make_app_menu, make_icon};
use note_sync::harness_ui::HarnessApp;
use note_sync::{theme, window_life};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tray_icon::menu::{Menu, MenuItem};
use tray_icon::{TrayIcon, TrayIconBuilder};

const APP_NAME: &str = "Harness Desktop";

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(APP_NAME)
            .with_inner_size([1040.0, 720.0])
            .with_min_inner_size([740.0, 500.0]),
        ..Default::default()
    };
    eframe::run_native(
        APP_NAME,
        options,
        Box::new(|cc| Ok(Box::new(Window::new(cc)))),
    )
}

struct Window {
    app: HarnessApp,
    quit_requested: Arc<AtomicBool>,
    confirm_quit: bool,
    allow_quit: bool,
    _menu: Option<Menu>,
    tray: Option<TrayIcon>,
}

impl Window {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        install_cjk_fallback(&cc.egui_ctx);
        theme::apply_style(&cc.egui_ctx);
        let show = MenuItem::new("顯示 Harness Desktop", true, None);
        let quit = MenuItem::new("結束 Harness Desktop", true, None);
        let menu = Menu::new();
        let _ = menu.append_items(&[&show, &quit]);
        let tray = TrayIconBuilder::new()
            .with_tooltip(APP_NAME)
            .with_icon(make_icon())
            .with_icon_as_template(true)
            .with_menu(Box::new(menu))
            .build()
            .ok();
        let (app_menu, app_quit) = make_app_menu(APP_NAME);
        let quit_requested = Arc::new(AtomicBool::new(false));
        window_life::install_menu_handler(
            cc.egui_ctx.clone(),
            show.id().clone(),
            vec![quit.id().clone(), app_quit.id().clone()],
            quit_requested.clone(),
        );
        Self {
            app: HarnessApp::new(cc),
            quit_requested,
            confirm_quit: false,
            allow_quit: false,
            _menu: app_menu,
            tray,
        }
    }

    fn handle_close(&mut self, ctx: &egui::Context) {
        if !ctx.input(|i| i.viewport().close_requested()) || self.allow_quit {
            return;
        }
        let quitting = self.quit_requested.swap(false, Ordering::SeqCst) || self.tray.is_none();
        if quitting && !self.app.should_hold_window() {
            return;
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        if quitting {
            window_life::show_app(ctx);
            self.confirm_quit = true;
        } else {
            window_life::hide_app(ctx);
        }
    }

    fn quit_dialog(&mut self, ctx: &egui::Context) {
        if !self.confirm_quit {
            return;
        }
        egui::Modal::new("quit_harness".into()).show(ctx, |ui| {
            if self.app.busy() {
                ui.heading("操作進行中");
                ui.label("請等目前操作結束，再結束 Harness Desktop。");
            } else if self.app.should_hold_window() {
                ui.heading("捨棄尚未儲存的修改？");
            } else {
                ui.heading("結束 Harness Desktop？");
            }
            ui.horizontal(|ui| {
                if ui.button("留在程式中").clicked() {
                    self.confirm_quit = false;
                }
                if !self.app.busy() {
                    let label = if self.app.should_hold_window() {
                        "捨棄並結束"
                    } else {
                        "結束"
                    };
                    if ui.button(label).clicked() {
                        self.app.discard_draft();
                        self.allow_quit = true;
                        self.confirm_quit = false;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                }
            });
        });
    }
}

impl eframe::App for Window {
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.handle_close(ctx);
        self.app.update(ctx, frame);
        self.quit_dialog(ctx);
    }
}

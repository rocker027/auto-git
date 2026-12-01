#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(target_os = "macos")]
#[path = "harness-desktop/native_quit.rs"]
mod native_quit;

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
        Box::new(|cc| Ok(Box::new(Window::new(cc)?))),
    )
}

struct Window {
    app: HarnessApp,
    quit_requested: Arc<AtomicBool>,
    confirm_quit: bool,
    #[cfg(target_os = "macos")]
    _native_quit: native_quit::NativeQuit,
    _menu: Option<Menu>,
    tray: Option<TrayIcon>,
}

impl Window {
    fn new(cc: &eframe::CreationContext<'_>) -> anyhow::Result<Self> {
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
        #[cfg(target_os = "macos")]
        let native_quit =
            native_quit::NativeQuit::install(cc.egui_ctx.clone(), quit_requested.clone())?;
        Ok(Self {
            #[cfg(target_os = "macos")]
            _native_quit: native_quit,
            app: HarnessApp::new(cc),
            quit_requested,
            confirm_quit: false,
            _menu: app_menu,
            tray,
        })
    }

    fn quit_dialog(&mut self, ctx: &egui::Context) {
        if !self.confirm_quit {
            return;
        }
        egui::Modal::new("quit_harness".into()).show(ctx, |ui| {
            if self.app.exit_busy() {
                ctx.request_repaint_after(std::time::Duration::from_millis(250));
                ui.heading("操作進行中");
                ui.label("請等目前操作結束，再結束 Harness Desktop。");
            } else if self.app.should_hold_exit() {
                ui.heading("捨棄尚未儲存的修改？");
            } else {
                ui.heading("結束 Harness Desktop？");
            }
            ui.horizontal(|ui| {
                if ui.button("留在程式中").clicked() {
                    self.confirm_quit = false;
                }
                if !self.app.exit_busy() {
                    let label = if self.app.should_hold_exit() {
                        "捨棄並結束"
                    } else {
                        "結束"
                    };
                    if ui.button(label).clicked() {
                        self.app.discard_for_exit();
                        self.quit_requested.store(true, Ordering::SeqCst);
                        self.confirm_quit = false;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                }
            });
        });
    }
}

/// Return true when a quit request must wait for a draft or background job.
fn close_needs_confirmation(
    ctx: &egui::Context,
    quit_requested: &AtomicBool,
    has_tray: bool,
    hold: bool,
) -> bool {
    if !ctx.input(|i| i.viewport().close_requested()) {
        return false;
    }
    let quitting = quit_requested.swap(false, Ordering::SeqCst) || !has_tray;
    if quitting && !hold {
        return false;
    }
    ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
    if quitting {
        window_life::show_app(ctx);
    } else {
        window_life::hide_app(ctx);
    }
    quitting
}

impl eframe::App for Window {
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.app.update(ctx, frame);
        if ctx.input(|i| i.viewport().close_requested())
            && !self.app.save_note_before_leaving()
            && self.tray.is_some()
            && !self.quit_requested.load(Ordering::SeqCst)
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            return;
        }
        if close_needs_confirmation(
            ctx,
            &self.quit_requested,
            self.tray.is_some(),
            self.app.should_hold_exit(),
        ) {
            self.confirm_quit = true;
        }
        self.quit_dialog(ctx);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.app.finish_notes();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn close_events_hide_the_window_or_gate_quit_on_the_current_workspace_state() {
        for (quit, has_tray, hold, confirm, cancel) in [
            (false, true, true, false, true), // red button keeps the draft in memory
            (true, true, false, false, false), // clean explicit quit
            (true, true, true, true, true),   // dirty or busy after this frame's events
            (false, false, true, true, true), // no tray to bring a hidden window back
            (false, false, false, false, false),
        ] {
            let ctx = egui::Context::default();
            let requested = AtomicBool::new(quit);
            let mut input = egui::RawInput::default();
            input
                .viewports
                .get_mut(&egui::ViewportId::ROOT)
                .unwrap()
                .events
                .push(egui::ViewportEvent::Close);
            let frame = ctx.run(input, |ctx| {
                assert_eq!(
                    close_needs_confirmation(ctx, &requested, has_tray, hold),
                    confirm
                );
            });
            assert!(!requested.load(Ordering::SeqCst));
            assert_eq!(
                frame.viewport_output[&egui::ViewportId::ROOT]
                    .commands
                    .contains(&egui::ViewportCommand::CancelClose),
                cancel
            );
        }
    }
}

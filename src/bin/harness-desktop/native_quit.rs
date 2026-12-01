//! Route AppKit's Dock Quit through the same frame that handles menu Quit.

use anyhow::{ensure, Context, Result};
use eframe::egui;
use objc2::runtime::{AnyObject, ClassBuilder, Sel};
use objc2::{sel, MainThreadMarker};
use objc2_app_kit::{NSApplication, NSApplicationTerminateReply};
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

thread_local! {
    static REQUEST: RefCell<Option<(egui::Context, Arc<AtomicBool>)>> = const { RefCell::new(None) };
}

pub(super) struct NativeQuit;

impl NativeQuit {
    pub(super) fn install(ctx: egui::Context, quitting: Arc<AtomicBool>) -> Result<Self> {
        let main = MainThreadMarker::new().context("macOS 結束處理必須在主執行緒註冊")?;
        let app = NSApplication::sharedApplication(main);
        let delegate = app.delegate().context("找不到 macOS 應用程式代理")?;
        attach((*delegate).as_ref())?;
        REQUEST.with_borrow_mut(|request| *request = Some((ctx, quitting)));
        // AppKit caches the optional methods of its delegate. Re-register the same object.
        app.setDelegate(None);
        app.setDelegate(Some(&delegate));
        Ok(Self)
    }
}

impl Drop for NativeQuit {
    fn drop(&mut self) {
        REQUEST.with_borrow_mut(|request| *request = None);
    }
}

fn attach(delegate: &AnyObject) -> Result<()> {
    // winit 0.30.13 owns its delegate and checks its class when dispatching events.
    // Extend this one instance so all winit methods and its stored state stay intact.
    let original = delegate.class();
    let mut builder = ClassBuilder::new(c"HarnessDesktopQuitDelegate", original)
        .context("無法註冊 macOS 結束處理")?;
    ensure!(
        original
            .instance_method(sel!(applicationShouldTerminate:))
            .is_none(),
        "macOS 應用程式代理已註冊其他結束處理"
    );
    // SAFETY: The selector's documented signature returns NSApplicationTerminateReply
    // and takes one NSApplication object. The subclass adds no ivars or overrides.
    unsafe {
        builder.add_method(
            sel!(applicationShouldTerminate:),
            should_terminate as extern "C-unwind" fn(_, _, _) -> _,
        );
        let subclass = builder.register();
        let previous = AnyObject::set_class(delegate, subclass);
        assert_eq!(previous, original);
    }
    Ok(())
}

extern "C-unwind" fn should_terminate(
    _delegate: &AnyObject,
    _selector: Sel,
    sender: Option<&NSApplication>,
) -> NSApplicationTerminateReply {
    let Some((ctx, quitting)) = REQUEST.with_borrow(Clone::clone) else {
        return NSApplicationTerminateReply::TerminateNow;
    };
    quitting.store(true, Ordering::SeqCst);
    if sender.is_some_and(NSApplication::isHidden) {
        note_sync::window_life::show_app(&ctx);
    }
    ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Close);
    // Let AppKit leave its termination handler. winit dispatches frames in the
    // default run-loop mode, so waiting in AppKit's modal loop could stall confirmation.
    NSApplicationTerminateReply::TerminateCancel
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2::runtime::NSObject;
    use objc2::{msg_send, ClassType};

    #[test]
    fn native_selector_requests_a_guarded_close_and_preserves_the_original_delegate() {
        let delegate = NSObject::new();
        attach(delegate.as_super()).unwrap();
        assert_eq!(
            delegate.as_super().class().superclass(),
            Some(NSObject::class())
        );
        let ctx = egui::Context::default();
        let quitting = Arc::new(AtomicBool::new(false));
        REQUEST.with_borrow_mut(|request| *request = Some((ctx.clone(), quitting.clone())));
        let guard = NativeQuit;
        let request = || {
            // SAFETY: attach registered the typed selector above. A nil sender
            // exercises the event bridge without creating a GUI application.
            unsafe { msg_send![&*delegate, applicationShouldTerminate: None::<&NSApplication>] }
        };
        let reply: NSApplicationTerminateReply = request();
        assert_eq!(reply, NSApplicationTerminateReply::TerminateCancel);
        assert!(quitting.load(Ordering::SeqCst));
        let frame = ctx.run(Default::default(), |_| {});
        assert!(frame.viewport_output[&egui::ViewportId::ROOT]
            .commands
            .contains(&egui::ViewportCommand::Close));
        drop(guard);
        assert_eq!(request(), NSApplicationTerminateReply::TerminateNow);
    }
}

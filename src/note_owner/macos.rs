use super::{NoteHost, RunningOwner};
use anyhow::{ensure, Context, Result};
use directories::BaseDirs;
use objc2_app_kit::{NSApplicationActivationOptions, NSRunningApplication};
use objc2_foundation::{NSBundle, NSHomeDirectoryForUser, NSString, NSUserName, NSURL};
use std::{fs, os::unix::fs::MetadataExt, path::PathBuf};

const STANDALONE_BUNDLE: &str = "app.notesync.note-sync";

pub(super) fn legacy_owner() -> Result<Option<RunningOwner>> {
    // The backup worker is a Rust thread without an AppKit event-loop pool.
    objc2::rc::autoreleasepool(|_| find_legacy_owner())
}

fn find_legacy_owner() -> Result<Option<RunningOwner>> {
    let home = BaseDirs::new().context("找不到使用者家目錄")?;
    let login_home =
        NSHomeDirectoryForUser(Some(&NSUserName())).map(|p| PathBuf::from(p.to_string()));
    // Finder's older Note Sync uses the login user's home. An isolated HOME
    // (e.g. an independent profile or smoke test) has its own configuration.
    if let Some(login_home) = login_home {
        if fs::canonicalize(home.home_dir())? != fs::canonicalize(login_home)? {
            return Ok(None);
        }
    }
    let apps = NSRunningApplication::runningApplicationsWithBundleIdentifier(&NSString::from_str(
        STANDALONE_BUNDLE,
    ));
    for app in apps.iter() {
        let Ok(pid) = u32::try_from(app.processIdentifier()) else {
            continue;
        };
        if pid != std::process::id() && !app.isTerminated() && !participates_in_lock(&app) {
            return Ok(Some(RunningOwner {
                host: NoteHost::Standalone,
                pid,
            }));
        }
    }
    Ok(None)
}

fn participates_in_lock(app: &NSRunningApplication) -> bool {
    let Some(url) = app.bundleURL() else {
        return false;
    };
    let launched = app.launchDate().map(|time| time.timeIntervalSince1970());
    bundle_uses_lock(&url, launched)
}

fn bundle_uses_lock(url: &NSURL, launched: Option<f64>) -> bool {
    let protocol = NSBundle::bundleWithURL(url).and_then(|bundle| {
        bundle.objectForInfoDictionaryKey(&NSString::from_str("HarnessNotesOwnershipProtocol"))
    });
    if protocol.is_none() {
        return false;
    }
    // If the bundle was replaced while an old process was running, its new
    // Info.plist describes the next launch, not the code still in memory.
    let Some(bundle_path) = url.to_file_path() else {
        return false;
    };
    let Some(launched) = launched else {
        return false;
    };
    [bundle_path.clone(), bundle_path.join("Contents/Info.plist")]
        .iter()
        .all(|path| {
            fs::metadata(path).is_ok_and(|info| {
                let changed = info.ctime() as f64 + info.ctime_nsec() as f64 / 1e9;
                changed <= launched
            })
        })
}

pub(super) fn activate(owner: &RunningOwner) -> Result<()> {
    let pid = i32::try_from(owner.pid).context("無效的桌面程式識別碼")?;
    let app = NSRunningApplication::runningApplicationWithProcessIdentifier(pid)
        .with_context(|| format!("{} 已結束，請重新載入", owner.label()))?;
    let (bundle, executable) = match owner.host {
        NoteHost::Harness => ("app.harness.desktop", "harness-desktop"),
        NoteHost::Standalone => (STANDALONE_BUNDLE, "note_sync"),
    };
    let matches_host = match app.bundleIdentifier() {
        Some(id) => id.to_string() == bundle,
        None => app
            .executableURL()
            .and_then(|url| url.lastPathComponent())
            .is_some_and(|name| name.to_string() == executable),
    };
    ensure!(
        matches_host && !app.isTerminated(),
        "{} 已結束，請重新載入",
        owner.label()
    );
    app.unhide();
    #[allow(deprecated)]
    let options = NSApplicationActivationOptions::ActivateAllWindows
        | NSApplicationActivationOptions::ActivateIgnoringOtherApps;
    ensure!(
        app.activateWithOptions(options),
        "macOS 無法顯示執行中的 {}",
        owner.label()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "set NOTE_SYNC_PROBE_LEGACY=1 on a Mac running the legacy Note Sync bundle"]
    fn detect_running_legacy_bundle() {
        if std::env::var("NOTE_SYNC_PROBE_LEGACY").as_deref() != Ok("1") {
            return;
        }
        let owner = legacy_owner()
            .unwrap()
            .expect("no running legacy Note Sync");
        assert_eq!(owner.label(), "Note Sync");
        assert!(owner.pid > 0);
        println!("Busy({}), PID {}", owner.label(), owner.pid);
    }

    #[test]
    fn recognises_the_protocol_only_when_present_before_launch() {
        let root = tempfile::tempdir().unwrap();
        for (name, protocol) in [
            ("Legacy", ""),
            ("Current", "<key>HarnessNotesOwnershipProtocol</key><true/>"),
        ] {
            let bundle = root.path().join(format!("{name}.app"));
            let contents = bundle.join("Contents");
            fs::create_dir_all(&contents).unwrap();
            fs::write(
                contents.join("Info.plist"),
                format!(
                    r#"<?xml version="1.0"?><plist version="1.0"><dict>
                    <key>CFBundleIdentifier</key><string>test.note-owner.{name}</string>
                    <key>CFBundlePackageType</key><string>APPL</string>{protocol}</dict></plist>"#
                ),
            )
            .unwrap();
            let url = NSURL::from_directory_path(bundle).unwrap();
            assert_eq!(bundle_uses_lock(&url, Some(f64::MAX)), name == "Current");
            assert!(!bundle_uses_lock(&url, Some(1.0)));
            assert!(!bundle_uses_lock(&url, None));
        }
    }
}

//! Alert once per failing streak. Never pass paths or Git errors to the OS.
use super::*;
use std::collections::HashMap;
#[derive(Default)]
pub(super) struct Alerts {
    streaks: HashMap<PathBuf, u8>,
}
impl Alerts {
    pub fn record(&mut self, path: &Path, failed: bool, needs_action: bool) -> bool {
        if !failed {
            self.streaks.remove(path);
            return false;
        }
        let n = self.streaks.entry(path.to_owned()).or_default();
        if *n >= 2 {
            return false;
        }
        *n = if needs_action { 2 } else { *n + 1 };
        *n == 2
    }
    pub fn settle(
        &mut self,
        report: &BackupReport,
        active: &std::collections::HashSet<PathBuf>,
        attempted: &[PathBuf],
        enabled: bool,
    ) {
        let mut send = false;
        for path in attempted {
            if active.contains(path) {
                continue;
            }
            let local = report
                .folders
                .iter()
                .find(|(p, _)| p == path)
                .and_then(|(_, o)| crate::status::folder_problem(path, o));
            let push = report
                .pushes
                .iter()
                .find(|(p, _)| p == path)
                .and_then(|(_, o)| crate::push_status::push_problem(path, o));
            let action = push
                .as_ref()
                .is_some_and(|(_, detail)| detail.contains("備份範圍外"));
            send |= self.record(path, local.is_some() || push.is_some(), action);
        }
        if enabled && send {
            notify();
        }
    }
}
fn notify() {
    #[cfg(target_os = "macos")]
    std::thread::spawn(|| {
        let _ = std::process::Command::new("/usr/bin/osascript")
            .args(["-e", r#"display notification "備份持續失敗或需要確認。請開啟「備份」查看。" with title "Note Sync""#])
            .status();
    });
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn workbench_alerts_only_repeat_after_recovery() {
        let mut a = Alerts::default();
        let path = Path::new("test");
        assert!(!a.record(path, true, false));
        assert!(a.record(path, true, false));
        assert!(!a.record(path, true, true));
        assert!(!a.record(path, false, false));
        assert!(a.record(path, true, true));
    }
}

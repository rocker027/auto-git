use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};

#[derive(Default)]
pub(super) struct LibraryWatcher {
    watcher: Option<RecommendedWatcher>,
    roots: Vec<PathBuf>,
    changed: Arc<AtomicBool>,
    pending: Option<Instant>,
    pub fallback: bool,
}
impl LibraryWatcher {
    pub fn set_roots(&mut self, roots: &[PathBuf]) {
        if self.roots == roots && !self.fallback {
            return;
        }
        self.roots = roots.to_vec();
        self.fallback = false;
        self.watcher = None;
        if roots.is_empty() {
            return;
        }
        let changed = self.changed.clone();
        let watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
            if event.is_ok_and(|e| {
                e.kind.is_access()
                    || (!e.paths.is_empty()
                        && e.paths
                            .iter()
                            .all(|p| p.components().any(|c| c.as_os_str() == ".git")))
            }) {
                return;
            }
            changed.store(true, Ordering::Release);
        });
        match watcher {
            Ok(mut w) => {
                for root in roots {
                    if w.watch(root, RecursiveMode::Recursive).is_err() {
                        self.fallback = true
                    }
                }
                self.watcher = Some(w);
            }
            Err(_) => self.fallback = true,
        }
    }
    pub fn due(&mut self) -> bool {
        if self.changed.swap(false, Ordering::AcqRel) {
            self.pending.get_or_insert_with(Instant::now);
        }
        if self
            .pending
            .is_some_and(|t| t.elapsed() >= Duration::from_millis(350))
        {
            self.pending = None;
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn workbench_native_event_refreshes_and_coalesces_edits() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().canonicalize().unwrap();
        let mut watch = LibraryWatcher::default();
        watch.set_roots(std::slice::from_ref(&root));
        assert!(!watch.fallback);
        let file = root.join("created.md");
        let end = Instant::now() + Duration::from_secs(8);
        let mut writes = 0;
        while !watch.due() {
            assert!(Instant::now() < end, "未收到檔案事件");
            writes += 1;
            std::fs::write(&file, format!("{writes}")).unwrap();
            std::thread::sleep(Duration::from_millis(75));
        }
        assert!(writes > 1);
        assert!(!watch.due());
        watch.set_roots(&[root.join("missing")]);
        assert!(watch.fallback);
    }
}

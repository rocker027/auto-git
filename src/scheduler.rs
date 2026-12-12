use crate::config::AppConfig;
use crate::git_ops::{self, CommitOutcome};
use crate::git_push::{self, PushOutcome, PUSH_TIMEOUT};
use crate::note_owner::NoteOwner;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

/// What happened to one folder during a backup run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FolderBackup {
    Done(CommitOutcome),
    Missing,
    Failed(String),
}

/// What happened when one backed-up folder was pushed to its upstream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FolderPush {
    Done(PushOutcome),
    Failed(String),
}

/// Result of the latest backup run over every watched folder.
#[derive(Debug, Clone)]
pub struct BackupReport {
    pub versions: std::collections::HashMap<PathBuf, SystemTime>,
    /// A save after this moment may not be in the run's commits.
    pub started_at: SystemTime,
    pub finished_at: SystemTime,
    pub folders: Vec<(PathBuf, FolderBackup)>,
    /// Newest commit over every watched folder, from before or during this run.
    pub last_commit_at: Option<SystemTime>,
    /// Empty while auto push is off, and until this run's pushes have ended.
    pub pushes: Vec<(PathBuf, FolderPush)>,
}

#[derive(Default)]
struct SchedulerState {
    failed_targets: std::collections::HashMap<PathBuf, git_push::PushTarget>,
    retry_push: Option<(PathBuf, SystemTime)>,
    report: Option<BackupReport>,
    blocker: Option<String>,
    is_running: bool,
    is_pushing: bool,
}

/// What one run reads from the config.
struct RunSettings {
    notes_only: Vec<PathBuf>,
    shared_profile: bool,
    folders: Vec<PathBuf>,
    git: PathBuf,
    skip_if_staged: bool,
    auto_push: bool,
}

/// Background thread that commits every watched folder on an interval,
/// or right away when asked. It never runs while the editor has unsaved text.
pub struct Scheduler {
    shared_profile: bool,
    stop: Arc<AtomicBool>,
    pause: Arc<AtomicBool>,
    run_now: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
    state: Arc<Mutex<SchedulerState>>,
}

struct Shared {
    owner: Option<NoteOwner>,
    config: Arc<Mutex<AppConfig>>,
    dirty_editor: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    pause: Arc<AtomicBool>,
    run_now: Arc<AtomicBool>,
    state: Arc<Mutex<SchedulerState>>,
}

impl Scheduler {
    pub fn start(config: Arc<Mutex<AppConfig>>, dirty_editor: Arc<AtomicBool>) -> Self {
        Self::spawn(config, dirty_editor, None)
    }

    pub fn start_owned(
        config: Arc<Mutex<AppConfig>>,
        dirty_editor: Arc<AtomicBool>,
        owner: NoteOwner,
    ) -> Self {
        Self::spawn(config, dirty_editor, Some(owner))
    }

    fn spawn(
        config: Arc<Mutex<AppConfig>>,
        dirty_editor: Arc<AtomicBool>,
        owner: Option<NoteOwner>,
    ) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let pause = Arc::new(AtomicBool::new(false));
        let run_now = Arc::new(AtomicBool::new(false));
        let state = Arc::new(Mutex::new(SchedulerState::default()));
        let shared_profile = owner.is_some();
        let shared = Shared {
            owner,
            config,
            dirty_editor,
            stop: stop.clone(),
            pause: pause.clone(),
            run_now: run_now.clone(),
            state: state.clone(),
        };
        // The worker retains ownership until its final Git operation returns.
        let handle = thread::spawn(move || run_loop(shared));
        Self {
            shared_profile,
            stop,
            pause,
            run_now,
            handle: Some(handle),
            state,
        }
    }

    pub fn set_paused(&self, paused: bool) {
        self.pause.store(paused, Ordering::Relaxed);
    }

    pub fn is_paused(&self) -> bool {
        self.pause.load(Ordering::Relaxed)
    }

    /// Ask for a backup on the next loop turn, even while paused.
    pub fn request_now(&self) {
        self.run_now.store(true, Ordering::Relaxed);
    }

    /// Only a failed push in this exact report may be retried.
    pub(crate) fn retry_push(&self, folder: &Path, started_at: SystemTime) {
        if let Ok(mut state) = self.state.lock() {
            if !state.is_running && !state.is_pushing && state.retry_push.is_none() {
                state.retry_push = Some((folder.to_owned(), started_at));
            }
        }
    }

    pub fn is_running(&self) -> bool {
        self.state.lock().map(|s| s.is_running).unwrap_or(false)
    }

    /// True while commits are sent to the remote. The folders are no longer
    /// being read then, so saving a note is safe.
    pub fn is_pushing(&self) -> bool {
        self.state.lock().map(|s| s.is_pushing).unwrap_or(false)
    }

    pub fn last_report(&self) -> Option<BackupReport> {
        self.state.lock().ok().and_then(|s| s.report.clone())
    }

    pub fn backup_blocker(&self) -> Option<String> {
        self.state.lock().ok().and_then(|s| s.blocker.clone())
    }

    pub fn config_for_update(&self, current: &AppConfig) -> anyhow::Result<AppConfig> {
        if self.shared_profile {
            NoteOwner::check_legacy()?;
            AppConfig::load()
        } else {
            Ok(current.clone())
        }
    }

    pub fn stop(mut self) {
        self.shutdown();
    }

    pub fn shutdown(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for Scheduler {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn run_loop(shared: Shared) {
    let mut last_attempt: Option<Instant> = None;
    let mut retry_blocked = false;
    while !shared.stop.load(Ordering::Relaxed) {
        thread::sleep(Duration::from_millis(500));
        if shared.stop.load(Ordering::Relaxed) {
            break;
        }
        if shared.dirty_editor.load(Ordering::Relaxed) {
            continue;
        }
        let retry = shared
            .state
            .lock()
            .ok()
            .and_then(|mut st| st.retry_push.take());
        if let Some((folder, started_at)) = retry {
            retry_failed_push(&shared, folder, started_at);
            continue;
        }
        // swap, not load + store: a request that lands mid-run must survive for the next turn.
        let wanted_now = shared.run_now.swap(false, Ordering::Relaxed);
        if shared.pause.load(Ordering::Relaxed) && !wanted_now {
            continue;
        }
        let Ok(mut config) = shared.config.lock() else {
            break;
        };
        let interval = if retry_blocked {
            Duration::from_secs(5)
        } else {
            config.check_interval()
        };
        if !wanted_now && last_attempt.is_some_and(|last| last.elapsed() < interval) {
            continue;
        }
        if shared.owner.is_some() {
            // An older standalone app may have opened or changed settings between runs.
            match NoteOwner::check_legacy().and_then(|()| AppConfig::load()) {
                Ok(latest) => *config = latest,
                Err(err) => {
                    last_attempt = Some(Instant::now());
                    retry_blocked = true;
                    if let Ok(mut state) = shared.state.lock() {
                        state.blocker = Some(format!("{err:#}"));
                    }
                    continue;
                }
            }
        }
        let settings = RunSettings {
            shared_profile: shared.owner.is_some(),
            folders: config.folders.clone(),
            notes_only: config.notes_only.clone(),
            git: config.git_path.clone(),
            skip_if_staged: config.skip_if_staged,
            auto_push: config.auto_push,
        };
        drop(config);
        if shared.stop.load(Ordering::Relaxed) || shared.dirty_editor.load(Ordering::Relaxed) {
            shared.run_now.fetch_or(wanted_now, Ordering::Relaxed);
            continue;
        }
        last_attempt = Some(Instant::now());
        retry_blocked = false;
        run_backup(&shared.state, &settings, &|folder| {
            (shared.owner.is_none() || NoteOwner::check_legacy().is_ok())
                && is_push_wanted(&shared.config, folder)
        });
    }
}

fn retry_failed_push(shared: &Shared, folder: PathBuf, started_at: SystemTime) {
    let Ok(config) = shared.config.lock() else {
        return;
    };
    if !config.auto_push || !config.folders.contains(&folder) {
        return;
    }
    let git = config.git_path.clone();
    drop(config);
    let expected = {
        let Ok(mut state) = shared.state.lock() else {
            return;
        };
        let Some(report) = state.report.as_ref() else {
            return;
        };
        if state.blocker.is_some()
            || report.started_at != started_at
            || !report
                .pushes
                .iter()
                .any(|(p, r)| p == &folder && matches!(r, FolderPush::Failed(_)))
        {
            return;
        }
        state.is_pushing = true;
        state.failed_targets.get(&folder).cloned()
    };
    let result = git_push::guarded_push(&git, &folder, PUSH_TIMEOUT, |target| {
        let path = &folder;
        expected.as_ref() == Some(target)
            && !shared.stop.load(Ordering::Relaxed)
            && (shared.owner.is_none()
                || (NoteOwner::check_legacy().is_ok()
                    && AppConfig::load().is_ok_and(|cfg| {
                        cfg.git_path == git && cfg.auto_push && cfg.folders.contains(&folder)
                    })))
            && matches!(git_ops::outer_repo_root(&git, path), Ok(None))
            && matches!(git_ops::is_busy_state(&git, path), Ok(None))
            && git_ops::status_porcelain(&git, path)
                .is_ok_and(|lines| !git_ops::has_staged_changes(&lines))
            && is_push_wanted(&shared.config, path)
    });
    if let Ok(mut state) = shared.state.lock() {
        state.is_pushing = false;
        if let Some(report) = state.report.as_mut() {
            if let Some((_, push)) = report.pushes.iter_mut().find(|(p, _)| p == &folder) {
                *push = match result {
                    Ok(outcome) => FolderPush::Done(outcome),
                    Err(error) => FolderPush::Failed(format!("{error:#}")),
                };
            }
        }
    }
}

/// Asked again before each folder: auto push may have been turned off, or the
/// folder removed, while an earlier folder was being pushed.
fn is_push_wanted(config: &Mutex<AppConfig>, folder: &Path) -> bool {
    config
        .lock()
        .map(|cfg| cfg.auto_push && cfg.folders.iter().any(|watched| watched == folder))
        .unwrap_or(false)
}

/// Commits first and publishes that result, then pushes. The push can take
/// long, and a note may be saved again while it runs.
fn run_backup(
    state: &Mutex<SchedulerState>,
    settings: &RunSettings,
    is_push_wanted: &dyn Fn(&Path) -> bool,
) {
    set_running(state, true);
    let report = scoped_backups(
        &settings.git,
        &settings.folders,
        settings.skip_if_staged,
        &settings.notes_only,
        || {
            if settings.shared_profile {
                NoteOwner::check_legacy()?;
            }
            Ok(())
        },
    );
    let to_push = if settings.auto_push {
        pushable_folders(&report)
    } else {
        Vec::new()
    };
    if let Ok(mut st) = state.lock() {
        st.failed_targets.clear();
        st.report = Some(report);
        st.is_running = false;
        st.is_pushing = !to_push.is_empty();
    }
    if to_push.is_empty() {
        return;
    }
    let mut failed_targets = std::collections::HashMap::new();
    let pushes = push_and_track(
        &settings.git,
        &to_push,
        PUSH_TIMEOUT,
        is_push_wanted,
        &mut failed_targets,
    );
    if let Ok(mut st) = state.lock() {
        st.failed_targets = failed_targets;
        if let Some(report) = st.report.as_mut() {
            report.pushes = pushes;
        }
        st.is_pushing = false;
    }
}

fn set_running(state: &Mutex<SchedulerState>, running: bool) {
    if let Ok(mut st) = state.lock() {
        st.blocker = None;
        st.is_running = running;
    }
}

pub fn back_up_folders(git: &Path, folders: &[PathBuf], skip_if_staged: bool) -> BackupReport {
    checked_backups(git, folders, skip_if_staged, || Ok(()))
}

fn checked_backups(
    git: &Path,
    folders: &[PathBuf],
    skip_if_staged: bool,
    can_commit: impl FnMut() -> anyhow::Result<()>,
) -> BackupReport {
    scoped_backups(git, folders, skip_if_staged, &[], can_commit)
}

fn scoped_backups(
    git: &Path,
    folders: &[PathBuf],
    skip_if_staged: bool,
    notes_only: &[PathBuf],
    mut can_commit: impl FnMut() -> anyhow::Result<()>,
) -> BackupReport {
    let started_at = SystemTime::now();
    let results: Vec<(PathBuf, FolderBackup)> = folders
        .iter()
        .map(|folder| {
            let result = match can_commit() {
                Ok(()) => back_up_folder(git, folder, skip_if_staged, notes_only.contains(folder)),
                Err(error) => FolderBackup::Failed(format!("{error:#}")),
            };
            (folder.clone(), result)
        })
        .collect();
    let versions: std::collections::HashMap<_, _> = results
        .iter()
        // A folder inside another repo would report that repo's commits.
        .filter(|(_, result)| {
            matches!(result, FolderBackup::Done(outcome)
                if !matches!(outcome, CommitOutcome::SkippedNotRepoRoot(_)))
        })
        .filter_map(|(folder, _)| {
            git_ops::last_commit_time(git, folder).map(|at| (folder.clone(), at))
        })
        .collect();
    let last_commit_at = versions.values().copied().max();
    BackupReport {
        versions,
        started_at,
        finished_at: SystemTime::now(),
        folders: results,
        last_commit_at,
        pushes: Vec::new(),
    }
}

/// Folders whose backup ended cleanly. A folder that was skipped or failed is
/// in a state the user is still working on, so nothing is sent from it.
pub fn pushable_folders(report: &BackupReport) -> Vec<PathBuf> {
    report
        .folders
        .iter()
        .filter(|(_, result)| {
            matches!(
                result,
                FolderBackup::Done(
                    CommitOutcome::Committed { .. } | CommitOutcome::SkippedNoChanges
                )
            )
        })
        .map(|(folder, _)| folder.clone())
        .collect()
}

pub fn push_folders(
    git: &Path,
    folders: &[PathBuf],
    timeout: Duration,
    is_push_wanted: &dyn Fn(&Path) -> bool,
) -> Vec<(PathBuf, FolderPush)> {
    push_and_track(
        git,
        folders,
        timeout,
        is_push_wanted,
        &mut Default::default(),
    )
}

fn push_and_track(
    git: &Path,
    folders: &[PathBuf],
    timeout: Duration,
    is_push_wanted: &dyn Fn(&Path) -> bool,
    failed_targets: &mut std::collections::HashMap<PathBuf, git_push::PushTarget>,
) -> Vec<(PathBuf, FolderPush)> {
    folders
        .iter()
        .filter(|folder| is_push_wanted(folder))
        .map(|folder| {
            let mut attempted = None;
            let pushed = match git_push::guarded_push(git, folder, timeout, |target| {
                attempted = Some(target.clone());
                true
            }) {
                Ok(outcome) => FolderPush::Done(outcome),
                Err(err) => {
                    if let Some(target) = attempted {
                        failed_targets.insert(folder.clone(), target);
                    }
                    FolderPush::Failed(format!("{err:#}"))
                }
            };
            (folder.clone(), pushed)
        })
        .collect()
}

fn back_up_folder(
    git: &Path,
    folder: &Path,
    skip_if_staged: bool,
    notes_only: bool,
) -> FolderBackup {
    if !folder.exists() {
        return FolderBackup::Missing;
    }
    match git_ops::auto_commit_scoped(git, folder, skip_if_staged, notes_only) {
        Ok(outcome) => FolderBackup::Done(outcome),
        Err(err) => FolderBackup::Failed(format!("{err:#}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::status::{backup_status, BackupState, Tone};
    use std::fs;
    use tempfile::tempdir;

    fn git(repo: &Path, args: &[&str]) {
        let out = git_ops::run_git(Path::new("git"), repo, args).unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn new_repo(dir: &Path) {
        git(dir, &["init"]);
        git(dir, &["config", "user.email", "test@example.com"]);
        git(dir, &["config", "user.name", "Test"]);
    }

    fn status_text(report: &BackupReport) -> (Tone, String) {
        let state = BackupState {
            report: Some(report),
            is_running: false,
            is_pushing: false,
            is_paused: false,
            editor_dirty: false,
            last_saved_at: None,
        };
        let line = backup_status(&state, SystemTime::now());
        (line.tone, line.text)
    }

    #[test]
    fn backup_run_to_status_line() {
        let dir = tempdir().unwrap();
        let notes = dir.path().join("notes");
        fs::create_dir(&notes).unwrap();
        new_repo(&notes);
        fs::write(notes.join("a.md"), "# a\n").unwrap();

        let report = back_up_folders(Path::new("git"), std::slice::from_ref(&notes), true);
        assert!(report.last_commit_at.is_some());
        assert!(report.started_at <= report.finished_at);
        assert_eq!(
            status_text(&report),
            (Tone::Good, "✓ 已備份 · 剛剛".to_string())
        );

        let inner = notes.join("inner");
        fs::create_dir(&inner).unwrap();
        fs::write(inner.join("b.md"), "# b\n").unwrap();
        let report = back_up_folders(Path::new("git"), &[inner], true);
        assert_eq!(
            report.last_commit_at, None,
            "skipped folders add no version time"
        );
        assert_eq!(
            status_text(&report),
            (
                Tone::Problem,
                "⚠ 「inner」在另一個 Git 專案裡，先不備份".to_string()
            )
        );
    }

    #[test]
    fn a_legacy_app_starting_between_folders_leaves_the_next_folder_untouched() {
        let temp = tempdir().unwrap();
        let folders = [temp.path().join("one"), temp.path().join("two")];
        for folder in &folders {
            fs::create_dir(folder).unwrap();
            new_repo(folder);
            fs::write(folder.join("note.md"), "pending").unwrap();
        }
        let mut checked = 0;
        let report = checked_backups(Path::new("git"), &folders, true, || {
            checked += 1;
            anyhow::ensure!(checked == 1, "舊版正在執行");
            Ok(())
        });
        assert!(matches!(
            report.folders[0].1,
            FolderBackup::Done(CommitOutcome::Committed { .. })
        ));
        assert!(matches!(
            &report.folders[1].1, FolderBackup::Failed(message) if message == "舊版正在執行"
        ));
        let status =
            git_ops::run_git(Path::new("git"), &folders[1], &["status", "--porcelain"]).unwrap();
        assert!(status.status.success());
        assert_eq!(String::from_utf8_lossy(&status.stdout).trim(), "?? note.md");
    }

    /// A bare remote and a repo that tracks it, with one pushed commit.
    fn repo_with_remote(dir: &Path) -> (PathBuf, PathBuf) {
        let remote = dir.join("remote.git");
        fs::create_dir(&remote).unwrap();
        git(&remote, &["init", "--bare", "-b", "main"]);
        let notes = dir.join("notes");
        fs::create_dir(&notes).unwrap();
        git(&notes, &["init", "-b", "main"]);
        git(&notes, &["config", "user.email", "test@example.com"]);
        git(&notes, &["config", "user.name", "Test"]);
        git(
            &notes,
            &["remote", "add", "origin", remote.to_str().unwrap()],
        );
        fs::write(notes.join("first.md"), "1\n").unwrap();
        git(&notes, &["add", "-A"]);
        git(&notes, &["commit", "-m", "first"]);
        git(&notes, &["push", "-u", "origin", "main"]);
        (remote, notes)
    }

    fn head(repo: &Path, rev: &str) -> String {
        let out = git_ops::run_git(Path::new("git"), repo, &["rev-parse", rev]).unwrap();
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn settings(folders: Vec<PathBuf>, auto_push: bool) -> RunSettings {
        RunSettings {
            shared_profile: false,
            notes_only: Vec::new(),
            folders,
            git: PathBuf::from("git"),
            skip_if_staged: true,
            auto_push,
        }
    }

    fn report_after_run(settings: &RunSettings) -> BackupReport {
        let state = Mutex::new(SchedulerState::default());
        run_backup(&state, settings, &|_| true);
        let st = state.lock().unwrap();
        assert!(!st.is_running && !st.is_pushing, "the run has ended");
        st.report.clone().unwrap()
    }

    #[test]
    fn nothing_is_pushed_while_auto_push_is_off() {
        let dir = tempdir().unwrap();
        let (remote, notes) = repo_with_remote(dir.path());
        let remote_head = head(&remote, "main");
        fs::write(notes.join("a.md"), "# a\n").unwrap();

        let report = report_after_run(&settings(vec![notes.clone()], false));
        assert!(matches!(
            report.folders[0].1,
            FolderBackup::Done(CommitOutcome::Committed { .. })
        ));
        assert!(report.pushes.is_empty());
        assert_eq!(
            head(&remote, "main"),
            remote_head,
            "the remote did not move"
        );
        assert_ne!(head(&notes, "HEAD"), remote_head, "the commit stays local");
    }

    #[test]
    fn auto_push_sends_the_new_commit_after_the_backup() {
        let dir = tempdir().unwrap();
        let (remote, notes) = repo_with_remote(dir.path());
        fs::write(notes.join("a.md"), "# a\n").unwrap();

        let report = report_after_run(&settings(vec![notes.clone()], true));
        assert_eq!(
            report.pushes,
            vec![(
                notes.clone(),
                FolderPush::Done(PushOutcome::Pushed { commits: 1 })
            )]
        );
        assert_eq!(head(&remote, "main"), head(&notes, "HEAD"));
        assert_eq!(
            status_text(&report),
            (Tone::Good, "✓ 已備份並推送 · 剛剛".to_string())
        );
    }

    #[test]
    fn retry_only_pushes_the_failed_version_without_committing_new_files() {
        let dir = tempdir().unwrap();
        let (remote, notes) = repo_with_remote(dir.path());
        let gone = dir.path().join("gone.git");
        fs::rename(&remote, &gone).unwrap();
        fs::write(notes.join("updated.md"), "value").unwrap();
        fs::write(notes.join("private.txt"), "stay local").unwrap();
        let config = Arc::new(Mutex::new(AppConfig {
            folders: vec![notes.clone()],
            notes_only: vec![notes.clone()],
            auto_push: true,
            ..Default::default()
        }));
        let dirty = Arc::new(AtomicBool::new(true));
        let scheduler = Scheduler::start(config.clone(), dirty.clone());
        scheduler.set_paused(true);
        scheduler.request_now();
        dirty.store(false, Ordering::Relaxed);
        let wait = |success: bool| {
            let start = Instant::now();
            loop {
                if let Some(report) = scheduler.last_report() {
                    if report
                        .pushes
                        .first()
                        .is_some_and(|(_, push)| matches!(push, FolderPush::Done(_)) == success)
                    {
                        return report.started_at;
                    }
                }
                assert!(start.elapsed() < Duration::from_secs(8));
                thread::sleep(Duration::from_millis(25));
            }
        };
        let run = wait(false);
        let tip = head(&notes, "HEAD");
        fs::rename(&gone, &remote).unwrap();
        fs::write(notes.join("later.md"), "pending").unwrap();
        scheduler.retry_push(&notes, run);
        assert_eq!(wait(true), run);
        assert_eq!(head(&remote, "main"), tip);
        let status = git_ops::status_porcelain(Path::new("git"), &notes).unwrap();
        assert_eq!(status, ["?? later.md", "?? private.txt"]);
        scheduler.stop();
    }

    #[test]
    fn failed_push_is_a_problem_but_the_commit_is_kept() {
        let dir = tempdir().unwrap();
        let (remote, notes) = repo_with_remote(dir.path());
        fs::rename(&remote, dir.path().join("gone.git")).unwrap();
        fs::write(notes.join("a.md"), "# a\n").unwrap();

        let report = report_after_run(&settings(vec![notes.clone()], true));
        assert!(matches!(
            report.folders[0].1,
            FolderBackup::Done(CommitOutcome::Committed { .. })
        ));
        assert!(
            matches!(report.pushes[0].1, FolderPush::Failed(_)),
            "{:?}",
            report.pushes
        );
        assert_eq!(status_text(&report).0, Tone::Problem);
    }

    #[test]
    fn notes_can_be_saved_while_the_push_runs() {
        let dir = tempdir().unwrap();
        let (remote, notes) = repo_with_remote(dir.path());
        fs::write(notes.join("a.md"), "# a\n").unwrap();
        let state = Mutex::new(SchedulerState::default());
        let seen = Mutex::new(Vec::new());
        // Called in the push phase, right before the folder is pushed.
        run_backup(&state, &settings(vec![notes.clone()], true), &|_| {
            let st = state.lock().unwrap();
            let committed = st.report.as_ref().is_some_and(|r| r.pushes.is_empty());
            seen.lock()
                .unwrap()
                .push((st.is_running, st.is_pushing, committed));
            true
        });
        assert_eq!(*seen.lock().unwrap(), vec![(false, true, true)]);
        assert_eq!(head(&remote, "main"), head(&notes, "HEAD"));
    }

    #[test]
    fn turning_auto_push_off_stops_the_folders_not_yet_pushed() {
        let dir = tempdir().unwrap();
        let (remote, notes) = repo_with_remote(dir.path());
        let remote_head = head(&remote, "main");
        fs::write(notes.join("a.md"), "# a\n").unwrap();
        let state = Mutex::new(SchedulerState::default());
        run_backup(&state, &settings(vec![notes.clone()], true), &|_| false);
        let st = state.lock().unwrap();
        assert!(!st.is_pushing);
        assert!(st.report.as_ref().unwrap().pushes.is_empty());
        assert_eq!(
            head(&remote, "main"),
            remote_head,
            "the remote did not move"
        );
    }

    #[test]
    fn push_follows_the_live_config() {
        let folder = PathBuf::from("/notes");
        let mut cfg = AppConfig::default();
        cfg.folders.push(folder.clone());
        let config = Mutex::new(cfg);
        assert!(!is_push_wanted(&config, &folder), "off by default");
        config.lock().unwrap().auto_push = true;
        assert!(is_push_wanted(&config, &folder));
        assert!(!is_push_wanted(&config, Path::new("/removed")));
    }

    #[test]
    fn only_cleanly_backed_up_folders_are_pushable() {
        let now = SystemTime::now();
        let committed = CommitOutcome::Committed {
            files: 1,
            message: "update 1 files".into(),
        };
        let report = BackupReport {
            versions: Default::default(),
            started_at: now,
            finished_at: now,
            folders: vec![
                (PathBuf::from("/committed"), FolderBackup::Done(committed)),
                (
                    PathBuf::from("/clean"),
                    FolderBackup::Done(CommitOutcome::SkippedNoChanges),
                ),
                (
                    PathBuf::from("/staged"),
                    FolderBackup::Done(CommitOutcome::SkippedStagedPresent),
                ),
                (
                    PathBuf::from("/merging"),
                    FolderBackup::Done(CommitOutcome::SkippedBusyState("MERGE_HEAD".into())),
                ),
                (
                    PathBuf::from("/inner"),
                    FolderBackup::Done(CommitOutcome::SkippedNotRepoRoot(PathBuf::from("/"))),
                ),
                (PathBuf::from("/gone"), FolderBackup::Missing),
                (
                    PathBuf::from("/broken"),
                    FolderBackup::Failed("git commit failed".into()),
                ),
            ],
            last_commit_at: None,
            pushes: Vec::new(),
        };
        assert_eq!(
            pushable_folders(&report),
            vec![PathBuf::from("/committed"), PathBuf::from("/clean")]
        );
    }

    #[test]
    fn skipped_and_missing_folders_are_never_pushed() {
        let dir = tempdir().unwrap();
        let (remote, notes) = repo_with_remote(dir.path());
        let remote_head = head(&remote, "main");
        fs::write(notes.join("staged.md"), "x\n").unwrap();
        git(&notes, &["add", "staged.md"]);
        let inner = notes.join("inner");
        fs::create_dir(&inner).unwrap();

        let folders = vec![notes, inner, PathBuf::from("/no/such/folder")];
        let report = report_after_run(&settings(folders, true));
        assert_eq!(
            report.folders[0].1,
            FolderBackup::Done(CommitOutcome::SkippedStagedPresent)
        );
        assert!(report.pushes.is_empty(), "{:?}", report.pushes);
        assert_eq!(head(&remote, "main"), remote_head);
    }

    #[test]
    fn missing_folder_is_reported() {
        let report = back_up_folders(Path::new("git"), &[PathBuf::from("/no/such/folder")], true);
        assert_eq!(report.folders[0].1, FolderBackup::Missing);
    }
}

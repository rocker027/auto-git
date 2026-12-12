mod alerts;
mod dispatch;
use crate::config::AppConfig;
use crate::git_ops::{self, CommitOutcome};
use crate::git_push::{self, PushOutcome, PUSH_TIMEOUT};
use crate::note_owner::NoteOwner;
use dispatch::{live_push, merge_reports, run_loop};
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
    /// The start of the latest local pass for each root, including retained results.
    pub checked_at: std::collections::HashMap<PathBuf, SystemTime>,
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

impl BackupReport {
    pub fn checked(&self, root: &Path) -> SystemTime {
        self.checked_at
            .get(root)
            .copied()
            .unwrap_or(self.started_at)
    }
    pub(crate) fn has_pending_save(
        &self,
        saved: &std::collections::HashMap<PathBuf, SystemTime>,
    ) -> bool {
        self.folders
            .iter()
            .any(|(root, _)| saved.get(root).is_some_and(|t| *t >= self.checked(root)))
    }
}

#[derive(Default)]
struct SchedulerState {
    failed_targets: std::collections::HashMap<PathBuf, git_push::PushTarget>,
    retry_push: Option<(PathBuf, SystemTime, Option<git_push::PushTarget>)>,
    dirty_path: Option<PathBuf>,
    pushing: std::collections::HashSet<PathBuf>,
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

    pub(crate) fn uses_profile(&self) -> bool {
        self.shared_profile
    }
    pub(crate) fn dirty_path(&self, path: Option<PathBuf>) {
        self.state.lock().unwrap().dirty_path = path;
    }
    pub(crate) fn failed_target(&self, path: &Path) -> Option<git_push::PushTarget> {
        self.state.lock().ok()?.failed_targets.get(path).cloned()
    }
    pub(crate) fn approve_push(
        &self,
        folder: &Path,
        started_at: SystemTime,
        reviewed: git_push::PushTarget,
    ) {
        if let Ok(mut st) = self.state.lock() {
            if !st.is_running
                && !st.is_pushing
                && st.retry_push.is_none()
                && st.failed_targets.get(folder) == Some(&reviewed)
            {
                st.retry_push = Some((folder.to_owned(), started_at, Some(reviewed)));
            }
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
                state.retry_push = Some((folder.to_owned(), started_at, None));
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

fn retry_failed_push(
    shared: &Shared,
    folder: PathBuf,
    started_at: SystemTime,
    approved: Option<git_push::PushTarget>,
) {
    let Ok(config) = shared.config.lock() else {
        return;
    };
    let scoped = config.notes_only.contains(&folder);
    if !config.may_push(&folder) {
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
            || report.checked(&folder) != started_at
            || !report
                .pushes
                .iter()
                .any(|(p, r)| p == &folder && matches!(r, FolderPush::Failed(_)))
        {
            return;
        }
        state.pushing.insert(folder.clone());
        state.is_pushing = true;
        state.failed_targets.get(&folder).cloned()
    };
    let result = git_push::guarded_push(&git, &folder, PUSH_TIMEOUT, |target| {
        let path = &folder;
        expected.as_ref() == Some(target)
            && (!scoped || target.outside.is_empty() || approved.as_ref() == Some(target))
            && live_push(shared, path, &git, scoped)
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
        state.pushing.remove(&folder);
        state.is_pushing = !state.pushing.is_empty();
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
        .map(|cfg| cfg.may_push(folder))
        .unwrap_or(false)
}

/// Commits first and publishes that result, then pushes. The push can take
/// long, and a note may be saved again while it runs.
#[cfg(test)]
fn run_backup(
    state: &Mutex<SchedulerState>,
    settings: &RunSettings,
    is_push_wanted: &dyn Fn(&Path) -> bool,
) {
    let to_push = begin_backup(state, settings, &settings.folders);
    let mut failed = Default::default();
    let pushes = push_and_track(
        &settings.git,
        &to_push,
        PUSH_TIMEOUT,
        is_push_wanted,
        &mut failed,
        &settings.notes_only,
        &|_| true,
    );
    finish_push(state, pushes, failed, &to_push);
}

fn begin_backup(
    state: &Mutex<SchedulerState>,
    settings: &RunSettings,
    roots: &[PathBuf],
) -> Vec<PathBuf> {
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
        st.failed_targets
            .retain(|p, _| roots.contains(p) && !settings.folders.contains(p));
        st.report = Some(merge_reports(report, st.report.take(), roots));
        st.is_running = false;
        st.pushing.extend(to_push.iter().cloned());
        st.is_pushing = !st.pushing.is_empty();
    }
    to_push
}

fn finish_push(
    state: &Mutex<SchedulerState>,
    pushes: Vec<(PathBuf, FolderPush)>,
    failed: std::collections::HashMap<PathBuf, git_push::PushTarget>,
    done: &[PathBuf],
) {
    if let Ok(mut st) = state.lock() {
        st.failed_targets.extend(failed);
        if let Some(report) = st.report.as_mut() {
            report.pushes.retain(|(p, _)| !done.contains(p));
            report.pushes.extend(pushes);
        }
        st.pushing.retain(|p| !done.contains(p));
        st.is_pushing = !st.pushing.is_empty();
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
        checked_at: folders
            .iter()
            .map(|root| (root.clone(), started_at))
            .collect(),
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
        &[],
        &|_| true,
    )
}

fn push_and_track(
    git: &Path,
    folders: &[PathBuf],
    timeout: Duration,
    is_push_wanted: &dyn Fn(&Path) -> bool,
    failed_targets: &mut std::collections::HashMap<PathBuf, git_push::PushTarget>,
    scoped: &[PathBuf],
    still_wanted: &dyn Fn(&Path) -> bool,
) -> Vec<(PathBuf, FolderPush)> {
    folders
        .iter()
        .filter(|folder| is_push_wanted(folder))
        .map(|folder| {
            let mut attempted = None;
            let pushed = match git_push::guarded_push(git, folder, timeout, |target| {
                attempted = Some(target.clone());
                (!scoped.contains(folder) || target.outside.is_empty()) && still_wanted(folder)
            }) {
                Ok(outcome) => FolderPush::Done(outcome),
                Err(err) => {
                    if let Some(target) = attempted {
                        let needs_review = scoped.contains(folder) && !target.outside.is_empty();
                        failed_targets.insert(folder.clone(), target);
                        if needs_review {
                            return (
                                folder.clone(),
                                FolderPush::Failed(
                                    "待傳歷史含備份範圍外檔案，請檢視後再決定是否推送。".into(),
                                ),
                            );
                        }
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
    fn workbench_scoped_push_does_not_leak_transient_paths() {
        let dir = tempdir().unwrap();
        let (remote, notes) = repo_with_remote(dir.path());
        let before = head(&remote, "main");
        fs::write(notes.join("private.txt"), "fixture").unwrap();
        git(&notes, &["add", "-A"]);
        git(&notes, &["commit", "-m", "intermediate"]);
        git(&notes, &["rm", "private.txt"]);
        git(&notes, &["commit", "-m", "remove"]);
        fs::write(notes.join("safe.md"), "ok").unwrap();
        let mut run = settings(vec![notes.clone()], true);
        run.notes_only.push(notes.clone());
        let report = report_after_run(&run);
        assert_eq!(head(&remote, "main"), before);
        assert!(matches!(report.pushes[0].1, FolderPush::Failed(_)));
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
            checked_at: Default::default(),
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
    #[test]
    fn workbench_slow_push_and_dirty_editor_leave_other_roots_available() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempdir().unwrap();
        let (remote, a) = repo_with_remote(dir.path());
        let b = dir.path().join("independent");
        fs::create_dir(&b).unwrap();
        new_repo(&b);
        let hook = remote.join("hooks/pre-receive");
        fs::write(&hook,"#!/bin/sh\ntouch slow-started\nfor i in 1 2 3 4 5 6; do test -e allow-exit && exit 0; sleep 1; done\n").unwrap();
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
        git(&remote, &["config", "core.hooksPath", "hooks"]);
        let cfg = Arc::new(Mutex::new(AppConfig {
            folders: vec![a.clone(), b.clone()],
            auto_push: true,
            ..Default::default()
        }));
        let dirty = Arc::new(AtomicBool::new(true));
        let scheduler = Scheduler::start(cfg, dirty.clone());
        scheduler.dirty_path(Some(a.join("first.md")));
        fs::write(a.join("first.md"), "editing").unwrap();
        fs::write(b.join("b.md"), "first").unwrap();
        let until = |test: &dyn Fn() -> bool| {
            let start = Instant::now();
            while !test() {
                assert!(start.elapsed() < Duration::from_secs(5));
                thread::sleep(Duration::from_millis(30));
            }
        };
        until(&|| {
            scheduler
                .last_report()
                .is_some_and(|r| r.versions.contains_key(&b))
        });
        assert_eq!(head(&a, "HEAD"), head(&remote, "main"));
        dirty.store(false, Ordering::Release);
        scheduler.request_now();
        until(&|| remote.join("slow-started").exists());
        let old = head(&b, "HEAD");
        fs::write(b.join("b.md"), "second").unwrap();
        scheduler.request_now();
        until(&|| head(&b, "HEAD") != old);
        assert_ne!(head(&a, "HEAD"), head(&remote, "main"));
        fs::write(remote.join("allow-exit"), "ok").unwrap();
        scheduler.stop();
        assert_eq!(head(&a, "HEAD"), head(&remote, "main"));
    }

    #[test]
    fn workbench_retry_disabled_then_confirm_exact_history() {
        let dir = tempdir().unwrap();
        let (remote, root) = repo_with_remote(dir.path());
        let before = head(&remote, "main");
        fs::write(root.join("other.txt"), "not a note").unwrap();
        git(&root, &["add", "-A"]);
        git(&root, &["commit", "-m", "local"]);
        let cfg = Arc::new(Mutex::new(AppConfig {
            folders: vec![root.clone()],
            notes_only: vec![root.clone()],
            auto_push: true,
            ..Default::default()
        }));
        let scheduler = Scheduler::start(cfg.clone(), Arc::new(AtomicBool::new(false)));
        let start = Instant::now();
        while scheduler.failed_target(&root).is_none() {
            assert!(start.elapsed() < Duration::from_secs(6));
            thread::sleep(Duration::from_millis(30));
        }
        let at = scheduler.last_report().unwrap().started_at;
        let target = scheduler.failed_target(&root).unwrap();
        scheduler.retry_push(&root, at);
        thread::sleep(Duration::from_millis(850));
        assert_eq!(head(&remote, "main"), before);
        cfg.lock().unwrap().auto_push = false;
        scheduler.approve_push(&root, at, target.clone());
        thread::sleep(Duration::from_millis(850));
        assert_eq!(head(&remote, "main"), before);
        cfg.lock().unwrap().auto_push = true;
        scheduler.approve_push(&root, at, target);
        while head(&remote, "main") == before {
            assert!(start.elapsed() < Duration::from_secs(10));
            thread::sleep(Duration::from_millis(50));
        }
        scheduler.stop();
        assert_eq!(head(&remote, "main"), head(&root, "HEAD"));
    }

    #[test]
    fn workbench_other_root_pass_never_clears_a_pending_save() {
        let root = tempfile::tempdir().unwrap();
        let a = root.path().join("a");
        let b = root.path().join("b");
        let roots = [a.clone(), b.clone()];
        let git = Path::new("git");
        let first = back_up_folders(git, &roots, true);
        let old = first.checked(&a);
        let latest = old + Duration::from_secs(60);
        let mut second = back_up_folders(git, std::slice::from_ref(&b), true);
        second.checked_at.insert(b.clone(), latest);
        let combined = merge_reports(second, Some(first), &roots);
        assert_eq!(combined.checked(&a), old);
        assert_eq!(combined.checked(&b), latest);
        let saved = old + Duration::from_secs(30);
        assert!(combined.has_pending_save(&[(a, saved)].into()));
        assert!(!combined.has_pending_save(&[(b, saved)].into()));
    }

    #[test]
    fn workbench_dirty_nested_note_defers_both_owners() {
        let d = tempdir().unwrap();
        let root = d.path().join("notes");
        let nested = root.join("sub");
        let other = d.path().join("notes2");
        for path in [&root, &nested, &other] {
            fs::create_dir(path).unwrap();
            new_repo(path);
            fs::write(path.join("edit.md"), "on disk").unwrap();
        }
        let cfg = Arc::new(Mutex::new(AppConfig {
            folders: vec![root.clone(), nested.clone(), other.clone()],
            ..Default::default()
        }));
        let scheduler = Scheduler::start(cfg, Arc::new(AtomicBool::new(true)));
        scheduler.dirty_path(Some(nested.join("edit.md")));
        let start = Instant::now();
        while scheduler.last_report().is_none() && start.elapsed() < Duration::from_secs(8) {
            thread::sleep(Duration::from_millis(50));
        }
        let report = scheduler.last_report().unwrap();
        scheduler.stop();
        assert_eq!(report.folders.len(), 1);
        assert_eq!(report.folders[0].0, other);
        assert!(report.versions.contains_key(&other));
        for path in [&root, &nested] {
            assert!(!git_ops::status_porcelain(Path::new("git"), path)
                .unwrap()
                .is_empty());
        }
    }

    #[test]
    fn workbench_independent_roots() {
        let d = tempdir().unwrap();
        let a = d.path().join("a");
        let b = d.path().join("b");
        for path in [&a, &b] {
            fs::create_dir(path).unwrap();
            new_repo(path);
            fs::write(path.join("edit.md"), "ok").unwrap();
        }
        let mut raw = serde_json::to_value(AppConfig::default()).unwrap();
        raw["folders"] = serde_json::json!([a, b]);
        raw["policies"] = serde_json::json!([{"folder":a,"paused":true}]);
        let cfg = Arc::new(Mutex::new(serde_json::from_value(raw).unwrap()));
        let scheduler = Scheduler::start(cfg, Arc::new(AtomicBool::new(false)));
        let start = Instant::now();
        while scheduler.last_report().is_none() && start.elapsed() < Duration::from_secs(6) {
            thread::sleep(Duration::from_millis(50))
        }
        scheduler.stop();
        assert!(!git_ops::status_porcelain(Path::new("git"), &a)
            .unwrap()
            .is_empty());
        assert!(git_ops::status_porcelain(Path::new("git"), &b)
            .unwrap()
            .is_empty());
    }
}

//! Serial local commits, with remote I/O kept off the scheduling thread.
use super::*;
use std::collections::{HashMap, HashSet};

fn eligible(shared: &Shared, cfg: &AppConfig, root: &Path) -> bool {
    if !shared.dirty_editor.load(Ordering::Acquire) {
        return true;
    }
    let Ok(state) = shared.state.lock() else {
        return false;
    };
    let Some(path) = &state.dirty_path else {
        return false;
    };
    // A linked file outside all watched folders has no safe owner.
    cfg.folders.iter().any(|f| path.starts_with(f)) && !path.starts_with(root)
}

pub(super) fn run_loop(shared: Shared) {
    let shared = Arc::new(shared);
    let mut attempted = HashMap::<PathBuf, Instant>::new();
    let mut workers = HashMap::<PathBuf, JoinHandle<()>>::new();
    let mut last_reload = None::<Instant>;
    let mut alerts = alerts::Alerts::default();
    let mut pending_alerts = HashSet::<PathBuf>::new();
    while !shared.stop.load(Ordering::Acquire) {
        thread::sleep(Duration::from_millis(500));
        if shared.stop.load(Ordering::Acquire) {
            break;
        }
        workers.retain(|_, w| !w.is_finished());
        let settled: Vec<_> = pending_alerts
            .iter()
            .filter(|p| !workers.contains_key(*p))
            .cloned()
            .collect();
        if !settled.is_empty() {
            let enabled = shared.config.lock().is_ok_and(|cfg| cfg.notify_failures);
            let state = shared.state.lock().unwrap();
            if let Some(report) = &state.report {
                alerts.settle(report, &state.pushing, &settled, enabled);
            }
            pending_alerts.retain(|p| workers.contains_key(p));
        }
        let retry = shared
            .state
            .lock()
            .ok()
            .and_then(|mut s| s.retry_push.take());
        if let Some((folder, at, approved)) = retry {
            if !workers.contains_key(&folder) {
                pending_alerts.insert(folder.clone());
                let owner = shared.clone();
                workers.insert(
                    folder.clone(),
                    thread::spawn(move || retry_failed_push(&owner, folder, at, approved)),
                );
            }
        }
        let manual = shared.run_now.swap(false, Ordering::AcqRel);
        if !manual && shared.pause.load(Ordering::Acquire) {
            continue;
        }
        let Ok(mut cfg) = shared.config.lock() else {
            break;
        };
        if shared.owner.is_some()
            && (manual || last_reload.is_none_or(|t| t.elapsed() >= Duration::from_secs(5)))
        {
            last_reload = Some(Instant::now());
            match NoteOwner::check_legacy().and_then(|()| AppConfig::load()) {
                Ok(fresh) => {
                    *cfg = fresh;
                    shared.state.lock().unwrap().blocker = None;
                }
                Err(e) => {
                    shared.state.lock().unwrap().blocker = Some(format!("{e:#}"));
                    continue;
                }
            }
        }
        if shared.state.lock().unwrap().blocker.is_some() {
            continue;
        }
        attempted.retain(|f, _| cfg.folders.contains(f));
        let due: Vec<_> = cfg
            .folders
            .iter()
            .filter(|f| {
                !workers.contains_key(*f)
                    && eligible(&shared, &cfg, f)
                    && (manual
                        || (!cfg.policy(f).paused
                            && attempted
                                .get(*f)
                                .is_none_or(|at| at.elapsed() >= cfg.interval(f))))
            })
            .cloned()
            .collect();
        if due.is_empty() {
            if manual && shared.dirty_editor.load(Ordering::Acquire) {
                shared.run_now.store(true, Ordering::Release)
            }
            continue;
        }
        let settings = RunSettings {
            shared_profile: shared.owner.is_some(),
            folders: due,
            notes_only: cfg.notes_only.clone(),
            git: cfg.git_path.clone(),
            skip_if_staged: cfg.skip_if_staged,
            auto_push: cfg.auto_push,
        };
        let snapshot = cfg.clone();
        drop(cfg);
        let mut settings = settings;
        settings.folders.retain(|f| eligible(&shared, &snapshot, f));
        if settings.folders.is_empty() {
            continue;
        }
        for folder in &settings.folders {
            attempted.insert(folder.clone(), Instant::now());
        }
        let to_push = begin_backup(&shared.state, &settings, &snapshot.folders);
        pending_alerts.extend(settings.folders.iter().cloned());
        for folder in to_push {
            if !snapshot.may_push(&folder) {
                continue;
            }
            let owner = shared.clone();
            let git = settings.git.clone();
            let scoped = settings.notes_only.contains(&folder);
            workers.insert(
                folder.clone(),
                thread::spawn(move || {
                    let wanted = |path: &Path| live_push(&owner, path, &git, scoped);
                    let mut failed = HashMap::new();
                    let results = push_and_track(
                        &git,
                        std::slice::from_ref(&folder),
                        PUSH_TIMEOUT,
                        &wanted,
                        &mut failed,
                        if scoped {
                            std::slice::from_ref(&folder)
                        } else {
                            &[]
                        },
                        &wanted,
                    );
                    finish_push(&owner.state, results, failed, std::slice::from_ref(&folder));
                }),
            );
        }
        let mut state = shared.state.lock().unwrap();
        state.pushing.retain(|f| workers.contains_key(f));
        state.is_pushing = !state.pushing.is_empty();
    }
    for (_, worker) in workers {
        let _ = worker.join();
    }
}

pub(super) fn live_push(shared: &Shared, path: &Path, git: &Path, scoped: bool) -> bool {
    let matches = |cfg: &AppConfig| {
        cfg.git_path == git
            && cfg.may_push(path)
            && cfg.notes_only.iter().any(|p| p == path) == scoped
    };
    !shared.stop.load(Ordering::Acquire)
        && shared
            .config
            .lock()
            .is_ok_and(|cfg| matches(&cfg) && eligible(shared, &cfg, path))
        && (shared.owner.is_none()
            || (NoteOwner::check_legacy().is_ok()
                && AppConfig::load().is_ok_and(|cfg| matches(&cfg))))
}

/// Keep the last known result of roots that are not due in this batch.
pub(super) fn merge_reports(
    mut next: BackupReport,
    prev: Option<BackupReport>,
    roots: &[PathBuf],
) -> BackupReport {
    if let Some(mut prior) = prev {
        let changed: HashSet<_> = next.folders.iter().map(|(p, _)| p.clone()).collect();
        let retain = |p: &PathBuf| roots.contains(p) && !changed.contains(p);
        prior.folders.retain(|(p, _)| retain(p));
        prior.pushes.retain(|(p, _)| retain(p));
        prior.versions.retain(|p, _| retain(p));
        prior.checked_at.retain(|p, _| retain(p));
        next.checked_at.extend(prior.checked_at);
        next.folders.extend(prior.folders);
        next.pushes.extend(prior.pushes);
        next.versions.extend(prior.versions);
        next.last_commit_at = next.versions.values().copied().max();
        next.folders
            .sort_by_key(|(p, _)| roots.iter().position(|root| root == p));
    }
    next
}

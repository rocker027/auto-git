use super::*;
use std::io::{BufRead, BufReader, Read};
use std::process::{Child, Command, Stdio};

#[test]
fn running_legacy_app_prevents_scheduler_until_it_exits() {
    let profile = tempfile::tempdir().unwrap();
    let old = RunningOwner {
        host: NoteHost::Standalone,
        pid: 12,
    };
    let result =
        NoteOwner::acquire_in(profile.path(), NoteHost::Harness, || Ok(Some(old))).unwrap();
    assert!(
        matches!(result, Ownership::Busy(other) if other.pid == 12 && other.label() == "Note Sync")
    );
    assert!(matches!(
        NoteOwner::acquire_in(profile.path(), NoteHost::Harness, || Ok(None)).unwrap(),
        Ownership::Acquired(_)
    ));
}

// Each child signals its result and holds any ownership until its stdin closes.
const CHILD_HOST: &str = "NOTE_SYNC_TEST_CHILD_HOST";

#[test]
fn scheduler_owner_child() {
    let Ok(host) = std::env::var(CHILD_HOST) else {
        return;
    };
    let host = match host.as_str() {
        "standalone" => NoteHost::Standalone,
        "harness" => NoteHost::Harness,
        "backup" => return verify_owned_backup(),
        _ => panic!("unknown child host"),
    };
    let mut input = std::io::stdin().lock();
    input.read_exact(&mut [0]).unwrap();
    let ownership = NoteOwner::acquire(host).unwrap();
    let result = match &ownership {
        Ownership::Acquired(_) => "acquired",
        Ownership::Busy(other) => other.label(),
    };
    println!("\nOWNER_RESULT={result}");
    std::io::stdout().flush().unwrap();
    input.read_to_end(&mut Vec::new()).unwrap();
    drop(ownership);
}

fn child_command(home: &Path, role: &str) -> Command {
    let mut child = Command::new(std::env::current_exe().unwrap());
    child
        .args([
            "--exact",
            "note_owner::tests::scheduler_owner_child",
            "--nocapture",
        ])
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env(CHILD_HOST, role)
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join("config"));
    child
}

#[cfg(unix)]
#[test]
fn concurrent_apps_elect_one_scheduler_and_can_recover_after_exit() {
    let home = tempfile::tempdir().unwrap();
    let spawn = |role: &str| {
        child_command(home.path(), role)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap()
    };
    fn result(child: &mut Child) -> String {
        BufReader::new(child.stdout.as_mut().unwrap())
            .lines()
            .map(|line| line.unwrap())
            .find_map(|line| line.strip_prefix("OWNER_RESULT=").map(str::to_owned))
            .expect("child exited without publishing scheduler ownership")
    }
    let mut harness = spawn("harness");
    let mut standalone = spawn("standalone");
    harness.stdin.as_mut().unwrap().write_all(b"x").unwrap();
    standalone.stdin.as_mut().unwrap().write_all(b"x").unwrap();
    let held_by = (result(&mut harness), result(&mut standalone));
    let (owner, other) = match (held_by.0.as_str(), held_by.1.as_str()) {
        ("acquired", "Harness Desktop") => (&mut harness, &mut standalone),
        ("Note Sync", "acquired") => (&mut standalone, &mut harness),
        _ => panic!("expected one scheduler for the shared profile: {held_by:?}"),
    };
    other.stdin.take();
    assert!(other.wait().unwrap().success());
    owner.kill().unwrap();
    owner.wait().unwrap();

    let mut restarted = spawn("harness");
    restarted.stdin.as_mut().unwrap().write_all(b"x").unwrap();
    assert_eq!(result(&mut restarted), "acquired");
    restarted.stdin.take();
    assert!(restarted.wait().unwrap().success());
}

#[cfg(unix)]
#[test]
fn owned_scheduler_commits_saved_profile_and_releases_ownership() {
    let home = tempfile::tempdir().unwrap();
    let result = child_command(home.path(), "backup")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "Notes Test")
        .env("GIT_AUTHOR_EMAIL", "notes@example.test")
        .env("GIT_COMMITTER_NAME", "Notes Test")
        .env("GIT_COMMITTER_EMAIL", "notes@example.test")
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
}

fn verify_owned_backup() {
    use crate::git_ops::{run_git, CommitOutcome};
    use crate::scheduler::{FolderBackup, Scheduler};
    use std::sync::{atomic::AtomicBool, Arc, Mutex};

    let home = std::path::PathBuf::from(std::env::var_os("HOME").unwrap());
    assert!(AppConfig::config_path().unwrap().starts_with(&home));
    let Ownership::Acquired(owner) = NoteOwner::acquire(NoteHost::Harness).unwrap() else {
        panic!("fresh profile already owned");
    };
    let repo = home.join("notes");
    fs::create_dir(&repo).unwrap();
    fs::write(repo.join("review.md"), "# Review\n").unwrap();
    let mut saved = AppConfig::default();
    saved.add_folder(repo.clone());
    saved.save().unwrap();
    // Start with stale in-memory settings. Only reading the saved profile can
    // cause the first scheduled run to pick up the Markdown file.
    let mut scheduler = Scheduler::start_owned(
        Arc::new(Mutex::new(AppConfig::default())),
        Arc::new(AtomicBool::new(false)),
        owner,
    );
    assert!(matches!(
        NoteOwner::acquire(NoteHost::Standalone).unwrap(),
        Ownership::Busy(_)
    ));
    let report = wait_for("initial backup", || scheduler.last_report());
    assert!(
        matches!(
            report.folders.as_slice(),
            [(
                _,
                FolderBackup::Done(CommitOutcome::Committed { files: 1, .. })
            )]
        ),
        "{report:?}"
    );
    let committed = run_git(Path::new("git"), &repo, &["show", "HEAD:review.md"]).unwrap();
    assert!(committed.status.success());
    assert_eq!(committed.stdout, b"# Review\n");
    verify_manual_recovery(&scheduler, &repo, &saved);
    scheduler.shutdown();
    assert!(matches!(
        NoteOwner::acquire(NoteHost::Standalone).unwrap(),
        Ownership::Acquired(_)
    ));
}

fn verify_manual_recovery(scheduler: &crate::scheduler::Scheduler, repo: &Path, saved: &AppConfig) {
    use crate::git_ops::run_git;

    scheduler.set_paused(true);
    let config_path = AppConfig::config_path().unwrap();
    fs::write(&config_path, "{invalid").unwrap();
    fs::write(repo.join("review.md"), "# Revised review\n").unwrap();
    scheduler.request_now();
    let blocker = wait_for("invalid config error", || scheduler.backup_blocker());
    assert!(blocker.contains("parse config.json"), "{blocker}");
    assert!(scheduler.is_paused());
    assert_eq!(fs::read(&config_path).unwrap(), b"{invalid");
    let show_review = || {
        let committed = run_git(Path::new("git"), repo, &["show", "HEAD:review.md"]).unwrap();
        assert!(committed.status.success());
        committed.stdout
    };
    assert_eq!(show_review(), b"# Review\n");

    let previous = scheduler.last_report().unwrap().finished_at;
    saved.save().unwrap();
    scheduler.request_now();
    wait_for("manual backup after repair", || {
        scheduler
            .last_report()
            .filter(|report| report.finished_at != previous)
    });
    assert_eq!(show_review(), b"# Revised review\n");
    assert!(scheduler.is_paused());
    assert!(scheduler.backup_blocker().is_none());
}

fn wait_for<T>(what: &str, mut result: impl FnMut() -> Option<T>) -> T {
    use std::time::{Duration, Instant};

    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if let Some(value) = result() {
            return value;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(30));
    }
}

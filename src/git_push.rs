//! Pushes a folder's current branch to the upstream it already has.
//! It never forces, pulls, adds a remote or sets an upstream.

use crate::git_ops::run_git;
use anyhow::{bail, Context, Result};
use std::io::Read;
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

/// Long enough for a first push of notes with images, short enough that a
/// stalled connection does not hold the next backup for long.
pub const PUSH_TIMEOUT: Duration = Duration::from_secs(120);
/// Marks a push that was stopped at the deadline; the status line looks for it.
/// Git, ssh and curl say "timed out", so this must not.
pub const TIMED_OUT: &str = "push deadline reached";

const POLL_EVERY: Duration = Duration::from_millis(100);
const STDERR_WAIT: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PushOutcome {
    Pushed {
        commits: usize,
    },
    UpToDate,
    /// Nothing to push to: no remote, a detached HEAD, or a branch that only
    /// tracks another local branch.
    NoUpstream,
}

#[derive(Clone, PartialEq, Eq)]
struct Upstream {
    /// Full ref of the local branch, like `refs/heads/main`.
    branch: String,
    remote: String,
    /// Full ref on the remote, like `refs/heads/main`.
    remote_ref: String,
}

/// Kept in memory only. Remote URLs can contain credentials; never log this value.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct PushTarget {
    upstream: Upstream,
    tip: String,
    destinations: Vec<u8>,
    base: Option<String>,
    pub(crate) commits: usize,
    pub(crate) paths: Vec<String>,
    pub(crate) outside: Vec<String>,
}

/// Pushes only when the current branch is ahead of its upstream, so a push
/// that failed (offline, rejected) is tried again on the next backup.
pub fn auto_push(git: &Path, repo: &Path, timeout: Duration) -> Result<PushOutcome> {
    guarded_push(git, repo, timeout, |_| true)
}

pub(crate) fn guarded_push(
    git: &Path,
    repo: &Path,
    timeout: Duration,
    approve: impl FnOnce(&PushTarget) -> bool,
) -> Result<PushOutcome> {
    let Some(target) = preview(git, repo)? else {
        return Ok(PushOutcome::NoUpstream);
    };
    if !approve(&target) || resolve(git, repo)?.as_ref() != Some(&target.binding()) {
        bail!("本機版本、上游或推送設定已變更。請重新備份。");
    }
    if target.commits == 0 {
        return Ok(PushOutcome::UpToDate);
    }
    push(git, repo, &target, timeout)?;
    Ok(PushOutcome::Pushed {
        commits: target.commits,
    })
}

#[derive(PartialEq, Eq)]
struct Binding {
    upstream: Upstream,
    tip: String,
    destinations: Vec<u8>,
    base: Option<String>,
}
impl PushTarget {
    fn binding(&self) -> Binding {
        Binding {
            upstream: self.upstream.clone(),
            tip: self.tip.clone(),
            destinations: self.destinations.clone(),
            base: self.base.clone(),
        }
    }
    pub(crate) fn label(&self) -> String {
        // A remote alias can stay the same when the destination changes. Never
        // put URL credentials, query values or a full local path on screen.
        let url = String::from_utf8_lossy(&self.destinations);
        let url = url.trim_end().split(['?', '#']).next().unwrap_or_default();
        let site = if let Some((_, rest)) = url.split_once("://") {
            rest.split('/')
                .next()
                .unwrap_or_default()
                .rsplit('@')
                .next()
                .unwrap_or_default()
        } else if let Some((host, _)) = url.split_once(':') {
            host.rsplit('@').next().unwrap_or_default()
        } else {
            ""
        };
        let site = if site.is_empty() {
            "本機路徑"
        } else {
            site
        };
        format!(
            "{}/{} · {:.10} · {}（目的地 {:.10}）",
            self.upstream.remote,
            self.upstream.remote_ref.trim_start_matches("refs/heads/"),
            self.tip,
            site,
            crate::safe_files::digest(&self.destinations)
        )
    }
    pub(crate) fn initial(&self) -> bool {
        self.base.is_none()
    }
}

fn resolve(git: &Path, repo: &Path) -> Result<Option<Binding>> {
    let Some(upstream) = upstream_of_head(git, repo)? else {
        return Ok(None);
    };
    let tip = run_git(git, repo, &["rev-parse", "--verify", &upstream.branch])?;
    let urls = run_git(
        git,
        repo,
        &[
            "remote",
            "get-url",
            "--push",
            "--all",
            "--",
            &upstream.remote,
        ],
    )?;
    if !tip.status.success() || !urls.status.success() || urls.stdout.is_empty() {
        bail!("無法確認目前版本或推送目的地，請檢查遠端設定。")
    }
    let url = urls.stdout.strip_suffix(b"\n").unwrap_or(&urls.stdout);
    if url.is_empty() || url.iter().any(|b| matches!(b, b'\n' | b'\r' | 0)) {
        bail!("此遠端設定多個推送目的地，請在 Git 逐一確認。")
    }
    let fetch = run_git(git, repo, &["remote", "get-url", "--", &upstream.remote])?;
    let tracking = run_git(git, repo, &["rev-parse", "--verify", "-q", "@{u}"])?;
    // A separate push destination may not have received the fetch history.
    let base = if !fetch.status.success() || fetch.stdout != urls.stdout {
        None
    } else if tracking.status.success() {
        Some(String::from_utf8(tracking.stdout)?.trim().to_owned())
    } else if tracking.status.code() == Some(1) {
        None
    } else {
        bail!("無法確認上游版本")
    };
    Ok(Some(Binding {
        upstream,
        tip: String::from_utf8(tip.stdout)?.trim().to_owned(),
        destinations: urls.stdout,
        base,
    }))
}

/// Inspect every parent, including merged branches and files deleted before HEAD.
pub(crate) fn preview(git: &Path, repo: &Path) -> Result<Option<PushTarget>> {
    let Some(Binding {
        upstream,
        tip,
        destinations,
        base,
    }) = resolve(git, repo)?
    else {
        return Ok(None);
    };
    let range = base
        .as_ref()
        .map_or_else(|| tip.clone(), |base| format!("{base}..{tip}"));
    let count = run_git(
        git,
        repo,
        &["--no-replace-objects", "rev-list", "--count", &range, "--"],
    )?;
    if !count.status.success() {
        bail!("無法計算待傳版本")
    }
    let commits = String::from_utf8(count.stdout)?.trim().parse::<usize>()?;
    let mut paths = std::collections::BTreeSet::new();
    let mut outside = std::collections::BTreeSet::new();
    if commits > 0 {
        let shallow = run_git(git, repo, &["rev-parse", "--is-shallow-repository"])?;
        if !shallow.status.success() || shallow.stdout != b"false\n" {
            bail!("歷史不完整，請先補齊 Git 歷史再推送。")
        }
        let log = run_git(
            git,
            repo,
            &[
                "--no-replace-objects",
                "log",
                "--root",
                "--full-history",
                "-m",
                "--no-renames",
                "--no-ext-diff",
                "--no-textconv",
                "--format=",
                "--name-only",
                "-z",
                &range,
                "--",
            ],
        )?;
        if !log.status.success() {
            bail!("無法檢查待傳歷史，已停止推送。")
        }
        for (display, scoped) in outgoing_paths(&log.stdout)? {
            if !scoped {
                outside.insert(display.clone());
            }
            paths.insert(display);
        }
    }
    Ok(Some(PushTarget {
        upstream,
        tip,
        destinations,
        base,
        commits,
        paths: paths.into_iter().collect(),
        outside: outside.into_iter().collect(),
    }))
}

fn outgoing_paths(bytes: &[u8]) -> Result<std::collections::BTreeMap<String, bool>> {
    let mut result = std::collections::BTreeMap::new();
    for raw in bytes.split(|b| *b == 0).filter(|p| !p.is_empty()) {
        let name = std::str::from_utf8(raw).context("有無法辨識的檔名，請在 Git 確認")?;
        let display = name.chars().flat_map(char::escape_debug).collect();
        result.insert(display, crate::git_ops::is_note_asset(Path::new(name)));
    }
    Ok(result)
}

fn upstream_of_head(git: &Path, repo: &Path) -> Result<Option<Upstream>> {
    let head = run_git(git, repo, &["symbolic-ref", "-q", "HEAD"])?;
    if !head.status.success() {
        return Ok(None);
    }
    let branch = String::from_utf8_lossy(&head.stdout).trim().to_string();
    let format = "--format=%(upstream:remotename)%09%(upstream:remoteref)";
    let out = run_git(git, repo, &["for-each-ref", format, &branch])?;
    if !out.status.success() {
        bail!(
            "git for-each-ref failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let Some((remote, remote_ref)) = text.lines().next().and_then(|l| l.split_once('\t')) else {
        return Ok(None);
    };
    // "." is this repo itself: the branch only tracks another local branch.
    if remote.is_empty() || remote == "." || remote_ref.is_empty() {
        return Ok(None);
    }
    Ok(Some(Upstream {
        branch,
        remote: remote.to_string(),
        remote_ref: remote_ref.to_string(),
    }))
}

/// The refspec pins the reviewed commit and destination, so it does not depend
/// on the user's `push.default` and no other branch is ever sent. The two
/// flags keep `push.followTags` and `push.recurseSubmodules` from sending more.
fn push(git: &Path, repo: &Path, target: &PushTarget, timeout: Duration) -> Result<()> {
    use std::hash::{BuildHasher, RandomState};
    let upstream = &target.upstream;
    let refspec = format!("{}:{}", target.tip, upstream.remote_ref);
    // Keep the named remote (tracking ref and hooks), but replace its repeatable
    // pushurl list in the child. Git has already expanded insteadOf once. Give
    // it a one-use key to expand to the approved URL, never the URL to rewrite
    // again. The URL, which can contain credentials, stays out of argv.
    let destination = std::str::from_utf8(&target.destinations)
        .context("無法辨識推送目的地")?
        .trim_end_matches('\n');
    if upstream.remote.contains('=') {
        bail!("無法固定這個遠端的設定，請改用 Git 推送。")
    }
    let key = format!("remote.{}.pushurl", upstream.remote);
    let alias = format!("harness-{:016x}", RandomState::new().hash_one(&target.tip));
    let index = std::env::var("GIT_CONFIG_COUNT")
        .unwrap_or_else(|_| "0".into())
        .parse::<u32>()
        .context("無法讀取 Git 環境設定")?;
    let pinned = || {
        let mut cmd = Command::new(git);
        cmd.current_dir(repo)
            .env("GIT_CONFIG_COUNT", (u64::from(index) + 1).to_string())
            .env(
                format!("GIT_CONFIG_KEY_{index}"),
                format!("url.{destination}.insteadOf"),
            )
            .env(format!("GIT_CONFIG_VALUE_{index}"), &alias)
            .arg("-c")
            .arg(format!("{key}="))
            .arg("-c")
            .arg(format!("{key}={alias}"));
        cmd
    };
    // Older Git versions may append URLs instead of clearing them. Fail
    // closed if this Git cannot represent exactly the destination we bound.
    let check = pinned()
        .args([
            "remote",
            "get-url",
            "--push",
            "--all",
            "--",
            &upstream.remote,
        ])
        .output()
        .context("無法核對 Git 推送目的地")?;
    if !check.status.success() || check.stdout != target.destinations {
        bail!("無法固定唯一推送目的地，請在 Git 確認。");
    }
    let mut command = pinned();
    command
        .args(["push", "--no-follow-tags", "--no-recurse-submodules", "--"])
        .args([&upstream.remote, &refspec])
        // The app has no terminal: a missing credential must fail, not wait.
        .env("GIT_TERMINAL_PROMPT", "0")
        // English messages, so the status line can tell the causes apart.
        .env("LC_ALL", "C");
    let (status, stderr) = run_with_deadline(command, timeout)?;
    if !status.success() {
        bail!(
            "git push failed: {}",
            crate::ai_assist::mask_credentials(stderr.trim())
        );
    }
    Ok(())
}

/// Runs the command to the end or stops it at the deadline.
/// Returns the exit status and what it wrote to stderr.
fn run_with_deadline(mut command: Command, timeout: Duration) -> Result<(ExitStatus, String)> {
    own_process_group(&mut command);
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .context("無法啟動 Git 推送")?;
    let stderr = read_in_background(child.stderr.take());
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait().context("wait for git push")? {
            // A helper process may still hold the pipe; do not wait for it forever.
            let text = stderr.recv_timeout(STDERR_WAIT);
            return Ok((
                status,
                text.unwrap_or_else(|_| "(stderr not available)".into()),
            ));
        }
        if Instant::now() >= deadline {
            stop_with_helpers(&mut child);
            bail!(
                "git push stopped: {TIMED_OUT} after {} s",
                timeout.as_secs()
            );
        }
        thread::sleep(POLL_EVERY);
    }
}

/// Git starts ssh or an https helper; a group lets all of them be stopped.
#[cfg(unix)]
pub(crate) fn own_process_group(command: &mut Command) {
    use std::os::unix::process::CommandExt;
    command.process_group(0);
}

#[cfg(not(unix))]
pub(crate) fn own_process_group(_command: &mut Command) {}

/// Stops every process in the group a child started with `own_process_group`.
pub(crate) fn kill_group(leader: u32) {
    #[cfg(unix)]
    {
        let group = format!("-{leader}");
        let _ = Command::new("/bin/kill")
            .args(["-KILL", "--", &group])
            .status();
    }
    #[cfg(not(unix))]
    let _ = leader;
}

pub(crate) fn stop_with_helpers(child: &mut std::process::Child) {
    kill_group(child.id());
    let _ = child.kill();
    let _ = child.wait();
}

pub(crate) fn read_in_background(
    pipe: Option<impl Read + Send + 'static>,
) -> mpsc::Receiver<String> {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(mut pipe) = pipe {
            let _ = pipe.read_to_end(&mut bytes);
        }
        let _ = sender.send(String::from_utf8_lossy(&bytes).into_owned());
    });
    receiver
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git_ops::auto_commit;
    use std::fs;
    use std::path::PathBuf;
    use tempfile::{tempdir, TempDir};

    const SHORT: Duration = Duration::from_secs(30);

    fn git(repo: &Path, args: &[&str]) -> String {
        let out = run_git(Path::new("git"), repo, args).unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn new_repo(dir: &Path) {
        fs::create_dir_all(dir).unwrap();
        git(dir, &["init", "-b", "main"]);
        git(dir, &["config", "user.email", "test@example.com"]);
        git(dir, &["config", "user.name", "Test"]);
    }

    fn commit_file(repo: &Path, name: &str) {
        fs::write(repo.join(name), name).unwrap();
        auto_commit(Path::new("git"), repo, true).unwrap();
    }

    /// A bare remote and a clone of it that already tracks `origin/main`.
    fn remote_and_clone() -> (TempDir, PathBuf, PathBuf) {
        let dir = tempdir().unwrap();
        let remote = dir.path().join("remote.git");
        fs::create_dir(&remote).unwrap();
        git(&remote, &["init", "--bare", "-b", "main"]);
        let notes = dir.path().join("notes");
        new_repo(&notes);
        git(
            &notes,
            &["remote", "add", "origin", remote.to_str().unwrap()],
        );
        commit_file(&notes, "first.md");
        git(&notes, &["push", "-u", "origin", "main"]);
        (dir, remote, notes)
    }

    fn push_now(repo: &Path) -> Result<PushOutcome> {
        auto_push(Path::new("git"), repo, SHORT)
    }

    #[test]
    fn retry_approval_cannot_follow_a_replaced_destination_or_a_new_commit() {
        let (_dir, remote, notes) = remote_and_clone();
        let (_dir2, other, _notes2) = remote_and_clone();
        let before = git(&remote, &["rev-parse", "main"]);
        let untouched = git(&other, &["rev-parse", "main"]);
        commit_file(&notes, "second.md");
        let mut saved = None;
        assert!(guarded_push(Path::new("git"), &notes, SHORT, |target| {
            saved = Some(target.clone());
            false
        })
        .is_err());
        let retry = || {
            guarded_push(Path::new("git"), &notes, SHORT, |target| {
                saved.as_ref() == Some(target)
            })
        };
        git(
            &notes,
            &[
                "remote",
                "set-url",
                "--push",
                "origin",
                other.to_str().unwrap(),
            ],
        );
        assert!(retry().unwrap_err().to_string().contains("已變更"));
        git(
            &notes,
            &[
                "remote",
                "set-url",
                "--push",
                "origin",
                remote.to_str().unwrap(),
            ],
        );
        commit_file(&notes, "third.md");
        assert!(retry().unwrap_err().to_string().contains("已變更"));
        assert_eq!(git(&remote, &["rev-parse", "main"]), before);
        assert_eq!(git(&other, &["rev-parse", "main"]), untouched);
    }

    #[test]
    fn commits_ahead_of_upstream_are_pushed_then_nothing_is_left() {
        let (_dir, remote, notes) = remote_and_clone();
        assert_eq!(push_now(&notes).unwrap(), PushOutcome::UpToDate);
        commit_file(&notes, "a.md");
        commit_file(&notes, "b.md");
        assert_eq!(
            push_now(&notes).unwrap(),
            PushOutcome::Pushed { commits: 2 }
        );
        assert_eq!(
            git(&remote, &["rev-parse", "main"]),
            git(&notes, &["rev-parse", "HEAD"])
        );
        assert_eq!(push_now(&notes).unwrap(), PushOutcome::UpToDate);
    }

    #[test]
    fn folder_without_a_remote_is_left_alone() {
        let dir = tempdir().unwrap();
        new_repo(dir.path());
        commit_file(dir.path(), "a.md");
        assert_eq!(push_now(dir.path()).unwrap(), PushOutcome::NoUpstream);
        assert_eq!(git(dir.path(), &["remote"]), "", "no remote was added");
    }

    #[test]
    fn remote_without_an_upstream_is_not_given_one() {
        let (_dir, remote, notes) = remote_and_clone();
        git(&notes, &["branch", "--unset-upstream"]);
        let before = git(&remote, &["rev-parse", "main"]);
        commit_file(&notes, "a.md");
        assert_eq!(push_now(&notes).unwrap(), PushOutcome::NoUpstream);
        assert_eq!(git(&remote, &["rev-parse", "main"]), before);
        let upstream = run_git(Path::new("git"), &notes, &["rev-parse", "@{u}"]).unwrap();
        assert!(!upstream.status.success(), "no upstream was set");
    }

    #[test]
    fn branch_that_tracks_a_local_branch_is_not_pushed() {
        let (_dir, remote, notes) = remote_and_clone();
        let main_before = git(&notes, &["rev-parse", "main"]);
        git(&notes, &["checkout", "-b", "draft", "--track", "main"]);
        commit_file(&notes, "a.md");
        assert_eq!(push_now(&notes).unwrap(), PushOutcome::NoUpstream);
        assert_eq!(
            git(&notes, &["rev-parse", "main"]),
            main_before,
            "local main did not move"
        );
        assert_eq!(git(&remote, &["rev-parse", "main"]), main_before);
    }

    #[test]
    fn tags_stay_local_even_with_follow_tags_set() {
        let (_dir, remote, notes) = remote_and_clone();
        git(&notes, &["config", "push.followTags", "true"]);
        commit_file(&notes, "a.md");
        git(&notes, &["tag", "-a", "v1", "-m", "v1"]);
        assert_eq!(
            push_now(&notes).unwrap(),
            PushOutcome::Pushed { commits: 1 }
        );
        assert_eq!(
            git(&remote, &["rev-parse", "main"]),
            git(&notes, &["rev-parse", "HEAD"])
        );
        assert_eq!(git(&remote, &["tag", "--list"]), "", "the tag was not sent");
    }

    #[test]
    fn detached_head_is_not_pushed() {
        let (_dir, remote, notes) = remote_and_clone();
        let before = git(&remote, &["rev-parse", "main"]);
        git(&notes, &["checkout", "--detach"]);
        commit_file(&notes, "a.md");
        assert_eq!(push_now(&notes).unwrap(), PushOutcome::NoUpstream);
        assert_eq!(git(&remote, &["rev-parse", "main"]), before);
    }

    #[test]
    fn newer_remote_rejects_the_push_and_is_never_overwritten() {
        let (dir, remote, notes) = remote_and_clone();
        let other = dir.path().join("other");
        git(
            dir.path(),
            &["clone", remote.to_str().unwrap(), other.to_str().unwrap()],
        );
        git(&other, &["config", "user.email", "test@example.com"]);
        git(&other, &["config", "user.name", "Test"]);
        commit_file(&other, "elsewhere.md");
        git(&other, &["push", "origin", "main"]);
        let remote_head = git(&remote, &["rev-parse", "main"]);

        commit_file(&notes, "here.md");
        let local_head = git(&notes, &["rev-parse", "HEAD"]);
        let err = format!("{:#}", push_now(&notes).unwrap_err());
        assert!(err.contains("rejected"), "{err}");
        assert_eq!(
            git(&remote, &["rev-parse", "main"]),
            remote_head,
            "remote untouched"
        );
        assert_eq!(
            git(&notes, &["rev-parse", "HEAD"]),
            local_head,
            "local commit kept"
        );
        assert!(
            push_now(&notes).is_err(),
            "still ahead, so it is tried again"
        );
    }

    #[test]
    fn only_the_current_branch_goes_to_its_own_upstream() {
        let (_dir, remote, notes) = remote_and_clone();
        git(&notes, &["config", "push.default", "matching"]);
        git(&notes, &["branch", "draft"]);
        git(
            &notes,
            &["checkout", "-b", "local-name", "--track", "origin/main"],
        );
        commit_file(&notes, "a.md");
        assert_eq!(
            push_now(&notes).unwrap(),
            PushOutcome::Pushed { commits: 1 }
        );
        assert_eq!(
            git(&remote, &["rev-parse", "main"]),
            git(&notes, &["rev-parse", "HEAD"])
        );
        assert_eq!(
            git(&remote, &["branch", "--list"]),
            "* main",
            "no other branch was sent"
        );
    }

    #[test]
    fn fresh_clone_of_an_empty_remote_pushes_its_first_commits() {
        let dir = tempdir().unwrap();
        let remote = dir.path().join("remote.git");
        fs::create_dir(&remote).unwrap();
        git(&remote, &["init", "--bare", "-b", "main"]);
        let notes = dir.path().join("notes");
        git(
            dir.path(),
            &["clone", remote.to_str().unwrap(), notes.to_str().unwrap()],
        );
        git(&notes, &["config", "user.email", "test@example.com"]);
        git(&notes, &["config", "user.name", "Test"]);
        git(&notes, &["checkout", "-B", "main"]);
        commit_file(&notes, "a.md");
        assert_eq!(
            push_now(&notes).unwrap(),
            PushOutcome::Pushed { commits: 1 }
        );
        assert_eq!(
            git(&remote, &["rev-parse", "main"]),
            git(&notes, &["rev-parse", "HEAD"])
        );
    }

    #[test]
    fn unreachable_remote_fails_and_keeps_the_commit() {
        let (dir, remote, notes) = remote_and_clone();
        fs::rename(&remote, dir.path().join("gone.git")).unwrap();
        commit_file(&notes, "a.md");
        let err = format!("{:#}", push_now(&notes).unwrap_err());
        assert!(err.starts_with("git push failed"), "{err}");
        assert_eq!(git(&notes, &["rev-list", "--count", "@{u}..HEAD"]), "1");
    }

    #[test]
    fn a_stuck_command_is_stopped_at_the_deadline() {
        let mut command = Command::new("sleep");
        command.arg("30");
        let started = Instant::now();
        let err = run_with_deadline(command, Duration::from_millis(300)).unwrap_err();
        assert!(format!("{err:#}").contains(TIMED_OUT), "{err:#}");
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "did not wait for the command"
        );
    }

    #[cfg(unix)]
    #[test]
    fn helpers_of_a_stuck_command_are_stopped_too() {
        let dir = tempdir().unwrap();
        let pid_file = dir.path().join("helper.pid");
        let script = format!("sleep 300 & echo $! > '{}'; wait", pid_file.display());
        let mut command = Command::new("sh");
        command.args(["-c", &script]);
        assert!(run_with_deadline(command, Duration::from_millis(500)).is_err());

        let helper = fs::read_to_string(&pid_file).unwrap().trim().to_string();
        let is_alive = || {
            let probe = Command::new("/bin/kill")
                .args(["-0", &helper])
                .output()
                .unwrap();
            probe.status.success()
        };
        let waited = Instant::now();
        while is_alive() && waited.elapsed() < Duration::from_secs(5) {
            thread::sleep(POLL_EVERY);
        }
        assert!(!is_alive(), "helper {helper} is still running");
    }

    #[test]
    fn stderr_of_a_failed_command_is_kept() {
        let mut command = Command::new("sh");
        command.args(["-c", "echo boom >&2; exit 3"]);
        let (status, stderr) = run_with_deadline(command, SHORT).unwrap();
        assert_eq!(status.code(), Some(3));
        assert_eq!(stderr.trim(), "boom");
    }
    #[test]
    fn workbench_outgoing_names_and_separate_push_destination() {
        assert!(outgoing_paths(b"normal.md\0invalid-\xff.md\0").is_err());
        let files = outgoing_paths(b"draft.md\0.hidden/private.md\0a\nb.txt\0").unwrap();
        assert!(files["draft.md"]);
        assert!(!files[".hidden/private.md"] && !files["a\\nb.txt"]);
        let (_dir, _, notes) = remote_and_clone();
        git(
            &notes,
            &[
                "remote",
                "set-url",
                "--push",
                "origin",
                "https://user:secret@example.invalid/project?token=private",
            ],
        );
        let plan = preview(Path::new("git"), &notes).unwrap().unwrap();
        assert!(plan.initial() && !plan.paths.is_empty());
        let label = plan.label();
        assert!(
            label.contains("example.invalid")
                && !label.contains("secret")
                && !label.contains("private")
        );
    }
    #[test]
    fn workbench_destination_is_bound() {
        let (_dir, _, notes) = remote_and_clone();
        let other = _dir.path().join("other.git");
        git(_dir.path(), &["clone", "--bare", "notes", "other.git"]);
        let before = git(&other, &["rev-parse", "main"]);
        commit_file(&notes, "later.md");
        let result = guarded_push(Path::new("git"), &notes, SHORT, |_| {
            git(
                &notes,
                &[
                    "remote",
                    "set-url",
                    "--push",
                    "origin",
                    other.to_str().unwrap(),
                ],
            );
            true
        });
        assert_eq!(before, git(&other, &["rev-parse", "main"]));
        assert!(result.is_err());
    }
    #[test]
    fn workbench_push_does_not_re_resolve_a_changed_remote_alias() {
        let (dir, remote, notes) = remote_and_clone();
        let other = dir.path().join("other.git");
        git(dir.path(), &["clone", "--bare", "notes", "other.git"]);
        let before = git(&other, &["rev-parse", "main"]);
        commit_file(&notes, "approved.md");
        let git_path = Path::new("git");
        let target = preview(git_path, &notes).unwrap().unwrap();
        assert!(resolve(git_path, &notes).unwrap().unwrap() == target.binding());
        // The alias is changed after the last configuration check, just
        // before the child process reads its own copy of the config.
        git(
            &notes,
            &[
                "remote",
                "set-url",
                "--push",
                "origin",
                other.to_str().unwrap(),
            ],
        );
        let result = push(git_path, &notes, &target, SHORT);
        assert_eq!(git(&other, &["rev-parse", "main"]), before);
        if result.is_ok() {
            assert_eq!(git(&remote, &["rev-parse", "main"]), target.tip);
        }
    }

    #[test]
    fn workbench_rename_cannot_hide_the_previous_out_of_scope_name() {
        let (_dir, _, notes) = remote_and_clone();
        commit_file(&notes, "private.txt");
        git(&notes, &["mv", "private.txt", "published.md"]);
        git(&notes, &["commit", "-m", "rename into note scope"]);
        let plan = preview(Path::new("git"), &notes).unwrap().unwrap();
        assert_eq!(plan.outside, ["private.txt"]);
        assert!(plan.paths.contains(&"published.md".to_string()));
    }

    #[test]
    fn workbench_missing_tracking_and_merge_side() {
        let (_dir, _, notes) = remote_and_clone();
        git(&notes, &["checkout", "-b", "side"]);
        commit_file(&notes, "private.txt");
        git(&notes, &["rm", "private.txt"]);
        git(&notes, &["commit", "-m", "remove"]);
        git(&notes, &["checkout", "main"]);
        commit_file(&notes, "latest.md");
        git(&notes, &["merge", "--no-ff", "side", "-m", "merge"]);
        let plan = preview(Path::new("git"), &notes).unwrap().unwrap();
        assert_eq!(plan.outside, ["private.txt"]);
        assert_eq!(plan.commits, 4);
        git(&notes, &["update-ref", "-d", "refs/remotes/origin/main"]);
        let all = preview(Path::new("git"), &notes).unwrap().unwrap();
        assert!(all.initial());
        assert_eq!(all.commits, 5);
        assert!(all.paths.contains(&"first.md".into()));
    }
}

//! Asks a local AI CLI why a backup or push failed and how to fix it.
//! Same shape as Orca's commit messages: the CLI's own sign-in, the prompt on
//! stdin, plain text on stdout, and a read-only mode so nothing is changed.

use crate::git_ops::run_git;
use crate::git_push::{kill_group, own_process_group, read_in_background, stop_with_helpers};
use anyhow::{bail, Context, Result};
use std::env;
use std::ffi::{OsStr, OsString};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime};

/// A first answer from a cold CLI can take a minute; a stuck sign-in should not hang forever.
pub const AI_TIMEOUT: Duration = Duration::from_secs(240);
const POLL_EVERY: Duration = Duration::from_millis(100);
const OUTPUT_WAIT: Duration = Duration::from_secs(2);
const ERROR_TAIL_CHARS: usize = 600;

/// A CLI that can answer one prompt without tools that write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Agent {
    pub label: &'static str,
    binary: &'static str,
    args: &'static [&'static str],
}

/// Tried in this order; the first one on PATH answers.
pub const AGENTS: [Agent; 3] = [
    Agent {
        label: "Claude",
        binary: "claude",
        args: &[
            "-p",
            "--output-format",
            "text",
            "--tools",
            "",
            "--permission-mode",
            "dontAsk",
            "--strict-mcp-config",
            "--settings",
            "{\"disableAllHooks\":true}",
        ],
    },
    Agent {
        label: "Codex",
        binary: "codex",
        args: &[
            "exec",
            "--ephemeral",
            "--skip-git-repo-check",
            "-s",
            "read-only",
        ],
    },
    Agent {
        label: "Cursor",
        binary: "cursor-agent",
        args: &[
            "--print",
            "--mode",
            "ask",
            // `--print` alone may write and run shell commands.
            "--sandbox",
            "enabled",
            "--trust",
            "--output-format",
            "text",
        ],
    },
];

/// The first agent whose binary is in one of the PATH directories.
pub fn find_agent(search_path: &OsStr) -> Option<(Agent, PathBuf)> {
    let dirs: Vec<PathBuf> = env::split_paths(search_path).collect();
    AGENTS.iter().find_map(|agent| {
        dirs.iter()
            .map(|dir| dir.join(agent.binary))
            .find(|candidate| candidate.is_file())
            .map(|binary| (*agent, binary))
    })
}

/// What went wrong, as the status line explains it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub folder: PathBuf,
    pub cause: String,
    pub started_at: SystemTime,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Answer {
    pub agent: &'static str,
    pub text: String,
}

pub fn build_prompt(problem: &Problem, git_facts: &str) -> String {
    format!(
        "你是協助排查 Git 同步問題的助手。使用者用筆記備份工具定期自動 commit 並 push 到遠端，\
下面是失敗訊息，以及唯讀收集的 Git 資訊。\n\n\
請用繁體中文（台灣用語）、Markdown 回答，分三段：\n\
1. **原因**：一兩句說明發生什麼事。\n\
2. **解決步驟**：編號步驟，附可直接在終端機執行的指令，第一步先 `cd` 到資料夾。\n\
3. **注意事項**：哪一步可能覆蓋資料、遇到合併衝突怎麼處理。\n\n\
規則：\n\
- 不要執行任何指令，也不要修改檔案，只提供建議。\n\
- 優先保留本機與遠端雙方的修改。除非清楚說明會遺失哪些資料，不要建議 `git push --force` 或 `git reset --hard`。\n\
- 遠端追蹤分支是上次 fetch 時的狀態，可能比實際遠端舊。\n\n\
資料夾：{}\n\n錯誤訊息：\n```text\n{}\n```\n\nGit 資訊：\n```text\n{}\n```\n",
        mask_credentials(&problem.folder.to_string_lossy()),
        mask_credentials(&problem.cause),
        mask_credentials(git_facts),
    )
}

/// Read-only Git commands whose output helps explain a failed sync.
const FACT_COMMANDS: &[&[&str]] = &[
    &["status", "-sb"],
    &["rev-parse", "--verify", "HEAD"],
    &["remote", "-v"],
    &["rev-list", "--left-right", "--count", "HEAD...@{u}"],
    &["log", "--oneline", "-8", "@{u}..HEAD"],
    &["log", "--oneline", "-8", "HEAD..@{u}"],
    &[
        "diff",
        "--no-ext-diff",
        "--no-textconv",
        "--stat",
        "@{u}...HEAD",
    ],
    &[
        "diff",
        "--no-ext-diff",
        "--no-textconv",
        "--stat",
        "HEAD...@{u}",
    ],
];

pub fn git_facts(git: &Path, folder: &Path) -> String {
    FACT_COMMANDS
        .iter()
        .map(|args| {
            let shown = match run_git(git, folder, args) {
                Ok(out) if out.status.success() => {
                    String::from_utf8_lossy(&out.stdout).into_owned()
                }
                Ok(out) => String::from_utf8_lossy(&out.stderr).into_owned(),
                Err(err) => format!("{err:#}"),
            };
            format!("$ git {}\n{}", args.join(" "), shown.trim_end())
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// Hides the user and password of `https://user:secret@host` remote URLs.
pub fn mask_credentials(text: &str) -> String {
    let mut masked = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("://") {
        let (before, after) = rest.split_at(start + 3);
        masked.push_str(before);
        let end = after
            .find(|c: char| c.is_whitespace() || c == '/')
            .unwrap_or(after.len());
        match after[..end].rfind('@') {
            Some(at) => {
                masked.push_str("***");
                rest = &after[at..];
            }
            None => rest = after,
        }
    }
    masked.push_str(rest);
    static SECRETS: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r#"(?i)(bearer[ \t]+|(?:token|access_token|api[_-]?key|password|secret|authorization)["']?[ \t]*[:=][ \t]*["']?(?:(?:bearer|basic)[ \t]+)?)[^\x00-\x20&"'<>]+|(?:gh[pousr]_|github_pat_|sk-)[a-z0-9_-]{6,}"#).expect("有效的憑證遮蔽規則")
    });
    SECRETS.replace_all(&masked, "***").into_owned()
}

/// Runs the agent once in `folder` and returns what it printed.
/// `running` holds the process group while it runs, so a quitting app can stop it.
pub fn ask(
    binary: &Path,
    agent: &Agent,
    folder: &Path,
    prompt: &str,
    search_path: &OsStr,
    timeout: Duration,
    running: &AtomicU32,
) -> Result<String> {
    let mut command = Command::new(binary);
    command
        .args(agent.args)
        .current_dir(folder)
        .env("PATH", search_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    own_process_group(&mut command);
    let mut child = command
        .spawn()
        .with_context(|| format!("無法啟動 {}", binary.display()))?;
    running.store(child.id(), Ordering::SeqCst);
    let finished = wait_for_answer(&mut child, agent, prompt, timeout);
    running.store(0, Ordering::SeqCst);
    finished
}

fn wait_for_answer(
    child: &mut std::process::Child,
    agent: &Agent,
    prompt: &str,
    timeout: Duration,
) -> Result<String> {
    let stdout = read_in_background(child.stdout.take());
    let stderr = read_in_background(child.stderr.take());
    // A big prompt can fill the pipe before the CLI reads it; write from another thread.
    if let Some(mut stdin) = child.stdin.take() {
        let prompt = prompt.to_owned();
        thread::spawn(move || {
            let _ = stdin.write_all(prompt.as_bytes());
        });
    }
    let deadline = Instant::now() + timeout;
    let status = loop {
        if let Some(status) = child.try_wait().context("等待 AI 回覆")? {
            break status;
        }
        if Instant::now() >= deadline {
            stop_with_helpers(child);
            bail!(
                "{} 超過 {} 秒沒有回覆，已停止",
                agent.label,
                timeout.as_secs()
            );
        }
        thread::sleep(POLL_EVERY);
    };
    // Helpers left behind may hold the pipes open; what they already wrote stays readable.
    kill_group(child.id());
    let text = stdout.recv_timeout(OUTPUT_WAIT).unwrap_or_default();
    if !status.success() {
        let errors = stderr.recv_timeout(OUTPUT_WAIT).unwrap_or_default();
        bail!(
            "{} 執行失敗（{status}）：{}",
            agent.label,
            tail(&errors, &text)
        );
    }
    let text = text.trim();
    if text.is_empty() {
        bail!("{} 沒有回覆內容", agent.label);
    }
    Ok(text.to_owned())
}

fn tail(errors: &str, output: &str) -> String {
    let source = if errors.trim().is_empty() {
        output
    } else {
        errors
    };
    let chars: Vec<char> = source.trim().chars().collect();
    chars[chars.len().saturating_sub(ERROR_TAIL_CHARS)..]
        .iter()
        .collect()
}

/// The evidence being reviewed is independent from edits to the prompt.
struct Draft {
    problem: Problem,
    git: PathBuf,
    pending: Receiver<(String, String)>,
    fingerprint: Option<String>,
}

/// One analysis at a time, run off the UI thread.
#[derive(Default)]
pub struct AiAssist {
    pending: Option<Receiver<Result<Answer, String>>>,
    /// The last answer, or why there is none.
    pub outcome: Option<Result<Answer, String>>,
    /// The folder the last analysis was about.
    pub asked_about: Option<Problem>,
    pub consent: Option<Problem>,
    draft: Option<Draft>,
    cancelled: Arc<AtomicBool>,
    pub(crate) preview: Option<String>,
    pub(crate) preview_failed: bool,
    /// Process group of the CLI while it runs; 0 when none.
    running: Arc<AtomicU32>,
}

impl AiAssist {
    pub fn is_busy(&self) -> bool {
        self.pending.is_some()
    }

    pub(crate) fn prepare(&mut self, git: PathBuf, problem: &Problem) {
        if self
            .draft
            .as_ref()
            .is_none_or(|d| d.problem != *problem || d.git != git)
        {
            let (tx, rx) = mpsc::channel();
            let p = problem.clone();
            self.preview = None;
            self.preview_failed = false;
            self.draft = Some(Draft {
                problem: p.clone(),
                git: git.clone(),
                pending: rx,
                fingerprint: None,
            });
            thread::spawn(move || {
                let facts = git_facts(&git, &p.folder);
                let _ = tx.send((
                    build_prompt(&p, &facts),
                    crate::safe_files::digest(facts.as_bytes()),
                ));
            });
        }
        if let Some(draft) = self.draft.as_mut().filter(|_| self.preview.is_none()) {
            match draft.pending.try_recv() {
                Ok((text, fingerprint)) => {
                    self.preview = Some(text);
                    draft.fingerprint = Some(fingerprint);
                }
                Err(TryRecvError::Disconnected) => self.preview_failed = true,
                Err(TryRecvError::Empty) => (),
            }
        }
    }
    pub(crate) fn dismiss(&mut self) {
        self.consent = None;
        self.preview = None;
        self.preview_failed = false;
        self.draft = None;
    }
    pub(crate) fn send_reviewed(&mut self, problem: Problem, search_path: OsString) {
        if self.consent.as_ref() != Some(&problem)
            || self.draft.as_ref().is_none_or(|d| d.problem != problem)
            || self.is_busy()
        {
            return;
        }
        let Some(Draft {
            git,
            fingerprint: Some(expected),
            ..
        }) = self.draft.take()
        else {
            return;
        };
        let Some(prompt) = self.preview.take().filter(|p| !p.trim().is_empty()) else {
            return;
        };
        self.dismiss();
        self.launch(problem, search_path, move |p| {
            let current = git_facts(&git, &p.folder);
            if crate::safe_files::digest(current.as_bytes()) != expected {
                return Err("Git 診斷資料已變更，未送出。請重新預覽。".into());
            }
            Ok(prompt)
        });
    }

    #[cfg(test)]
    pub fn start(&mut self, git: PathBuf, problem: Problem, search_path: OsString) {
        self.launch(problem, search_path, move |p| {
            Ok(build_prompt(p, &git_facts(&git, &p.folder)))
        });
    }

    fn launch(
        &mut self,
        problem: Problem,
        search_path: OsString,
        make_prompt: impl FnOnce(&Problem) -> Result<String, String> + Send + 'static,
    ) {
        if self.is_busy() {
            return;
        }
        let (sender, receiver) = mpsc::channel();
        let running = self.running.clone();
        self.cancelled = Arc::new(AtomicBool::new(false));
        let cancelled = self.cancelled.clone();
        self.asked_about = Some(problem.clone());
        thread::spawn(move || {
            let result = make_prompt(&problem).and_then(|prompt| {
                if cancelled.load(Ordering::Acquire) {
                    return Err("這次備份結果已過期，未送出。".into());
                }
                analyze(&prompt, &search_path, &running)
            });
            let _ = sender.send(result);
        });
        self.pending = Some(receiver);
        self.outcome = None;
    }

    /// Forgets an answer about a problem that is gone.
    pub fn forget(&mut self) {
        self.cancelled.store(true, Ordering::Release);
        self.outcome = None;
        self.asked_about = None;
        self.dismiss();
    }

    /// Picks up a finished analysis; call once per frame.
    pub fn poll(&mut self) {
        let Some(receiver) = &self.pending else {
            return;
        };
        match receiver.try_recv() {
            Ok(outcome) => {
                if self.asked_about.is_some() {
                    self.outcome = Some(outcome);
                }
                self.pending = None;
            }
            Err(TryRecvError::Disconnected) => {
                if self.asked_about.is_some() {
                    self.outcome = Some(Err("AI 分析意外中止".into()));
                }
                self.pending = None;
            }
            Err(TryRecvError::Empty) => {}
        }
    }
}

/// The CLI runs in its own process group, so quitting the app would leave it behind.
impl Drop for AiAssist {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
        let leader = self.running.swap(0, Ordering::SeqCst);
        if leader != 0 {
            kill_group(leader);
        }
    }
}

fn analyze(prompt: &str, search_path: &OsStr, running: &AtomicU32) -> Result<Answer, String> {
    let Some((agent, binary)) = find_agent(search_path) else {
        return Err(
            "找不到 AI CLI。請先安裝並登入 claude、codex 或 cursor-agent 其中一個。".into(),
        );
    };
    // Do not let CLI project discovery load instructions or data from the
    // affected repository in addition to the reviewed standard input.
    let scratch = tempfile::tempdir().map_err(|e| format!("無法建立診斷暫存目錄：{e}"))?;
    ask(
        &binary,
        &agent,
        scratch.path(),
        prompt,
        search_path,
        AI_TIMEOUT,
        running,
    )
    .map(|text| Answer {
        agent: agent.label,
        text,
    })
    .map_err(|err| format!("{err:#}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    fn problem(folder: &Path) -> Problem {
        Problem {
            folder: folder.to_path_buf(),
            cause: "git push failed: ! [rejected] main -> main (fetch first)".into(),
            started_at: SystemTime::UNIX_EPOCH,
        }
    }

    #[cfg(unix)]
    fn fake_cli(dir: &Path, name: &str, script: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join(name);
        fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    /// The fake CLI's directory first, then the system tools its script uses.
    fn search_path(dir: &Path) -> OsString {
        env::join_paths([dir, Path::new("/usr/bin"), Path::new("/bin")]).unwrap()
    }

    #[test]
    fn workbench_no_token_in_diagnostics() {
        let s = mask_credentials("https://me:pwd@host/a?token=fixture_secret&name=a\nAuthorization: Bearer private_fixture");
        assert!(
            !s.contains("fixture_secret") && !s.contains("private_fixture") && !s.contains("pwd")
        );
    }

    #[test]
    #[cfg(unix)]
    fn workbench_changed_diagnostics_never_launch_the_cli() {
        let dir = tempdir().unwrap();
        let repo = dir.path().join("notes");
        fs::create_dir(&repo).unwrap();
        assert!(run_git(Path::new("git"), &repo, &["init", "-q"])
            .unwrap()
            .status
            .success());
        fake_cli(
            dir.path(),
            "claude",
            r#"touch "$(dirname "$0")/launched"; cat >/dev/null; echo ok"#,
        );
        let mut ai = AiAssist::default();
        let p = problem(&repo);
        ai.consent = Some(p.clone());
        let start = Instant::now();
        while ai.preview.is_none() && start.elapsed() < Duration::from_secs(5) {
            ai.prepare("git".into(), &p);
            thread::sleep(POLL_EVERY);
        }
        assert!(ai.preview.is_some());
        fs::write(repo.join("changed.md"), "a new file after review").unwrap();
        ai.send_reviewed(p, search_path(dir.path()));
        while ai.is_busy() && start.elapsed() < Duration::from_secs(10) {
            thread::sleep(POLL_EVERY);
            ai.poll();
        }
        assert!(!dir.path().join("launched").exists());
        assert!(ai
            .outcome
            .as_ref()
            .unwrap()
            .as_ref()
            .unwrap_err()
            .contains("重新預覽"));
    }

    #[test]
    #[cfg(unix)]
    fn workbench_prompt_bytes() {
        let dir = tempdir().unwrap();
        fake_cli(
            dir.path(),
            "claude",
            r#"test ! -e AGENTS.md || exit 1; cat >"$(dirname "$0")/received"; echo ok"#,
        );
        fs::write(dir.path().join("AGENTS.md"), "不應載入").unwrap();
        let mut ai = AiAssist::default();
        let p = problem(dir.path());
        ai.consent = Some(p.clone());
        ai.prepare("git".into(), &p);
        let start = Instant::now();
        while ai.preview.is_none() && start.elapsed() < Duration::from_secs(5) {
            thread::sleep(POLL_EVERY);
            ai.prepare("git".into(), &p);
        }
        assert!(ai.preview.is_some());
        let exact = "已遮蔽\nGit status: 本機\n";
        ai.preview = Some(exact.into());
        ai.send_reviewed(p, search_path(dir.path()));
        while ai.is_busy() && start.elapsed() < Duration::from_secs(10) {
            thread::sleep(POLL_EVERY);
            ai.poll();
        }
        assert_eq!(
            std::fs::read(dir.path().join("received")).unwrap(),
            exact.as_bytes()
        );
        assert!(ai.preview.is_none());
        let raw = build_prompt(&problem(Path::new("/foo/token=fixture_secret")), "");
        assert!(!raw.contains("fixture_secret"));
    }

    #[test]
    fn credentials_in_remote_urls_are_hidden() {
        assert_eq!(
            mask_credentials("origin\thttps://me:ghp_secret@github.com/a/b.git (push)"),
            "origin\thttps://***@github.com/a/b.git (push)"
        );
        assert_eq!(
            mask_credentials("git@github.com:a/b.git and https://github.com/a/b"),
            "git@github.com:a/b.git and https://github.com/a/b"
        );
        assert_eq!(mask_credentials("ssh://git@host/x"), "ssh://***@host/x");
    }

    #[test]
    fn prompt_carries_the_cause_and_forbids_changes() {
        let prompt = build_prompt(
            &problem(Path::new("/n/Wiki")),
            "$ git status -sb\n## main...origin/main [ahead 1, behind 2]",
        );
        assert!(prompt.contains("/n/Wiki"));
        assert!(prompt.contains("fetch first"));
        assert!(prompt.contains("behind 2"));
        assert!(prompt.contains("不要執行任何指令"));
    }

    #[test]
    fn agents_run_read_only_like_orca() {
        let args = |label| AGENTS.iter().find(|a| a.label == label).unwrap().args;
        assert!(args("Claude").windows(2).any(|w| w == ["--tools", ""]));
        assert!(args("Codex").windows(2).any(|w| w == ["-s", "read-only"]));
        assert!(args("Cursor").windows(2).any(|w| w == ["--mode", "ask"]));
    }

    #[cfg(unix)]
    #[test]
    fn the_first_agent_on_path_is_used() {
        let dir = tempdir().unwrap();
        assert_eq!(find_agent(dir.path().as_os_str()), None);
        fake_cli(dir.path(), "cursor-agent", "true");
        assert_eq!(
            find_agent(dir.path().as_os_str()).unwrap().0.label,
            "Cursor"
        );
        fake_cli(dir.path(), "claude", "true");
        assert_eq!(
            find_agent(dir.path().as_os_str()).unwrap().0.label,
            "Claude"
        );
    }

    #[cfg(unix)]
    #[test]
    fn the_prompt_goes_in_on_stdin_and_the_answer_comes_back() {
        let dir = tempdir().unwrap();
        let cli = fake_cli(dir.path(), "claude", "printf 'got: '; cat");
        let text = ask(
            &cli,
            &AGENTS[0],
            dir.path(),
            "請先 pull 再推送",
            &search_path(dir.path()),
            Duration::from_secs(10),
            &AtomicU32::new(0),
        )
        .unwrap();
        assert_eq!(text, "got: 請先 pull 再推送");
    }

    #[cfg(unix)]
    #[test]
    fn failures_and_silence_are_errors() {
        let dir = tempdir().unwrap();
        let failing = fake_cli(dir.path(), "claude", "echo 'not logged in' >&2; exit 1");
        let err = ask(
            &failing,
            &AGENTS[0],
            dir.path(),
            "x",
            &search_path(dir.path()),
            Duration::from_secs(10),
            &AtomicU32::new(0),
        )
        .unwrap_err();
        assert!(format!("{err:#}").contains("not logged in"), "{err:#}");

        let silent = fake_cli(dir.path(), "codex", "cat >/dev/null");
        let err = ask(
            &silent,
            &AGENTS[1],
            dir.path(),
            "x",
            &search_path(dir.path()),
            Duration::from_secs(10),
            &AtomicU32::new(0),
        )
        .unwrap_err();
        assert!(format!("{err:#}").contains("沒有回覆內容"), "{err:#}");
    }

    #[cfg(unix)]
    #[test]
    fn a_stuck_agent_is_stopped_at_the_deadline() {
        let dir = tempdir().unwrap();
        let stuck = fake_cli(dir.path(), "claude", "sleep 30");
        let started = Instant::now();
        let err = ask(
            &stuck,
            &AGENTS[0],
            dir.path(),
            "x",
            &search_path(dir.path()),
            Duration::from_millis(300),
            &AtomicU32::new(0),
        )
        .unwrap_err();
        assert!(format!("{err:#}").contains("沒有回覆"), "{err:#}");
        assert!(started.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn invalidated_running_answer_is_never_published() {
        let mut assist = AiAssist::default();
        let (sender, receiver) = mpsc::channel();
        assist.pending = Some(receiver);
        assist.asked_about = Some(problem(Path::new("/fixture")));
        assist.forget();
        sender
            .send(Ok(Answer {
                agent: "Claude",
                text: "stale".into(),
            }))
            .unwrap();
        assist.poll();
        assert!(assist.outcome.is_none());
        assert!(assist.asked_about.is_none());
        assert!(!assist.is_busy());
    }

    #[cfg(unix)]
    #[test]
    fn analysis_runs_in_the_background_and_reports_back() {
        let dir = tempdir().unwrap();
        fake_cli(dir.path(), "claude", "cat >/dev/null; echo '## 原因'");
        let mut assist = AiAssist::default();
        assist.start(
            PathBuf::from("git"),
            problem(dir.path()),
            search_path(dir.path()),
        );
        assert!(assist.is_busy());
        let waited = Instant::now();
        while assist.is_busy() && waited.elapsed() < Duration::from_secs(10) {
            assist.poll();
            thread::sleep(POLL_EVERY);
        }
        let answer = assist.outcome.clone().unwrap().unwrap();
        assert_eq!(
            answer,
            Answer {
                agent: "Claude",
                text: "## 原因".into()
            }
        );
        assert_eq!(
            assist.asked_about.as_ref().map(|p| p.folder.as_path()),
            Some(dir.path())
        );
        assist.forget();
        assert!(assist.outcome.is_none() && assist.asked_about.is_none());
    }

    #[cfg(unix)]
    #[test]
    fn dropping_the_assistant_stops_a_running_cli() {
        let dir = tempdir().unwrap();
        let pid_file = dir.path().join("cli.pid");
        let script = format!("echo $$ > '{}'; sleep 300", pid_file.display());
        fake_cli(dir.path(), "claude", &script);
        let mut assist = AiAssist::default();
        assist.start(
            PathBuf::from("git"),
            problem(dir.path()),
            search_path(dir.path()),
        );
        let read_pid = || {
            fs::read_to_string(&pid_file)
                .unwrap_or_default()
                .trim()
                .to_string()
        };
        let waited = Instant::now();
        while read_pid().is_empty() && waited.elapsed() < Duration::from_secs(10) {
            thread::sleep(POLL_EVERY);
        }
        let pid = read_pid();
        drop(assist);
        let is_alive = || {
            let probe = Command::new("/bin/kill")
                .args(["-0", &pid])
                .output()
                .unwrap();
            probe.status.success()
        };
        let waited = Instant::now();
        while is_alive() && waited.elapsed() < Duration::from_secs(5) {
            thread::sleep(POLL_EVERY);
        }
        assert!(!is_alive(), "CLI {pid} is still running");
    }

    #[test]
    fn git_facts_report_errors_instead_of_failing() {
        let dir = tempdir().unwrap();
        let facts = git_facts(Path::new("git"), dir.path());
        assert!(facts.contains("$ git status -sb"));
        assert!(facts.contains("$ git diff --no-ext-diff --no-textconv --stat HEAD...@{u}"));
    }
}

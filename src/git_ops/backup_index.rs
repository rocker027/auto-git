use super::*;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::process::{Output, Stdio};

struct IndexLock(Option<PathBuf>);

impl Drop for IndexLock {
    fn drop(&mut self) {
        if let Some(path) = &self.0 {
            let _ = fs::remove_file(path);
        }
    }
}

fn checked(output: Output, operation: &str) -> Result<Output> {
    if !output.status.success() {
        bail!(
            "{operation} failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(output)
}

pub(super) fn commit(
    git: &Path,
    repo: &Path,
    skip_if_staged: bool,
    notes_only: bool,
) -> Result<CommitOutcome> {
    let path = checked(
        run_git(
            git,
            repo,
            &["rev-parse", "--path-format=absolute", "--git-path", "index"],
        )?,
        "locate Git index",
    )?;
    let index = path_from_bytes(path.stdout.strip_suffix(b"\n").unwrap_or(&path.stdout));
    let mut lock_name = index.as_os_str().to_os_string();
    lock_name.push(".lock");
    let lock_path = PathBuf::from(lock_name);
    let mut lock_file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&lock_path)
        .context("Git 索引正在使用中，請稍後重新備份")?;
    let mut lock = IndexLock(Some(lock_path));
    let before = status_porcelain(git, repo)?;
    if before.is_empty() {
        return Ok(CommitOutcome::SkippedNoChanges);
    }
    // A restricted backup must not include unrelated manual staging.
    if (skip_if_staged || notes_only) && has_staged_changes(&before) {
        return Ok(CommitOutcome::SkippedStagedPresent);
    }
    if let Some(busy) = is_busy_state(git, repo)? {
        return Ok(CommitOutcome::SkippedBusyState(busy));
    }
    let workspace = tempfile::Builder::new()
        .prefix("note-sync-index-")
        .tempdir_in(index.parent().context("Git index has no parent")?)?;
    let isolated = workspace.path().join("index");
    if index.exists() {
        fs::copy(&index, &isolated).context("copy Git index")?;
    }
    let command = || {
        let mut command = Command::new(git);
        command.current_dir(repo).env("GIT_INDEX_FILE", &isolated);
        command
    };
    if notes_only {
        let candidates = checked(
            command()
                .args([
                    "ls-files",
                    "-z",
                    "--cached",
                    "--others",
                    "--exclude-standard",
                ])
                .output()?,
            "list backup paths",
        )?;
        let mut paths = Vec::new();
        for path in candidates
            .stdout
            .split(|byte| *byte == 0)
            .filter(|path| !path.is_empty())
        {
            if is_note_asset(&path_from_bytes(path)) {
                paths.extend_from_slice(path);
                paths.push(0);
            }
        }
        if paths.is_empty() {
            return Ok(CommitOutcome::SkippedNoChanges);
        }
        let mut child = command()
            .args([
                "--literal-pathspecs",
                "add",
                "-A",
                "--pathspec-from-file=-",
                "--pathspec-file-nul",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let write = child
            .stdin
            .take()
            .context("Git stdin unavailable")?
            .write_all(&paths);
        let output = child.wait_with_output()?;
        checked(output, "git add")?;
        write?;
    } else {
        // A displaced inode may still be receiving another editor's writes.
        checked(
            command()
                .args([
                    "add",
                    "-A",
                    "--",
                    ".",
                    ":(exclude,glob)**/.harness-desktop-*.bak",
                    ":(exclude,glob)**/.harness-desktop-*.bak.check",
                ])
                .output()?,
            "git add",
        )?;
    }
    let staged = checked(
        command()
            .args(["diff", "--cached", "--no-renames", "--name-only", "-z"])
            .output()?,
        "list staged paths",
    )?;
    let files = staged
        .stdout
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
        .count();
    if notes_only
        && staged
            .stdout
            .split(|byte| *byte == 0)
            .filter(|path| !path.is_empty())
            .any(|path| !is_note_asset(&path_from_bytes(path)))
    {
        bail!("筆記路徑已變成目錄，包含備份範圍外的檔案，請確認後重新備份。");
    }
    if files == 0 {
        return Ok(CommitOutcome::SkippedNoChanges);
    }
    let message = format!("update {files} files");
    checked(
        command().args(["commit", "-m", &message]).output()?,
        "git commit",
    )?;
    // Git writers cannot acquire the real index lock while this transaction runs.
    // Failed commits leave that index untouched and discard only our temporary copy.
    lock_file.write_all(&fs::read(&isolated)?)?;
    lock_file.sync_all()?;
    fs::rename(
        lock.0.as_ref().context("Git index lock unavailable")?,
        &index,
    )
    .context("commit 已建立，但無法更新 Git 索引")?;
    lock.0 = None;
    Ok(CommitOutcome::Committed { files, message })
}

//! Writes the release label in the selected source checkout. The commit holds only
//! the label file so the release records a source commit that matches its content.
use super::Source;
use crate::harness_runtime::VERSION_PATH;
use anyhow::{bail, ensure, Context, Result};
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

/// Whether Desktop may change the label file on its own.
#[derive(Debug, PartialEq, Eq)]
pub enum VersionState {
    Missing,
    /// The operator changed the label by hand; keep it.
    Uncommitted(String),
    Detached,
    /// Raw committed contents, used as the expected original when replacing.
    Committed(String),
}

impl Source {
    pub fn release_version_state(&self) -> Result<VersionState> {
        self.ensure_current()?;
        let path = Path::new(VERSION_PATH);
        if self.root.join(path).symlink_metadata().is_err() {
            return Ok(VersionState::Missing);
        }
        let raw = self.checkout.text(path)?;
        if !self.version_file_clean()? {
            return Ok(VersionState::Uncommitted(raw));
        }
        if !git(&self.root, &["symbolic-ref", "-q", "HEAD"])?
            .status
            .success()
        {
            return Ok(VersionState::Detached);
        }
        Ok(VersionState::Committed(raw))
    }

    /// Replaces `original` with `next` and commits only the label file.
    /// Returns the short commit id. On failure the file is restored.
    pub fn commit_release_version(&self, original: &str, next: &str) -> Result<String> {
        let _lock = self.checkout.lock()?;
        self.ensure_current()?;
        ensure!(
            self.version_file_clean()?,
            "版號檔已被其他操作修改，請重新預覽"
        );
        let updated = format!("{next}\n");
        self.write_label(original, &updated)?;
        let message = format!("chore: 發行版號 {next}");
        let commit = git(
            &self.root,
            &["commit", "-q", "-m", &message, "--", VERSION_PATH],
        )?;
        let reason = String::from_utf8_lossy(&commit.stderr).trim().to_owned();
        if commit.status.success() {
            let short = git(&self.root, &["rev-parse", "--short", "HEAD"])?;
            return Ok(String::from_utf8_lossy(&short.stdout).trim().to_owned());
        }
        // A hook may fail after git already wrote the commit; never undo a committed label.
        if self.head_has_label(&updated)? {
            bail!("git 回報版號提交失敗，但 HEAD 已含版號 {next}，請以 git log 核對。\n{reason}");
        }
        self.write_label(&updated, original)
            .and_then(|()| git(&self.root, &["reset", "-q", "--", VERSION_PATH]).map(drop))
            .with_context(|| {
                format!("版號提交失敗，且無法還原版號檔，請手動核對 {VERSION_PATH}。\n{reason}")
            })?;
        bail!("版號提交失敗，已還原版號檔，未套用任何變更。\n{reason}");
    }

    fn head_has_label(&self, label: &str) -> Result<bool> {
        let spec = format!("HEAD:{VERSION_PATH}");
        let shown = git(&self.root, &["show", &spec])?;
        Ok(shown.status.success() && shown.stdout == label.as_bytes())
    }

    /// The general editor keeps a backup whenever another process may hold the
    /// file open, which would leave stray files in the checkout. This small,
    /// tracked file is written under the source lock, so an atomic rename suffices.
    fn write_label(&self, expected: &str, updated: &str) -> Result<()> {
        let relative = Path::new(VERSION_PATH);
        ensure!(
            self.checkout.text(relative)? == expected,
            "版號檔已被其他操作修改，請重新預覽"
        );
        let target = self.root.join(relative);
        let metadata = target.symlink_metadata().context("找不到版號檔")?;
        ensure!(metadata.file_type().is_file(), "版號檔必須是一般檔案");
        // The manager leaves .bak files out of release snapshots, even after a crash.
        let staging = target.with_file_name(format!(
            ".harness-desktop-version-{}.bak",
            std::process::id()
        ));
        let written = fs::write(&staging, updated)
            .and_then(|()| fs::set_permissions(&staging, metadata.permissions()))
            .and_then(|()| fs::rename(&staging, &target));
        if written.is_err() {
            let _ = fs::remove_file(&staging);
        }
        written.context("無法寫入版號檔")
    }

    fn version_file_clean(&self) -> Result<bool> {
        let status = git(&self.root, &["status", "--porcelain", "--", VERSION_PATH])?;
        ensure!(status.status.success(), "無法讀取版號檔的 Git 狀態");
        Ok(status.stdout.is_empty())
    }
}

/// Leaked GIT_* variables would point git at another repository.
fn git(root: &Path, args: &[&str]) -> Result<Output> {
    Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_OBJECT_DIRECTORY")
        .output()
        .context("無法執行 git")
}

#[cfg(test)]
mod tests;

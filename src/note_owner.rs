//! Harness Desktop and Note Sync share one backup scheduler per configuration.

use crate::config::AppConfig;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::Write;
use std::path::Path;

#[cfg(target_os = "macos")]
mod macos;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum NoteHost {
    Harness,
    Standalone,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct RunningOwner {
    host: NoteHost,
    pid: u32,
}

impl RunningOwner {
    pub fn label(&self) -> &'static str {
        match self.host {
            NoteHost::Harness => "Harness Desktop",
            NoteHost::Standalone => "Note Sync",
        }
    }

    /// Bring the existing process forward. Never launches a new application.
    pub fn activate(&self) -> Result<()> {
        #[cfg(target_os = "macos")]
        return macos::activate(self);
        #[cfg(not(target_os = "macos"))]
        anyhow::bail!("請切換到執行中的 {} 視窗", self.label())
    }
}

pub enum Ownership {
    Acquired(NoteOwner),
    Busy(RunningOwner),
}

/// Kept by the scheduler worker until its last backup completes.
#[derive(Debug)]
pub struct NoteOwner(File);

impl Drop for NoteOwner {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

impl NoteOwner {
    pub fn acquire(host: NoteHost) -> Result<Ownership> {
        let config = AppConfig::config_path()?;
        let dir = config.parent().context("找不到筆記設定資料夾")?;
        Self::acquire_in(dir, host, legacy_owner)
    }

    /// Old releases can be opened after this process has acquired the lock.
    /// Recheck before starting a backup or saving Note Sync settings.
    pub fn check_legacy() -> Result<()> {
        if let Some(other) = legacy_owner()? {
            anyhow::bail!(
                "舊版 {} 正在執行。請先結束舊版，再繼續使用 SDLC Hub。",
                other.label()
            );
        }
        Ok(())
    }

    fn acquire_in(
        dir: &Path,
        host: NoteHost,
        legacy_owner: impl FnOnce() -> Result<Option<RunningOwner>>,
    ) -> Result<Ownership> {
        fs::create_dir_all(dir).context("無法建立筆記設定資料夾")?;
        // Serialize publishing/reading the PID, including on simultaneous first launch.
        // Both files keep stable names/inodes across exits and crashes.
        let mut info = lock_file(&dir.join("scheduler-owner.json"))?;
        info.lock().context("無法讀取筆記排程擁有者")?;
        let lock = lock_file(&dir.join("scheduler.lock"))?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                let owner = serde_json::from_reader(info).context("無法辨識執行中的筆記排程")?;
                return Ok(Ownership::Busy(owner));
            }
            Err(TryLockError::Error(error)) => return Err(error).context("無法鎖定筆記排程"),
        }
        let guard = NoteOwner(lock);
        if let Some(owner) = legacy_owner()? {
            return Ok(Ownership::Busy(owner));
        }
        let owner = RunningOwner {
            host,
            pid: std::process::id(),
        };
        info.set_len(0)?;
        serde_json::to_writer(&mut info, &owner)?;
        info.flush()?;
        Ok(Ownership::Acquired(guard))
    }
}

fn legacy_owner() -> Result<Option<RunningOwner>> {
    #[cfg(target_os = "macos")]
    return objc2::rc::autoreleasepool(|_| macos::legacy_owner());
    #[cfg(not(target_os = "macos"))]
    Ok(None)
}

fn lock_file(path: &Path) -> Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32);
    }
    options
        .open(path)
        .with_context(|| format!("無法開啟排程鎖 {}", path.display()))
}

#[cfg(test)]
mod tests;

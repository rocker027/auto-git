use anyhow::{ensure, Context, Result};
use rustix::fs::{openat, unlinkat, AtFlags, Mode, OFlags};
use rustix::io::Errno;
use std::ffi::OsStr;
use std::fs::{File, Metadata};
use std::io::{Read, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub(super) struct Replacement<'a> {
    directory: &'a File,
    name: String,
    remove_on_drop: bool,
}

impl<'a> Replacement<'a> {
    pub(super) fn prepare(directory: &'a File, current: &File, updated: &str) -> Result<Self> {
        static SEQUENCE: AtomicU64 = AtomicU64::new(0);
        let (name, mut file) = loop {
            let sequence = SEQUENCE.fetch_add(1, Ordering::Relaxed);
            // The manager excludes .bak from release snapshots, even after a crash.
            let name = format!(".harness-desktop-{}-{sequence}.bak", std::process::id());
            let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC;
            match openat(directory, name.as_str(), flags, Mode::RUSR | Mode::WUSR) {
                Ok(fd) => break (name, File::from(fd)),
                Err(Errno::EXIST) => continue,
                Err(err) => return Err(err).context("無法在來源目錄建立暫存檔"),
            }
        };
        let replacement = Self {
            directory,
            name,
            remove_on_drop: true,
        };
        copy_metadata(current, &file).context("無法保留來源檔的屬性")?;
        file.write_all(updated.as_bytes())?;
        file.sync_all()?;
        Ok(replacement)
    }

    pub(super) fn install(
        mut self,
        relative: &Path,
        name: &OsStr,
        expected: &Metadata,
        original: &str,
    ) -> Result<Option<String>> {
        exchange(self.directory, &self.name, name)
            .context("無法原子交換來源檔案，請確認磁碟支援此操作")?;
        // From this point the backup is the entry actually displaced by the swap.
        // Keep it on any failure. A second swap could overwrite a third writer.
        self.remove_on_drop = false;
        let conflict = || {
            format!(
                "儲存時發生衝突。請比較來源檔 {} 與保留下來的外部版本 {}，合併後重新載入。",
                relative.display(),
                self.backup_path(relative).display()
            )
        };
        drop(self.open_displaced(expected).with_context(conflict)?);
        let idle = check_prior_handles_closed(self.directory, &self.name);
        self.verify_displaced(expected, original)
            .with_context(conflict)?;
        let cleanup = idle.and_then(|()| unlink_if_idle(self.directory, &self.name));
        Ok(cleanup.err().map(|error| {
            let reason = if error == Errno::BUSY {
                "原檔仍由其他程式開啟。請在關閉後核對備份".to_owned()
            } else {
                format!("無法確認可安全清除備份（{error}）。請核對備份")
            };
            format!(
                "已儲存 {}。{reason}：{}",
                relative.display(),
                self.backup_path(relative).display()
            )
        }))
    }

    fn open_displaced(&self, expected: &Metadata) -> Result<File> {
        let displaced = super::unix::regular_file(self.directory, OsStr::new(&self.name))?;
        let actual = displaced.metadata()?;
        ensure!(
            actual.dev() == expected.dev() && actual.ino() == expected.ino(),
            "檔案已被取代"
        );
        Ok(displaced)
    }

    fn verify_displaced(&self, expected: &Metadata, original: &str) -> Result<()> {
        let mut displaced = self.open_displaced(expected)?;
        let mut contents = String::new();
        displaced.read_to_string(&mut contents)?;
        ensure!(contents == original, "原文已變更");
        Ok(())
    }

    fn backup_path(&self, relative: &Path) -> PathBuf {
        #[cfg(target_os = "macos")]
        if let Ok(location) = rustix::fs::getpath(self.directory) {
            use std::os::unix::ffi::OsStrExt;
            return Path::new(OsStr::from_bytes(location.as_bytes())).join(&self.name);
        }
        relative.with_file_name(&self.name)
    }
}

impl Drop for Replacement<'_> {
    fn drop(&mut self) {
        if self.remove_on_drop {
            let _ = unlinkat(self.directory, self.name.as_str(), AtFlags::empty());
        }
    }
}

#[cfg(target_os = "macos")]
fn unlink_if_idle(dir: &File, name: &str) -> rustix::io::Result<()> {
    // Darwin's unlinkat(2) rejects removal when any file descriptor is still open.
    const AT_NODELETEBUSY: AtFlags = AtFlags::from_bits_retain(0x4000);
    unlinkat(dir, name, AT_NODELETEBUSY)
}

#[cfg(target_os = "macos")]
fn check_prior_handles_closed(dir: &File, name: &str) -> rustix::io::Result<()> {
    // Probe a second link *before* reading the displaced inode. A writer that
    // finishes and closes during the probe will be included in that read. One
    // that remains open keeps the backup even if its first write comes later.
    let probe = format!("{name}.check");
    rustix::fs::linkat(dir, name, dir, probe.as_str(), AtFlags::empty())?;
    let result = unlink_if_idle(dir, &probe);
    if result.is_err() {
        // This only removes our probe. The permanent backup still names the inode.
        unlinkat(dir, probe.as_str(), AtFlags::empty())?;
    }
    result
}

#[cfg(not(target_os = "macos"))]
fn unlink_if_idle(_: &File, _: &str) -> rustix::io::Result<()> {
    Err(Errno::NOTSUP)
}

#[cfg(not(target_os = "macos"))]
use unlink_if_idle as check_prior_handles_closed;

#[cfg(any(target_vendor = "apple", target_os = "linux", target_os = "android"))]
fn exchange(dir: &File, temp: &str, original: &OsStr) -> rustix::io::Result<()> {
    rustix::fs::renameat_with(dir, temp, dir, original, rustix::fs::RenameFlags::EXCHANGE)
}

#[cfg(not(any(target_vendor = "apple", target_os = "linux", target_os = "android")))]
fn exchange(_: &File, _: &str, _: &OsStr) -> rustix::io::Result<()> {
    Err(Errno::NOTSUP)
}

#[cfg(target_os = "macos")]
fn copy_metadata(current: &File, destination: &File) -> Result<()> {
    use rustix::fs::{copyfile_state_alloc, copyfile_state_free, fcopyfile, CopyfileFlags};
    let state = copyfile_state_alloc()?;
    // SAFETY: both descriptors are open and state is owned until the call returns.
    let copy = unsafe { fcopyfile(current, destination, state, CopyfileFlags::METADATA) };
    // SAFETY: this is the sole free, after fcopyfile finished using state.
    let free = unsafe { copyfile_state_free(state) };
    copy?;
    free?;
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn copy_metadata(current: &File, destination: &File) -> Result<()> {
    Ok(destination.set_permissions(current.metadata()?.permissions())?)
}

#[cfg(all(
    test,
    any(target_vendor = "apple", target_os = "linux", target_os = "android")
))]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn preserves_the_entry_changed_between_the_last_check_and_the_swap() -> Result<()> {
        let workspace = tempfile::tempdir()?;
        let dir = File::open(workspace.path())?;
        let name = OsStr::new("role.md");
        let path = workspace.path().join(name);
        fs::write(&path, "original")?;
        let current = File::open(&path)?;
        let expected = current.metadata()?;
        let replacement = Replacement::prepare(&dir, &current, "draft")?;
        let backup = workspace.path().join(&replacement.name);

        fs::write(&path, "concurrent edit")?;
        let err = replacement
            .install(Path::new(name), name, &expected, "original")
            .unwrap_err();
        assert!(err
            .to_string()
            .contains(backup.file_name().unwrap().to_str().unwrap()));
        assert_eq!(fs::read_to_string(&path)?, "draft");
        assert_eq!(fs::read_to_string(backup)?, "concurrent edit");
        Ok(())
    }

    #[test]
    fn keeps_a_replacement_inode_even_if_its_text_matches_the_preview() -> Result<()> {
        let workspace = tempfile::tempdir()?;
        let dir = File::open(workspace.path())?;
        let name = OsStr::new("role.md");
        let path = workspace.path().join(name);
        fs::write(&path, "original")?;
        let current = File::open(&path)?;
        let replacement = Replacement::prepare(&dir, &current, "draft")?;
        let backup = workspace.path().join(&replacement.name);
        let external = workspace.path().join("external");
        fs::write(&external, "original")?;
        let other_inode = external.metadata()?.ino();
        fs::rename(&external, &path)?;
        assert!(replacement
            .install(Path::new(name), name, &current.metadata()?, "original")
            .is_err());
        assert_eq!(fs::metadata(backup)?.ino(), other_inode);
        Ok(())
    }

    #[test]
    fn a_concurrent_deletion_stays_deleted_and_removes_only_the_pending_draft() -> Result<()> {
        let workspace = tempfile::tempdir()?;
        let dir = File::open(workspace.path())?;
        let name = OsStr::new("role.md");
        let path = workspace.path().join(name);
        fs::write(&path, "original")?;
        let current = File::open(&path)?;
        let replacement = Replacement::prepare(&dir, &current, "draft")?;
        fs::remove_file(&path)?;
        assert!(replacement
            .install(Path::new(name), name, &current.metadata()?, "original")
            .is_err());
        assert_eq!(fs::read_dir(workspace.path())?.count(), 0);
        Ok(())
    }
}

//! State of the one note open in the editor, kept in step with the file on disk.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const DISK_POLL: Duration = Duration::from_secs(2);
/// Quiet time after the last keystroke before the note is written on its own.
pub const AUTOSAVE_DELAY: Duration = Duration::from_secs(1);

pub struct OpenNote {
    pub path: PathBuf,
    pub text: String,
    /// Text last read from or written to disk.
    saved: String,
    canonical_path: PathBuf,
    /// The file changed elsewhere while this copy has unsaved edits.
    pub has_conflict: bool,
    pub error: String,
    pub(crate) recovery_notice: Option<String>,
    last_poll: Instant,
    /// Last edit, or last failed autosave; autosave waits AUTOSAVE_DELAY after it.
    edited_at: Option<Instant>,
    /// An input method is composing text (e.g. 注音 candidates still open).
    pub is_composing: bool,
    /// The last unattended save could not read the file (moved, deleted, not UTF-8).
    pub is_unreadable: bool,
}

impl OpenNote {
    pub fn load(path: &Path) -> std::io::Result<Self> {
        let text = read_regular(path)?;
        let canonical_path = fs::canonicalize(path)?;
        Ok(Self {
            path: path.to_path_buf(),
            canonical_path,
            saved: text.clone(),
            text,
            has_conflict: false,
            error: String::new(),
            recovery_notice: None,
            last_poll: Instant::now(),
            edited_at: None,
            is_composing: false,
            is_unreadable: false,
        })
    }

    pub fn is_dirty(&self) -> bool {
        self.text != self.saved
    }

    /// Writes the editor text. Refuses when the file changed elsewhere.
    pub fn save(&mut self) -> bool {
        if self.is_composing {
            self.error = "請先完成輸入再儲存。".into();
            return false;
        }
        let result = self.write_checked();
        match result {
            Ok(()) => {
                self.saved = self.text.clone();
                self.has_conflict = false;
                self.is_unreadable = false;
                self.error.clear();
                true
            }
            Err(err) => {
                self.error = format!("無法儲存：{err}");
                false
            }
        }
    }

    fn read_current(&self) -> io::Result<String> {
        if fs::canonicalize(&self.path)? != self.canonical_path {
            return Err(io::Error::other("檔案路徑已被替換"));
        }
        read_regular(&self.path)
    }

    fn write_checked(&mut self) -> io::Result<()> {
        let on_disk = self
            .read_current()
            .inspect_err(|_| self.is_unreadable = true)?;
        self.is_unreadable = false;
        if on_disk != self.saved && on_disk != self.text {
            self.has_conflict = true;
            return Err(io::Error::other("檔案有外部修改，請先處理衝突"));
        }
        let metadata = fs::metadata(&self.path)?;
        if metadata.permissions().readonly() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "檔案為唯讀",
            ));
        }
        #[cfg(target_os = "macos")]
        {
            match crate::harness_source::replace_note(&self.canonical_path, &on_disk, &self.text) {
                Ok(notice) => {
                    if notice.is_some() {
                        self.recovery_notice = notice;
                    }
                    Ok(())
                }
                Err(error) => {
                    let reason = format!("{error:#}");
                    if reason.contains(".bak") {
                        self.recovery_notice = Some(reason.clone());
                    }
                    if let Ok(actual) = self.read_current() {
                        self.has_conflict = actual != self.saved && actual != self.text;
                    } else {
                        self.is_unreadable = true;
                    }
                    Err(io::Error::other(reason))
                }
            }
        }
        #[cfg(not(target_os = "macos"))]
        self.persist_checked(metadata, &on_disk)
    }

    #[cfg(not(target_os = "macos"))]
    fn persist_checked(&mut self, metadata: fs::Metadata, on_disk: &str) -> io::Result<()> {
        let parent = self
            .path
            .parent()
            .ok_or_else(|| io::Error::other("缺少資料夾"))?;
        let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
        temporary
            .as_file()
            .set_permissions(metadata.permissions())?;
        temporary.write_all(self.text.as_bytes())?;
        temporary.as_file().sync_all()?;
        if self.read_current()? != on_disk {
            self.has_conflict = true;
            return Err(io::Error::other("儲存期間檔案有外部修改"));
        }
        temporary.persist(&self.path).map_err(|e| e.error)?;
        Ok(())
    }

    /// Only discard the draft if the confirmed disk version still matches.
    pub fn reload_if_unchanged(&mut self, expected: &str) -> bool {
        match self.read_current() {
            Ok(text) if text == expected => {
                self.saved = text.clone();
                self.text = text;
                self.has_conflict = false;
                self.is_unreadable = false;
                self.error.clear();
                true
            }
            Ok(_) => {
                self.error = "外部版本再次變更，請重新比較。".into();
                false
            }
            Err(err) => {
                self.is_unreadable = true;
                self.error = format!("無法讀取：{err}");
                false
            }
        }
    }

    /// Recreate a missing note only after explicit confirmation.
    pub fn restore_missing(&mut self) -> bool {
        let result = (|| -> io::Result<()> {
            if self.is_composing {
                return Err(io::Error::other("請先完成輸入"));
            }
            let parent = self
                .path
                .parent()
                .ok_or_else(|| io::Error::other("缺少資料夾"))?;
            let expected_parent = self.canonical_path.parent();
            if Some(fs::canonicalize(parent)?.as_path()) != expected_parent {
                return Err(io::Error::other("資料夾路徑已變更"));
            }
            let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
            temporary.write_all(self.text.as_bytes())?;
            temporary.as_file().sync_all()?;
            temporary
                .persist_noclobber(&self.path)
                .map_err(|e| e.error)?;
            Ok(())
        })();
        match result {
            Ok(()) => {
                self.saved = self.text.clone();
                self.has_conflict = false;
                self.is_unreadable = false;
                self.error.clear();
                true
            }
            Err(err) => {
                self.error = format!("無法重建：{err}");
                false
            }
        }
    }

    /// Preserve the draft beside the original without replacing any existing file.
    pub fn save_copy(&self) -> io::Result<PathBuf> {
        if self.is_composing {
            return Err(io::Error::other("請先完成輸入"));
        }
        let parent = self
            .path
            .parent()
            .ok_or_else(|| io::Error::other("缺少資料夾"))?;
        if Some(fs::canonicalize(parent)?.as_path()) != self.canonical_path.parent() {
            return Err(io::Error::other("資料夾路徑已變更"));
        }
        let stem = self.path.file_stem().unwrap_or_default().to_string_lossy();
        let extension = self.path.extension().unwrap_or_default().to_string_lossy();
        let suffix = if extension.is_empty() {
            String::new()
        } else {
            format!(".{extension}")
        };
        let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
        temporary.write_all(self.text.as_bytes())?;
        temporary.as_file().sync_all()?;
        for number in 1..=1000 {
            let path = parent.join(format!("{stem}（我的副本 {number}）{suffix}"));
            match temporary.persist_noclobber(&path) {
                Ok(_) => return Ok(path),
                Err(err) if err.error.kind() == io::ErrorKind::AlreadyExists => {
                    temporary = err.file
                }
                Err(err) => return Err(err.error),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "副本名稱已用完",
        ))
    }

    pub fn mark_edited(&mut self, at: Instant) {
        self.edited_at = Some(at);
    }

    pub fn is_autosave_due(&self, now: Instant) -> bool {
        self.is_dirty()
            && !self.has_conflict
            && !self.is_composing
            && self
                .edited_at
                .is_some_and(|at| now.saturating_duration_since(at) >= AUTOSAVE_DELAY)
    }

    /// Saves once typing has paused. Returns true when the file was written.
    /// A failed write waits another AUTOSAVE_DELAY instead of retrying every frame.
    pub fn autosave(&mut self, now: Instant) -> bool {
        if !self.is_autosave_due(now) {
            return false;
        }
        let saved = self.save();
        if !saved {
            self.edited_at = Some(now);
        }
        saved
    }

    /// Before leaving this note: true when nothing is left unsaved.
    pub fn save_if_dirty(&mut self) -> bool {
        !self.is_dirty() || self.save()
    }

    /// Drops local edits and takes the file as it is on disk.
    pub fn reload(&mut self) {
        match self.read_current() {
            Ok(text) => {
                self.saved = text.clone();
                self.text = text;
                self.has_conflict = false;
                self.is_unreadable = false;
                self.error.clear();
            }
            Err(err) => self.error = format!("無法讀取：{err}"),
        }
    }

    /// Picks up outside changes: follows them when clean, flags a conflict when dirty.
    /// Returns true when the editor text was replaced with the disk text.
    pub fn poll_disk(&mut self) -> bool {
        if self.last_poll.elapsed() < DISK_POLL {
            return false;
        }
        self.last_poll = Instant::now();
        self.apply_disk_text()
    }

    fn apply_disk_text(&mut self) -> bool {
        let on_disk = match self.read_current() {
            Ok(text) => {
                if self.is_unreadable {
                    self.error.clear();
                }
                self.is_unreadable = false;
                text
            }
            Err(err) => {
                self.is_unreadable = true;
                self.error = format!("無法確認檔案現況：{err}");
                return false;
            }
        };
        if self.is_composing {
            return false;
        }
        let mut followed = false;
        if on_disk == self.text {
            self.saved = on_disk.clone();
        } else if on_disk != self.saved && !self.is_dirty() {
            self.saved = on_disk.clone();
            self.text = on_disk.clone();
            followed = true;
        }
        // Recomputed every time so the flag clears once the disk agrees again.
        let was_conflicted = self.has_conflict;
        self.has_conflict = self.is_dirty() && on_disk != self.saved;
        if was_conflicted && !self.has_conflict {
            self.error.clear();
        }
        followed
    }
}

fn read_regular(path: &Path) -> io::Result<String> {
    use std::io::Read;
    let absolute = std::path::absolute(path)?;
    let mut file = crate::safe_files::regular(&absolute).map_err(io::Error::other)?;
    let mut text = String::new();
    file.read_to_string(&mut text)?;
    Ok(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    #[cfg(target_os = "macos")]
    fn keeps_the_inode_for_a_late_external_writer() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("note.md");
        fs::write(&path, "original").unwrap();
        let mut other = fs::OpenOptions::new().append(true).open(&path).unwrap();
        let mut note = OpenNote::load(&path).unwrap();
        note.text = "mine".into();
        assert!(note.save());
        other.write_all(b" external").unwrap();
        drop(other);
        assert_eq!(fs::read_to_string(&path).unwrap(), "mine");
        assert!(note
            .recovery_notice
            .as_deref()
            .is_some_and(|msg| msg.contains(".bak")));
        assert!(fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .any(|e| fs::read_to_string(e.path()).unwrap() == "original external"));
    }

    #[test]
    fn manual_save_refuses_missing_and_invalid_text() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("note.md");
        fs::write(&path, "old").unwrap();
        let mut note = OpenNote::load(&path).unwrap();
        note.text = "mine".into();
        fs::write(&path, [255, 254]).unwrap();
        assert!(!note.save());
        assert_eq!(fs::read(&path).unwrap(), [255, 254]);
        fs::remove_file(&path).unwrap();
        assert!(!note.save());
        assert!(!path.exists());
    }

    #[cfg(unix)]
    #[test]
    fn replaced_symlink_is_not_written_or_followed() {
        use std::os::unix::fs::symlink;
        let dir = tempdir().unwrap();
        let path = dir.path().join("note.md");
        let target = dir.path().join("target.md");
        fs::write(&path, "old").unwrap();
        fs::write(&target, "old").unwrap();
        let mut note = OpenNote::load(&path).unwrap();
        note.text = "mine".into();
        fs::remove_file(&path).unwrap();
        symlink(&target, &path).unwrap();
        assert!(!note.save());
        assert_eq!(fs::read_to_string(&target).unwrap(), "old");
        assert!(!note.apply_disk_text());
        assert!(note.is_unreadable);
    }

    #[test]
    fn confirmed_reload_refuses_a_newer_external_version() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("note.md");
        fs::write(&path, "old").unwrap();
        let mut note = edited(&path, "mine", Instant::now());
        fs::write(&path, "newer").unwrap();
        assert!(!note.reload_if_unchanged("previous external"));
        assert_eq!(note.text, "mine");
        assert!(note.reload_if_unchanged("newer"));
        assert_eq!(note.text, "newer");
        assert!(!note.is_dirty());
    }

    #[test]
    fn copies_and_recreation_never_overwrite_existing_files() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("note.md");
        fs::write(&path, "old").unwrap();
        let mut note = edited(&path, "mine", Instant::now());
        let first = note.save_copy().unwrap();
        let second = note.save_copy().unwrap();
        assert_ne!(first, second);
        assert_eq!(fs::read_to_string(first).unwrap(), "mine");
        assert_eq!(fs::read_to_string(&path).unwrap(), "old");
        assert!(!note.restore_missing());
        assert!(note.is_dirty());
        fs::remove_file(&path).unwrap();
        assert!(note.restore_missing());
        assert!(!note.is_dirty());
        assert_eq!(fs::read_to_string(path).unwrap(), "mine");
    }

    #[cfg(unix)]
    #[test]
    fn atomic_saves_preserve_permissions_and_refuse_readonly() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempdir().unwrap();
        let path = dir.path().join("note.md");
        fs::write(&path, "old").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        let mut note = edited(&path, "mine", Instant::now());
        assert!(note.save());
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o640
        );
        fs::set_permissions(&path, fs::Permissions::from_mode(0o440)).unwrap();
        note.text = "new".into();
        assert!(!note.save());
        assert_eq!(fs::read_to_string(path).unwrap(), "mine");
    }

    #[test]
    fn disk_poll_preserves_ime_composition_and_reports_missing_files() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("note.md");
        fs::write(&path, "old").unwrap();
        let mut note = OpenNote::load(&path).unwrap();
        note.is_composing = true;
        fs::write(&path, "external").unwrap();
        assert!(!note.apply_disk_text());
        assert_eq!(note.text, "old");
        assert!(!note.save());
        assert!(note.save_copy().is_err());
        fs::remove_file(&path).unwrap();
        assert!(!note.apply_disk_text());
        assert!(note.is_unreadable);
        assert!(!note.error.is_empty());
    }

    fn edited(path: &Path, text: &str, at: Instant) -> OpenNote {
        let mut note = OpenNote::load(path).unwrap();
        note.text = text.into();
        note.mark_edited(at);
        note
    }

    #[test]
    fn autosave_waits_for_a_pause_in_typing() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("a.md");
        fs::write(&path, "one").unwrap();
        let start = Instant::now();
        let mut note = edited(&path, "one two", start);
        assert!(!note.autosave(start + Duration::from_millis(500)));
        assert_eq!(fs::read_to_string(&path).unwrap(), "one");
        assert!(note.autosave(start + AUTOSAVE_DELAY));
        assert_eq!(fs::read_to_string(&path).unwrap(), "one two");
        assert!(!note.is_dirty());
        assert!(
            !note.autosave(start + AUTOSAVE_DELAY * 3),
            "nothing left to save"
        );
    }

    #[test]
    fn autosave_never_overwrites_an_outside_change() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("a.md");
        fs::write(&path, "one").unwrap();
        let start = Instant::now();
        let mut note = edited(&path, "mine", start);
        fs::write(&path, "theirs").unwrap();
        assert!(!note.autosave(start + AUTOSAVE_DELAY));
        assert!(note.has_conflict);
        assert!(!note.autosave(start + AUTOSAVE_DELAY * 5));
        assert_eq!(fs::read_to_string(&path).unwrap(), "theirs");
        assert_eq!(note.text, "mine");
    }

    #[test]
    fn autosave_backs_off_after_a_write_error() {
        let dir = tempdir().unwrap();
        let folder = dir.path().join("gone");
        fs::create_dir(&folder).unwrap();
        let path = folder.join("a.md");
        fs::write(&path, "one").unwrap();
        let start = Instant::now();
        let mut note = edited(&path, "two", start);
        fs::remove_dir_all(&folder).unwrap();
        assert!(!note.autosave(start + AUTOSAVE_DELAY));
        assert!(!note.error.is_empty());
        assert!(!note.is_autosave_due(start + AUTOSAVE_DELAY + Duration::from_millis(500)));
        assert!(note.is_autosave_due(start + AUTOSAVE_DELAY * 2));
        assert_eq!(note.text, "two", "text is kept after a failed write");
    }

    #[test]
    fn autosave_waits_while_an_input_method_is_composing() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("a.md");
        fs::write(&path, "hello").unwrap();
        let start = Instant::now();
        let mut note = edited(&path, "helloㄓㄨㄥ", start);
        note.is_composing = true;
        assert!(!note.autosave(start + AUTOSAVE_DELAY * 5));
        assert_eq!(fs::read_to_string(&path).unwrap(), "hello");
        note.text = "hello中".into();
        note.is_composing = false;
        note.mark_edited(start + AUTOSAVE_DELAY * 5);
        assert!(note.autosave(start + AUTOSAVE_DELAY * 6));
        assert_eq!(fs::read_to_string(&path).unwrap(), "hello中");
    }

    #[test]
    fn unattended_saves_do_not_recreate_a_moved_or_unreadable_file() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("a.md");
        fs::write(&path, "one").unwrap();
        let start = Instant::now();
        let mut moved = edited(&path, "mine", start);
        fs::remove_file(&path).unwrap();
        assert!(!moved.autosave(start + AUTOSAVE_DELAY));
        assert!(!moved.save_if_dirty());
        assert!(moved.is_unreadable);
        assert!(!path.exists(), "the moved note is not brought back");
        assert_eq!(moved.text, "mine");

        fs::write(&path, "one").unwrap();
        let mut garbled = edited(&path, "mine", start);
        fs::write(&path, [0xff, 0xfe, 0x00]).unwrap();
        assert!(!garbled.autosave(start + AUTOSAVE_DELAY));
        assert_eq!(fs::read(&path).unwrap(), vec![0xff, 0xfe, 0x00]);
    }

    #[test]
    fn save_if_dirty_skips_clean_notes_and_respects_conflicts() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("a.md");
        fs::write(&path, "one").unwrap();
        let mut clean = OpenNote::load(&path).unwrap();
        assert!(clean.save_if_dirty());

        let mut dirty = edited(&path, "two", Instant::now());
        assert!(dirty.save_if_dirty());
        assert_eq!(fs::read_to_string(&path).unwrap(), "two");

        let mut stale = edited(&path, "mine", Instant::now());
        fs::write(&path, "theirs").unwrap();
        assert!(!stale.save_if_dirty());
        assert_eq!(fs::read_to_string(&path).unwrap(), "theirs");
    }

    #[test]
    fn save_writes_and_clears_dirty() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("a.md");
        fs::write(&path, "one").unwrap();
        let mut note = OpenNote::load(&path).unwrap();
        note.text.push_str(" two");
        assert!(note.is_dirty());
        assert!(note.save());
        assert!(!note.is_dirty());
        assert_eq!(fs::read_to_string(&path).unwrap(), "one two");
    }

    #[test]
    fn save_refuses_when_file_changed_elsewhere() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("a.md");
        fs::write(&path, "one").unwrap();
        let mut note = OpenNote::load(&path).unwrap();
        note.text = "mine".into();
        fs::write(&path, "theirs").unwrap();
        assert!(!note.save());
        assert!(note.has_conflict);
        assert_eq!(fs::read_to_string(&path).unwrap(), "theirs");
        note.reload();
        assert_eq!(note.text, "theirs");
        assert!(!note.has_conflict && !note.is_dirty());
    }

    #[test]
    fn disk_change_follows_clean_note_and_flags_dirty_note() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("a.md");
        fs::write(&path, "one").unwrap();
        let mut note = OpenNote::load(&path).unwrap();
        fs::write(&path, "two").unwrap();
        assert!(note.apply_disk_text());
        assert_eq!(note.text, "two");
        assert!(!note.has_conflict);

        note.text = "mine".into();
        fs::write(&path, "three").unwrap();
        note.apply_disk_text();
        assert!(note.has_conflict);
        assert_eq!(note.text, "mine");

        fs::write(&path, "two").unwrap();
        note.apply_disk_text();
        assert!(!note.has_conflict, "disk went back to the saved text");
        assert!(note.is_dirty());
    }

    #[test]
    fn conflict_clears_when_disk_matches_my_text() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("a.md");
        fs::write(&path, "one").unwrap();
        let mut note = OpenNote::load(&path).unwrap();
        note.text = "mine".into();
        fs::write(&path, "theirs").unwrap();
        note.apply_disk_text();
        assert!(note.has_conflict);
        fs::write(&path, "mine").unwrap();
        note.apply_disk_text();
        assert!(!note.has_conflict && !note.is_dirty());
    }

    #[test]
    fn clean_note_save_after_outside_change_is_not_a_stuck_conflict() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("a.md");
        fs::write(&path, "one").unwrap();
        let mut note = OpenNote::load(&path).unwrap();
        fs::write(&path, "two").unwrap();
        note.save();
        note.apply_disk_text();
        assert_eq!(note.text, "two");
        assert!(!note.has_conflict);
    }
}

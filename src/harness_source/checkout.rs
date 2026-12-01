#[cfg(unix)]
pub(super) use unix::Checkout;

#[cfg(unix)]
mod replacement;

#[cfg(unix)]
mod unix {
    use super::super::valid_skill_id;
    use super::replacement::Replacement;
    use anyhow::{bail, ensure, Context, Result};
    use rustix::fs::{
        flock, openat, statat, AtFlags, Dir, FileType, FlockOperation, Mode, OFlags, CWD,
    };
    use rustix::io::Errno;
    use std::ffi::OsStr;
    use std::fs::File;
    use std::io::Read;
    use std::os::unix::fs::MetadataExt;
    use std::path::{Component, Path, PathBuf};
    use std::sync::Arc;

    const OPEN_DIR: OFlags = OFlags::DIRECTORY
        .union(OFlags::NOFOLLOW)
        .union(OFlags::CLOEXEC);
    const OPEN_FILE: OFlags = OFlags::RDONLY
        .union(OFlags::NONBLOCK)
        .union(OFlags::NOFOLLOW)
        .union(OFlags::CLOEXEC);
    const CHANGED: &str = "檔案已由其他操作修改。請重新載入後再儲存";

    #[derive(Clone, Debug)]
    pub(in crate::harness_source) struct Checkout(Arc<File>);

    pub(in crate::harness_source) struct WriteLock(File);

    impl Drop for WriteLock {
        fn drop(&mut self) {
            // A concurrent child between fork and exec may briefly share this open file
            // description. Closing only our copy would leave the lock held in that child.
            let _ = flock(&self.0, FlockOperation::Unlock);
        }
    }

    impl Checkout {
        pub(in crate::harness_source) fn open(root: &Path) -> Result<Self> {
            let dir = openat(CWD, root, OPEN_DIR, Mode::empty()).context("無法開啟來源資料夾")?;
            Ok(Self(Arc::new(File::from(dir))))
        }

        pub(in crate::harness_source) fn check_source(&self, path: &Path) -> Result<()> {
            let actual = path.symlink_metadata().context("來源資料夾已移動")?;
            let pinned = self.0.metadata()?;
            ensure!(
                actual.dev() == pinned.dev() && actual.ino() == pinned.ino(),
                "來源資料夾已變更，請重新選擇"
            );
            match statat(&*self.0, "release.json", AtFlags::SYMLINK_NOFOLLOW) {
                Err(Errno::NOENT) => {}
                Ok(_) => bail!("部署版本僅供讀取，請選擇可編輯的 Git 來源專案"),
                Err(err) => return Err(err).context("無法確認是否為部署版本"),
            }
            let git = statat(&*self.0, ".git", AtFlags::SYMLINK_NOFOLLOW)
                .context("請選擇 Git 工作樹根目錄")?;
            ensure!(
                matches!(
                    FileType::from_raw_mode(git.st_mode),
                    FileType::Directory | FileType::RegularFile
                ),
                "來源缺少有效的 .git 目錄或工作樹檔案"
            );
            Ok(())
        }

        pub(in crate::harness_source) fn lock(&self) -> Result<WriteLock> {
            // Independent open file descriptions keep locks effective even between cloned Sources.
            let dir = File::from(openat(&*self.0, ".", OPEN_DIR, Mode::empty())?);
            flock(&dir, FlockOperation::NonBlockingLockExclusive)
                .context("另一個來源編輯作業正在儲存，請稍後再試")?;
            Ok(WriteLock(dir))
        }

        fn dir(&self, relative: &Path) -> Result<File> {
            let mut dir = self.0.try_clone()?;
            for part in relative.components() {
                let Component::Normal(name) = part else {
                    bail!("需要來源內的相對路徑")
                };
                dir = File::from(
                    openat(&dir, name, OPEN_DIR, Mode::empty())
                        .with_context(|| format!("無法開啟來源資料夾 {}", relative.display()))?,
                );
            }
            Ok(dir)
        }

        fn parent<'a>(&self, relative: &'a Path) -> Result<(File, &'a OsStr)> {
            let parent = relative.parent().context("來源檔案缺少上層目錄")?;
            let name = relative.file_name().context("來源路徑缺少檔名")?;
            Ok((self.dir(parent)?, name))
        }

        pub(in crate::harness_source) fn file(&self, relative: &Path) -> Result<File> {
            let (dir, name) = self.parent(relative)?;
            regular_file(&dir, name)
                .with_context(|| format!("無法開啟來源檔案 {}", relative.display()))
        }

        // The manager indexes snapshot keys byte-for-byte, even on a
        // case-insensitive filesystem where openat would accept aliases.
        pub(in crate::harness_source) fn check_spelling(&self, path: &Path) -> Result<()> {
            let normalized: PathBuf = path.components().collect();
            ensure!(
                path.as_os_str() == normalized.as_os_str(),
                "指令檔路徑須使用快照中的原始拼法：{}",
                path.display()
            );
            let mut directory = self.0.try_clone()?;
            let mut parts = path.iter().peekable();
            while let Some(name) = parts.next() {
                let mut entries = Dir::read_from(&directory)?;
                let exists = entries.try_fold(false, |found, entry| {
                    entry.map(|entry| {
                        found || entry.file_name().to_bytes() == name.as_encoded_bytes()
                    })
                })?;
                ensure!(exists, "請核對指令檔的路徑與大小寫：{}", path.display());
                if parts.peek().is_some() {
                    directory = File::from(openat(&directory, name, OPEN_DIR, Mode::empty())?);
                }
            }
            Ok(())
        }

        pub(in crate::harness_source) fn text(&self, relative: &Path) -> Result<String> {
            let mut raw = String::new();
            self.file(relative)?
                .read_to_string(&mut raw)
                .with_context(|| format!("無法讀取 UTF-8 檔案 {}", relative.display()))?;
            Ok(raw)
        }

        pub(in crate::harness_source) fn skill_paths(&self) -> Result<Vec<PathBuf>> {
            let skills = match openat(&*self.0, "skills", OPEN_DIR, Mode::empty()) {
                Ok(dir) => File::from(dir),
                Err(Errno::NOENT) => return Ok(Vec::new()),
                Err(err) => return Err(err).context("無法開啟 skills 目錄"),
            };
            let mut paths = Vec::new();
            for entry in Dir::read_from(&skills)? {
                let entry = entry?;
                let Ok(id) = entry.file_name().to_str() else {
                    continue;
                };
                if !valid_skill_id(id) {
                    continue;
                }
                let stat = statat(&skills, id, AtFlags::SYMLINK_NOFOLLOW)?;
                if FileType::from_raw_mode(stat.st_mode) != FileType::Directory {
                    continue;
                }
                let dir = openat(&skills, id, OPEN_DIR, Mode::empty())?;
                match statat(&dir, "SKILL.md", AtFlags::SYMLINK_NOFOLLOW) {
                    Ok(stat) if FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile => {
                        paths.push(Path::new("skills").join(id).join("SKILL.md"));
                    }
                    Ok(_) | Err(Errno::NOENT) => {}
                    Err(err) => return Err(err).with_context(|| format!("無法檢查技能 {id}")),
                }
            }
            paths.sort();
            Ok(paths)
        }

        pub(in crate::harness_source) fn replace(
            &self,
            relative: &Path,
            original: &str,
            updated: &str,
        ) -> Result<Option<String>> {
            let (dir, name) = self.parent(relative)?;
            let mut current = regular_file(&dir, name)?;
            let mut contents = String::new();
            current.read_to_string(&mut contents)?;
            ensure!(contents == original, CHANGED);
            if original == updated {
                return Ok(None);
            }
            let expected = current.metadata()?;
            ensure!(!expected.permissions().readonly(), "選取的來源檔案為唯讀");
            let replacement = Replacement::prepare(&dir, &current, updated)?;
            // Reopen from the checkout before touching the original directory entry.
            let (fresh_dir, _) = self.parent(relative)?;
            let earlier = dir.metadata()?;
            let fresh = fresh_dir.metadata()?;
            ensure!(
                earlier.dev() == fresh.dev() && earlier.ino() == fresh.ino(),
                CHANGED
            );
            let mut before_swap = regular_file(&fresh_dir, name)?;
            let observed = before_swap.metadata()?;
            ensure!(
                expected.dev() == observed.dev()
                    && expected.ino() == observed.ino()
                    && expected.ctime() == observed.ctime()
                    && expected.ctime_nsec() == observed.ctime_nsec(),
                CHANGED
            );
            contents.clear();
            before_swap.read_to_string(&mut contents)?;
            ensure!(contents == original, CHANGED);
            drop(before_swap);
            drop(current);
            replacement.install(relative, name, &expected, original)
        }
    }

    pub(super) fn regular_file(dir: &File, name: &OsStr) -> Result<File> {
        let file = File::from(openat(dir, name, OPEN_FILE, Mode::empty())?);
        ensure!(file.metadata()?.is_file(), "需要一般檔案");
        Ok(file)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        // Other tests fork Git processes, which can briefly inherit open file descriptors.
        // Create the fixture in a process running only this test so AT_NODELETEBUSY can
        // distinguish intentionally held files from files the test has closed.
        #[cfg(target_os = "macos")]
        fn delegate_to_isolated_process() -> bool {
            const CHILD: &str = "NOTE_SYNC_TEST_ISOLATED_CHECKOUT";
            let thread = std::thread::current();
            let name = thread.name().expect("named test thread");
            if std::env::var(CHILD).as_deref() == Ok(name) {
                return false;
            }
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", name])
                .env(CHILD, name)
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                output.status.success() && stdout.contains("1 passed"),
                "{name}: {stdout}{}",
                String::from_utf8_lossy(&output.stderr)
            );
            true
        }

        #[cfg(target_os = "macos")]
        #[test]
        fn late_writes_through_an_open_descriptor_remain_recoverable_across_saves() -> Result<()> {
            use std::io::Write;
            if delegate_to_isolated_process() {
                return Ok(());
            }
            let dir = tempfile::tempdir()?;
            let path = Path::new("role.md");
            let abs = dir.path().join(path);
            std::fs::write(&abs, "first")?;
            let mut writer = std::fs::OpenOptions::new().append(true).open(abs)?;
            let checkout = Checkout::open(dir.path())?;
            let warning = checkout
                .replace(path, "first", "second")?
                .expect("explain retained backup");
            assert!(checkout.replace(path, "second", "third")?.is_none());
            writer.write_all(b" plus a late edit")?;
            drop(writer);
            let files = std::fs::read_dir(dir.path())?
                .map(|entry| entry.map(|e| e.path()))
                .collect::<std::io::Result<Vec<_>>>()?;
            let backup = files
                .iter()
                .find(|f| f.extension() == Some(OsStr::new("bak")))
                .expect("the old open inode needs a recovery path");
            assert!(warning.contains(backup.canonicalize()?.to_str().unwrap()));
            assert_eq!(std::fs::read_to_string(backup)?, "first plus a late edit");
            assert_eq!(checkout.text(path)?, "third");
            assert_eq!(files.len(), 2);
            Ok(())
        }

        #[cfg(target_os = "macos")]
        #[test]
        fn saving_preserves_file_metadata_and_updates_contents() {
            use rustix::fs::{fgetxattr, fsetxattr, XattrFlags};
            use std::os::unix::fs::PermissionsExt;
            if delegate_to_isolated_process() {
                return;
            }
            let dir = tempfile::tempdir().unwrap();
            let path = Path::new("role.md");
            let abs = dir.path().join(path);
            std::fs::write(&abs, "before").unwrap();
            let current = File::open(&abs).unwrap();
            current
                .set_permissions(std::fs::Permissions::from_mode(0o640))
                .unwrap();
            let attr = "com.example.harness-metadata";
            fsetxattr(&current, attr, b"keep", XattrFlags::empty()).unwrap();
            drop(current);

            let checkout = Checkout::open(dir.path()).unwrap();
            checkout.replace(path, "before", "after").unwrap();
            let result = checkout.file(path).unwrap();
            let mut value = [0; 16];
            let length = fgetxattr(&result, attr, &mut value[..]).unwrap();
            assert_eq!(&value[..length], b"keep");
            assert_eq!(result.metadata().unwrap().mode() & 0o777, 0o640);
            assert_eq!(checkout.text(path).unwrap(), "after");
            assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        }

        #[test]
        fn dropping_guard_releases_lock_while_an_inherited_descriptor_stays_open() {
            let dir = tempfile::tempdir().unwrap();
            let source = Checkout::open(dir.path()).unwrap();
            let guard = source.lock().unwrap();
            let _inherited = guard.0.try_clone().unwrap();
            assert!(source.lock().is_err());
            drop(guard);
            let _next = source.lock().unwrap();
        }
    }
}

// The current distribution targets macOS. Keep other builds explicit about editor availability.
#[cfg(not(unix))]
pub(super) use unsupported::Checkout;

#[cfg(not(unix))]
mod unsupported {
    use anyhow::{bail, Result};
    use std::{
        fs::File,
        path::{Path, PathBuf},
    };
    #[derive(Clone, Debug)]
    pub(in crate::harness_source) struct Checkout;
    impl Checkout {
        pub(in crate::harness_source) fn open(_: &Path) -> Result<Self> {
            bail!("此平台未支援來源編輯")
        }
        pub(in crate::harness_source) fn check_source(&self, _: &Path) -> Result<()> {
            bail!("此平台未支援來源編輯")
        }
        pub(in crate::harness_source) fn lock(&self) -> Result<File> {
            bail!("此平台未支援來源編輯")
        }
        pub(in crate::harness_source) fn file(&self, _: &Path) -> Result<File> {
            bail!("此平台未支援來源編輯")
        }
        pub(in crate::harness_source) fn check_spelling(&self, _: &Path) -> Result<()> {
            bail!("此平台未支援來源編輯")
        }
        pub(in crate::harness_source) fn text(&self, _: &Path) -> Result<String> {
            bail!("此平台未支援來源編輯")
        }
        pub(in crate::harness_source) fn skill_paths(&self) -> Result<Vec<PathBuf>> {
            bail!("此平台未支援來源編輯")
        }
        pub(in crate::harness_source) fn replace(
            &self,
            _: &Path,
            _: &str,
            _: &str,
        ) -> Result<Option<String>> {
            bail!("此平台未支援來源編輯")
        }
    }
}

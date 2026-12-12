//! Resolve one component at a time and hold the parent descriptor through I/O.
use anyhow::{ensure, Context, Result};
use rustix::fs::{linkat, openat, unlinkat, AtFlags, Mode, OFlags};
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Component, Path};

pub(crate) fn directory(path: &Path) -> Result<File> {
    ensure!(path.is_absolute(), "資料夾必須為絕對路徑");
    #[cfg(target_os = "macos")]
    let expanded = path
        .strip_prefix("/var")
        .ok()
        .map(|p| Path::new("/private/var").join(p))
        .or_else(|| {
            path.strip_prefix("/tmp")
                .ok()
                .map(|p| Path::new("/private/tmp").join(p))
        });
    #[cfg(target_os = "macos")]
    let path = expanded.as_deref().unwrap_or(path);
    let mut dir = File::open("/")?;
    for part in path.components() {
        match part {
            Component::RootDir => continue,
            Component::Normal(name) => {
                dir = File::from(openat(
                    &dir,
                    name,
                    OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                    Mode::empty(),
                )?)
            }
            _ => anyhow::bail!("不接受相對或上層路徑"),
        }
    }
    Ok(dir)
}
pub(crate) fn regular(path: &Path) -> Result<File> {
    let parent = directory(path.parent().context("缺少目錄")?)?;
    let file = File::from(openat(
        &parent,
        path.file_name().context("缺少檔名")?,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
        Mode::empty(),
    )?);
    ensure!(file.metadata()?.is_file(), "僅支援一般檔案");
    Ok(file)
}
pub(crate) fn link(path: &Path) -> Result<std::path::PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    let parent = directory(path.parent().context("缺少目錄")?)?;
    let target =
        rustix::fs::readlinkat(&parent, path.file_name().context("缺少檔名")?, Vec::new())?;
    Ok(std::ffi::OsString::from_vec(target.into_bytes()).into())
}
pub(crate) fn digest(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    use std::fmt::Write as _;
    let mut out = String::with_capacity(64);
    for byte in Sha256::digest(bytes) {
        write!(&mut out, "{byte:02x}").expect("寫入字串不會失敗");
    }
    out
}
pub(crate) fn text(path: &Path, limit: u64) -> Result<String> {
    let file = regular(path)?;
    ensure!(file.metadata()?.len() <= limit, "檔案超過讀取上限");
    let mut text = String::new();
    file.take(limit + 1).read_to_string(&mut text)?;
    ensure!(text.len() as u64 <= limit, "讀取時檔案已變大");
    Ok(text)
}
pub(crate) fn create(dir: &File, name: &str, text: &str) -> std::io::Result<()> {
    if !matches!(Path::new(name).components().next(),Some(Component::Normal(n)) if n==name) {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    // Keep incomplete writes out of the Markdown index. linkat publishes only if
    // the destination is still vacant, even when another writer wins the race.
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let tmp = format!(
        ".harness-desktop-{}-{}.bak",
        std::process::id(),
        SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    );
    let mut file = File::from(openat(
        dir,
        tmp.as_str(),
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::RUSR | Mode::WUSR,
    )?);
    let result = (|| {
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        linkat(dir, tmp.as_str(), dir, name, AtFlags::empty())?;
        Ok(())
    })();
    let _ = unlinkat(dir, tmp.as_str(), AtFlags::empty());
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn workbench_snapshot_boundaries_and_anchored_parent() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("docs");
        let moved = d.path().join("old");
        let other = tempfile::tempdir().unwrap();
        std::fs::create_dir(&root).unwrap();
        let pinned = directory(&root).unwrap();
        std::fs::rename(&root, &moved).unwrap();
        std::os::unix::fs::symlink(other.path(), &root).unwrap();
        create(&pinned, "x.md", "value").unwrap();
        assert!(create(&pinned, "x.md", "overwritten").is_err());
        assert!(create(&pinned, "../bad", "bad").is_err());
        assert_eq!(text(&moved.join("x.md"), 5).unwrap(), "value");
        assert!(text(&moved.join("x.md"), 4).is_err());
        assert!(!other.path().join("x.md").exists());
        std::fs::write(other.path().join("x.md"), "untrusted").unwrap();
        assert!(text(&root.join("x.md"), 32).is_err());
    }
}

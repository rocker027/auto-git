//! Desktop preferences are separate from both the managed state and Note Sync.

use crate::harness_runtime::Scope;
use anyhow::{Context, Result};
use directories::ProjectDirs;
use serde::{de::DeserializeOwned, Serialize};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

fn preference_file(name: &str) -> Result<PathBuf> {
    let dirs = ProjectDirs::from("app", "Harness", "desktop").context("找不到使用者設定目錄")?;
    Ok(dirs.config_dir().join(name))
}

fn load<T: DeserializeOwned>(name: &str) -> Option<T> {
    serde_json::from_slice(&fs::read(preference_file(name).ok()?).ok()?).ok()
}

fn save(name: &str, value: impl Serialize) -> Result<()> {
    let path = preference_file(name)?;
    let dir = path.parent().context("設定目錄無效")?;
    fs::create_dir_all(dir)?;
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer(&mut temp, &value)?;
    temp.flush()?;
    temp.persist(path)?;
    Ok(())
}

pub fn preferred_source() -> Option<PathBuf> {
    load("source.json")
}

pub fn remember_source(source: &Path) -> Result<()> {
    save("source.json", source)
}

pub fn last_receipt() -> Option<(Scope, PathBuf)> {
    load("receipt.json")
}

// Two open copies can publish or roll back in either order. Only forget the
// matching receipt, without clearing a newer one saved by the other window.
fn with_receipt_lock(action: impl FnOnce() -> Result<()>) -> Result<()> {
    let path = preference_file("receipt.lock")?;
    fs::create_dir_all(path.parent().context("設定目錄無效")?)?;
    let lock = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;
    #[cfg(unix)]
    rustix::fs::flock(&lock, rustix::fs::FlockOperation::LockExclusive)?;
    action()
}

pub fn remember_receipt(scope: Scope, receipt: &Path) -> Result<()> {
    with_receipt_lock(|| save("receipt.json", (scope, receipt)))
}

pub fn forget_receipt_if(scope: Scope, receipt: &Path) -> Result<()> {
    with_receipt_lock(|| {
        if last_receipt().is_some_and(|(last_scope, path)| last_scope == scope && path == receipt) {
            fs::remove_file(preference_file("receipt.json")?)?;
        }
        Ok(())
    })
}

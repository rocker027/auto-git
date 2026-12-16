//! Desktop preferences are separate from both the managed state and Note Sync.

use crate::harness_runtime::Scope;
use anyhow::{ensure, Context, Result};
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{BufReader, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

fn preference_file(name: &str) -> Result<PathBuf> {
    let dirs = ProjectDirs::from("app", "Harness", "desktop").context("找不到使用者設定目錄")?;
    Ok(dirs.config_dir().join(name))
}

pub fn storage_watch_file() -> Result<PathBuf> {
    preference_file("storage-watch.json")
}

pub(crate) fn save(path: &Path, value: impl Serialize) -> Result<()> {
    let dir = path.parent().context("設定目錄無效")?;
    fs::create_dir_all(dir)?;
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer(&mut temp, &value)?;
    temp.flush()?;
    temp.persist(path)?;
    Ok(())
}

pub fn preferred_source() -> Option<PathBuf> {
    serde_json::from_slice(&fs::read(preference_file("source.json").ok()?).ok()?).ok()
}

pub fn remember_source(source: &Path) -> Result<()> {
    save(&preference_file("source.json")?, source)
}

type Transaction = (Scope, PathBuf);

#[derive(Default, Deserialize, Serialize)]
struct ReceiptPreference {
    latest: Option<Transaction>,
    // The manager orders applied receipts by their file modification time.
    // Keep the watermark after rollback so a delayed callback cannot repopulate it.
    applied_at: Option<SystemTime>,
}

#[derive(Deserialize)]
struct ManagerReceipt {
    status: String,
}

// The manager atomically replaces receipt.json, including upon rollback. Read
// both fields through one open descriptor to observe the same revision.
fn manager_receipt(file: fs::File) -> Result<(ManagerReceipt, SystemTime)> {
    let modified = file.metadata()?.modified()?;
    let receipt = serde_json::from_reader(BufReader::new(file))?;
    Ok((receipt, modified))
}

fn read_receipt(path: &Path) -> Result<ReceiptPreference> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Format {
        Current(ReceiptPreference),
        Legacy(Transaction),
    }
    let data = match fs::read(path) {
        Ok(data) => data,
        Err(error) if error.kind() == ErrorKind::NotFound => {
            return Ok(ReceiptPreference::default())
        }
        Err(error) => return Err(error.into()),
    };
    match serde_json::from_slice(&data)? {
        Format::Current(preference) => Ok(preference),
        Format::Legacy(transaction) => {
            let applied_at = match fs::File::open(&transaction.1) {
                Ok(file) => {
                    let (manager, modified) = manager_receipt(file)?;
                    if manager.status == "rolled_back" {
                        // An older desktop stored only the path. After rollback, the
                        // receipt mtime is the rollback time. Its transaction directory
                        // was created under the deployment lock before the next apply.
                        let directory = transaction.1.parent().context("交易收據路徑無效")?;
                        Some(fs::metadata(directory)?.created()?)
                    } else {
                        Some(modified)
                    }
                }
                Err(error) if error.kind() == ErrorKind::NotFound => None,
                Err(error) => return Err(error.into()),
            };
            Ok(ReceiptPreference {
                latest: Some(transaction),
                applied_at,
            })
        }
    }
}

pub fn last_receipt() -> Option<(Scope, PathBuf)> {
    read_receipt(&preference_file("receipt.json").ok()?)
        .ok()?
        .latest
}

fn update_receipt(
    path: &Path,
    update: impl FnOnce(&mut ReceiptPreference) -> Result<bool>,
) -> Result<()> {
    fs::create_dir_all(path.parent().context("設定目錄無效")?)?;
    let lock = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(path.with_extension("lock"))?;
    #[cfg(unix)]
    rustix::fs::flock(&lock, rustix::fs::FlockOperation::LockExclusive)?;
    let mut preference = read_receipt(path)?;
    if update(&mut preference)? {
        save(path, preference)?;
    }
    Ok(())
}

fn remember_at(path: &Path, scope: Scope, receipt: &Path) -> Result<()> {
    update_receipt(path, |current| {
        let (manager, applied_at) = manager_receipt(fs::File::open(receipt)?)?;
        if manager.status == "rolled_back" {
            return Ok(false);
        }
        ensure!(manager.status == "applied", "管理工具收據未登記為已套用");
        let transaction = (scope, receipt.to_owned());
        if let Some(previous) = current.applied_at {
            if previous > applied_at || (previous == applied_at && current.latest.is_none()) {
                return Ok(false);
            }
            if previous == applied_at {
                ensure!(
                    current.latest.as_ref() == Some(&transaction),
                    "兩筆收據的交易時間相同，請依交易收據路徑核對"
                );
                return Ok(false);
            }
        }
        current.applied_at = Some(applied_at);
        current.latest = Some(transaction);
        Ok(true)
    })
}

pub fn remember_receipt(scope: Scope, receipt: &Path) -> Result<()> {
    remember_at(&preference_file("receipt.json")?, scope, receipt)
}

fn forget_at(path: &Path, scope: Scope, receipt: &Path) -> Result<()> {
    update_receipt(path, |current| {
        if current
            .latest
            .as_ref()
            .is_some_and(|(last_scope, last_path)| *last_scope == scope && last_path == receipt)
        {
            current.latest = None;
            return Ok(true);
        }
        Ok(false)
    })
}

pub fn forget_receipt_if(scope: Scope, receipt: &Path) -> Result<()> {
    forget_at(&preference_file("receipt.json")?, scope, receipt)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, UNIX_EPOCH};

    fn write_receipt(path: &Path, second: u64, status: &str) -> Result<()> {
        let mut file = fs::File::create(path)?;
        write!(file, "{}", serde_json::json!({"status":status}))?;
        file.set_modified(UNIX_EPOCH + Duration::from_secs(second))?;
        Ok(())
    }

    #[test]
    fn delayed_callbacks_preserve_latest_transaction_including_after_rollback() -> Result<()> {
        let fixture = tempfile::tempdir()?;
        let preference = fixture.path().join("receipt.json");
        let older = fixture.path().join("a.json");
        let newer = fixture.path().join("b.json");
        write_receipt(&older, 100, "applied")?;
        write_receipt(&newer, 200, "applied")?;

        // An existing installation may still have just a [scope, path] pair.
        save(&preference, (Scope::Skills, &newer))?;
        remember_at(&preference, Scope::Instructions, &older)?;
        assert_eq!(
            read_receipt(&preference)?.latest,
            Some((Scope::Skills, newer.clone()))
        );
        forget_at(&preference, Scope::Instructions, &older)?;
        assert!(read_receipt(&preference)?.latest.is_some());

        let latest = fixture.path().join("c.json");
        write_receipt(&latest, 250, "applied")?;
        remember_at(&preference, Scope::Skills, &latest)?;
        remember_at(&preference, Scope::Skills, &newer)?;
        assert_eq!(
            read_receipt(&preference)?.latest,
            Some((Scope::Skills, latest.clone()))
        );
        write_receipt(&latest, 300, "rolled_back")?;
        forget_at(&preference, Scope::Skills, &latest)?;
        remember_at(&preference, Scope::Skills, &newer)?;
        remember_at(&preference, Scope::Skills, &latest)?;
        assert!(read_receipt(&preference)?.latest.is_none());
        Ok(())
    }

    #[test]
    fn migrating_a_rolled_back_legacy_receipt_keeps_a_later_publication() -> Result<()> {
        let fixture = tempfile::tempdir()?;
        let preference = fixture.path().join("receipt.json");
        let dir = fixture.path().join("transaction-one");
        fs::create_dir(&dir)?;
        let first = dir.join("receipt.json");
        let second = fixture.path().join("second.json");
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        save(&preference, (Scope::Instructions, &first))?;
        write_receipt(&first, now + 2, "rolled_back")?;
        write_receipt(&second, now + 1, "applied")?;
        forget_at(&preference, Scope::Instructions, &first)?;
        remember_at(&preference, Scope::Skills, &second)?;
        assert_eq!(
            read_receipt(&preference)?.latest,
            Some((Scope::Skills, second))
        );
        Ok(())
    }
}

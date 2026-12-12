use anyhow::{Context, Result};
use directories::ProjectDirs;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct FolderPolicy {
    pub folder: PathBuf,
    pub paused: bool,
    pub local_only: bool,
    pub interval_secs: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AppConfig {
    /// Watched note folder roots (absolute paths).
    pub folders: Vec<PathBuf>,
    /// How often to check each folder for changes.
    pub check_interval_secs: u64,
    /// Path to `git` executable.
    pub git_path: PathBuf,
    /// Path to `qmd` executable.
    pub qmd_path: PathBuf,
    /// Optional qmd collection filter (empty = all).
    pub qmd_collection: Option<String>,
    /// Max search hits.
    pub search_limit: usize,
    /// Skip auto-commit when working tree has staged changes.
    pub skip_if_staged: bool,
    /// Push each folder to its configured upstream after backing it up.
    /// Off unless the user turns it on; a config written before this field
    /// existed must still load, or the folder list would be lost.
    #[serde(default)]
    pub auto_push: bool,
    /// Existing roots continue backing up the entire work tree.
    #[serde(default)]
    pub notes_only: Vec<PathBuf>,
    #[serde(default)]
    pub pinned: Vec<PathBuf>,
    #[serde(default)]
    pub saved_searches: Vec<String>,
    #[serde(default)]
    pub notify_failures: bool,
    #[serde(default)]
    pub policies: Vec<FolderPolicy>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            folders: Vec::new(),
            check_interval_secs: 300,
            git_path: PathBuf::from("git"),
            qmd_path: PathBuf::from("qmd"),
            qmd_collection: None,
            search_limit: 10,
            skip_if_staged: true,
            auto_push: false,
            notes_only: Vec::new(),
            pinned: Vec::new(),
            saved_searches: Vec::new(),
            notify_failures: false,
            policies: Vec::new(),
        }
    }
}

impl AppConfig {
    pub fn policy(&self, folder: &Path) -> FolderPolicy {
        self.policies
            .iter()
            .find(|p| p.folder == folder)
            .cloned()
            .unwrap_or_else(|| FolderPolicy {
                folder: folder.to_owned(),
                ..Default::default()
            })
    }
    pub fn may_push(&self, folder: &Path) -> bool {
        let p = self.policy(folder);
        self.auto_push && self.folders.iter().any(|f| f == folder) && !p.local_only && !p.paused
    }
    pub fn interval(&self, folder: &Path) -> Duration {
        Duration::from_secs(
            self.policy(folder)
                .interval_secs
                .unwrap_or(self.check_interval_secs)
                .max(30),
        )
    }
    pub(crate) fn save_if_current(&self, expected: &Self) -> Result<()> {
        self.write_at(&Self::config_path()?, Some(expected))
    }
    pub fn check_interval(&self) -> Duration {
        Duration::from_secs(self.check_interval_secs.max(30))
    }

    pub fn config_path() -> Result<PathBuf> {
        let dirs = ProjectDirs::from("app", "NoteSync", "note-sync")
            .context("cannot resolve Application Support directory")?;
        Ok(dirs.config_dir().join("config.json"))
    }

    pub fn load() -> Result<Self> {
        let path = Self::config_path()?;
        if !path.exists() {
            return Ok(Self::default());
        }
        let raw =
            fs::read_to_string(&path).with_context(|| format!("read config {}", path.display()))?;
        let cfg: Self = serde_json::from_str(&raw).context("parse config.json")?;
        Ok(cfg)
    }

    pub fn save(&self) -> Result<()> {
        self.write_at(&Self::config_path()?, None)
    }

    fn write_at(&self, path: &Path, expected: Option<&Self>) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let lock = fs::File::options()
            .write(true)
            .create(true)
            .truncate(false)
            .open(path.with_extension("write.lock"))?;
        lock.try_lock().context("另一個視窗正在儲存設定，請重試")?;
        if let Some(expected) = expected {
            let current = match fs::read(path) {
                Ok(bytes) => serde_json::from_slice::<Self>(&bytes)?,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Self::default(),
                Err(e) => return Err(e.into()),
            };
            anyhow::ensure!(&current == expected, "設定已在別處變更，請重新讀取後再試。");
        }
        let raw = serde_json::to_string_pretty(self)?;
        use std::io::Write;
        let mut file =
            tempfile::NamedTempFile::new_in(path.parent().context("no config directory")?)?;
        file.write_all(raw.as_bytes())?;
        file.as_file().sync_all()?;
        file.persist(path)
            .with_context(|| format!("write config {}", path.display()))?;
        Ok(())
    }

    pub fn add_folder(&mut self, folder: PathBuf) {
        let folder = normalize_path(&folder);
        if !self.folders.iter().any(|f| f == &folder) {
            self.folders.push(folder);
        }
    }

    pub fn remove_folder(&mut self, folder: &Path) {
        self.folders.retain(|existing| existing != folder);
        self.policies.retain(|p| p.folder != folder);
        self.notes_only.retain(|existing| existing != folder);
        self.pinned
            .retain(|path| self.folders.iter().any(|root| path.starts_with(root)));
    }
}

fn normalize_path(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn default_interval_at_least_30s() {
        let cfg = AppConfig {
            check_interval_secs: 5,
            ..Default::default()
        };
        assert_eq!(cfg.check_interval(), Duration::from_secs(30));
    }

    #[test]
    fn config_written_before_auto_push_still_loads() {
        let old = r#"{
            "folders": ["/notes"],
            "check_interval_secs": 300,
            "git_path": "git",
            "qmd_path": "qmd",
            "qmd_collection": null,
            "search_limit": 10,
            "skip_if_staged": true
        }"#;
        let cfg: AppConfig = serde_json::from_str(old).unwrap();
        assert_eq!(cfg.folders, vec![PathBuf::from("/notes")]);
        assert!(!cfg.auto_push, "push stays off until the user turns it on");
        assert!(cfg.notes_only.is_empty() && cfg.pinned.is_empty());
        assert!(!AppConfig::default().auto_push);
    }

    #[test]
    fn add_folder_dedupes() {
        let dir = tempdir().unwrap();
        let mut cfg = AppConfig::default();
        cfg.add_folder(dir.path().to_path_buf());
        cfg.add_folder(dir.path().to_path_buf());
        assert_eq!(cfg.folders.len(), 1);
    }

    #[test]
    fn remove_folder_drops_the_chosen_path() {
        let kept = tempdir().unwrap();
        let dropped = tempdir().unwrap();
        let mut cfg = AppConfig::default();
        cfg.add_folder(kept.path().to_path_buf());
        cfg.add_folder(dropped.path().to_path_buf());
        let dropped_stored = cfg.folders[1].clone();
        cfg.notes_only.push(dropped_stored.clone());
        cfg.pinned.push(dropped_stored.join("old.md"));
        cfg.pinned.push(cfg.folders[0].join("kept.md"));
        cfg.remove_folder(&dropped_stored);
        assert!(cfg.notes_only.is_empty());
        assert_eq!(cfg.pinned, vec![cfg.folders[0].join("kept.md")]);
        assert_eq!(cfg.folders.len(), 1);
        assert_eq!(cfg.folders[0], fs::canonicalize(kept.path()).unwrap());
    }
    #[test]
    fn workbench_stale_settings() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("config.json");
        let old = AppConfig {
            auto_push: true,
            ..Default::default()
        };
        old.write_at(&path, None).unwrap();
        AppConfig::default().write_at(&path, Some(&old)).unwrap();
        assert!(old.write_at(&path, Some(&old)).is_err());
        assert!(
            !serde_json::from_slice::<AppConfig>(&fs::read(path).unwrap())
                .unwrap()
                .auto_push
        );
    }
}

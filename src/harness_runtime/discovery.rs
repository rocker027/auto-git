use super::Runtime;
use anyhow::{anyhow, bail, ensure, Context, Result};
use directories::BaseDirs;
use serde_json::Value;
use std::env;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub(super) fn is_hash(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

fn marker(contents: &str) -> Option<PathBuf> {
    let (_, rest) = contents.split_once("<!-- harness-managed:start -->")?;
    let (managed, _) = rest.split_once("<!-- harness-managed:end -->")?;
    let value = managed
        .lines()
        .find_map(|line| line.strip_prefix("HARNESS_DEPLOYMENT_ROOT: "))?;
    Some(PathBuf::from(value.trim()))
}

fn managed_root(candidate: &Path, state: &Path) -> Result<PathBuf> {
    ensure!(candidate.is_absolute(), "管理工具路徑必須是絕對路徑");
    let root = fs::canonicalize(candidate).context("找不到已登記的管理工具目錄")?;
    let releases = fs::canonicalize(state.join("releases")).context("找不到 harness 部署目錄")?;
    let digest = root
        .file_name()
        .and_then(|part| part.to_str())
        .unwrap_or_default();
    ensure!(
        root.parent() == Some(releases.as_path()) && is_hash(digest),
        "管理工具必須位於已管理的發行快照目錄"
    );
    let manifest: Value =
        serde_json::from_slice(&fs::read(root.join("release.json")).context("找不到發行清單")?)?;
    ensure!(
        manifest["hash"].as_str() == Some(digest),
        "發行清單與部署目錄版本不符"
    );
    let script = root.join("tools/harness.py");
    ensure!(
        script.is_file() && script.canonicalize()? == script,
        "發行快照缺少管理工具"
    );
    Ok(root)
}

fn tool_directories(home: &Path, inherited: &OsStr) -> Vec<PathBuf> {
    let mut dirs: Vec<_> = env::split_paths(inherited)
        .filter(|dir| dir.is_absolute())
        .collect();
    // Finder provides a minimal PATH. The manager also resolves tools such as
    // Node when constructing a full plan, so give every step the same search path.
    for dir in [
        home.join(".local/bin"),
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/usr/local/bin"),
        PathBuf::from("/usr/bin"),
        PathBuf::from("/bin"),
    ] {
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    dirs
}

pub(super) fn command_path(home: &Path) -> OsString {
    let inherited = env::var_os("PATH").unwrap_or_default();
    env::join_paths(tool_directories(home, &inherited)).unwrap_or(inherited)
}

fn find_python(home: &Path) -> Result<PathBuf> {
    let dirs = env::split_paths(&command_path(home)).collect::<Vec<_>>();
    for name in [
        "python3.14",
        "python3.13",
        "python3.12",
        "python3.11",
        "python3",
    ] {
        for dir in &dirs {
            let candidate = dir.join(name);
            if candidate.is_file()
                && Command::new(&candidate)
                    .args([
                        "-I",
                        "-B",
                        "-c",
                        "import sys; sys.exit(sys.version_info < (3, 11))",
                    ])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .is_ok_and(|status| status.success())
            {
                return Ok(candidate);
            }
        }
    }
    bail!("找不到 Python 3.11 以上版本，無法執行 harness 管理工具")
}

impl Runtime {
    pub fn discover() -> Result<Self> {
        let home = BaseDirs::new()
            .ok_or_else(|| anyhow!("找不到使用者家目錄"))?
            .home_dir()
            .canonicalize()?;
        let state = home.join(".local/state/harness/runtime");
        let root = if let Some(value) =
            env::var_os("HARNESS_DEPLOYMENT_ROOT").filter(|v| !v.is_empty())
        {
            managed_root(Path::new(&value), &state)?
        } else {
            let files = [
                ".codex/AGENTS.md",
                ".claude/CLAUDE.md",
                ".gemini/GEMINI.md",
                ".cursor/rules/90-harness-profile.mdc",
            ];
            let mut last_error = None;
            let root = files
                .iter()
                .filter_map(|file| marker(&fs::read_to_string(home.join(file)).ok()?))
                .find_map(|candidate| match managed_root(&candidate, &state) {
                    Ok(root) => Some(root),
                    Err(error) => {
                        last_error = Some(error);
                        None
                    }
                });
            root.ok_or_else(|| last_error.unwrap_or_else(|| anyhow!("找不到本機 harness 部署登記。請先安裝 harness 或設定 HARNESS_DEPLOYMENT_ROOT")))?
        };
        let python = find_python(&home)?;
        Ok(Self {
            root,
            home,
            state,
            python,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finder_path_includes_manager_dependencies_and_preserves_explicit_tools() {
        let dirs = tool_directories(
            Path::new("/fixture"),
            OsStr::new("/usr/bin:/bin:/custom:/bin:./local"),
        );
        assert!(dirs.starts_with(&[
            PathBuf::from("/usr/bin"),
            PathBuf::from("/bin"),
            PathBuf::from("/custom")
        ]));
        for dir in ["/fixture/.local/bin", "/opt/homebrew/bin", "/usr/local/bin"] {
            assert!(dirs.contains(&PathBuf::from(dir)));
        }
        assert!(dirs.iter().all(|dir| dir.is_absolute()));
    }

    #[test]
    fn markers_outside_managed_block_are_ignored() {
        let fake = "HARNESS_DEPLOYMENT_ROOT: /outside\n";
        assert!(marker(fake).is_none());
        assert_eq!(marker(&format!("{fake}<!-- harness-managed:start -->\nHARNESS_DEPLOYMENT_ROOT: /inside\n<!-- harness-managed:end -->\n{fake}")), Some(PathBuf::from("/inside")));
    }

    #[test]
    fn checkout_is_never_an_execution_root() {
        let tmp = tempfile::tempdir().unwrap();
        let state = tmp.path().join("state");
        fs::create_dir_all(state.join("releases")).unwrap();
        let checkout = tmp.path().join("repo");
        fs::create_dir(&checkout).unwrap();
        assert!(managed_root(&checkout, &state).is_err());
    }
}

//! PATH for command-line tools started from the app.

use std::env;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

pub(crate) fn tool_directories(home: &Path, inherited: &OsStr) -> Vec<PathBuf> {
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

pub(crate) fn command_path(home: &Path) -> OsString {
    let inherited = env::var_os("PATH").unwrap_or_default();
    env::join_paths(tool_directories(home, &inherited)).unwrap_or(inherited)
}

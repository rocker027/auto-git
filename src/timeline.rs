//! Local-only change summaries from NUL-delimited Git records.
use crate::git_ops::run_git;
use anyhow::{ensure, Context, Result};
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub(crate) struct Change {
    pub action: char,
    pub path: PathBuf,
    pub from: Option<PathBuf>,
}
impl Change {
    pub fn caption(&self) -> String {
        let verb = match self.action {
            'A' => "新增",
            'D' => "刪除",
            'R' => "改名",
            'C' => "複製",
            _ => "修改",
        };
        if let Some(old) = &self.from {
            format!("{verb}　{} → {}", old.display(), self.path.display())
        } else {
            format!("{verb}　{}", self.path.display())
        }
    }
}
#[derive(Clone, Debug)]
pub(crate) struct Entry {
    pub rev: String,
    pub secs: u64,
    pub when: String,
    pub changes: Vec<Change>,
}
fn path(raw: &[u8]) -> Result<PathBuf> {
    let p = PathBuf::from(OsStr::from_bytes(raw));
    ensure!(
        !p.as_os_str().is_empty()
            && p.components()
                .all(|c| matches!(c, std::path::Component::Normal(_))),
        "歷史包含無效路徑"
    );
    Ok(p)
}

pub(crate) fn history(
    git: &Path,
    dir: &Path,
    limit: usize,
    file: Option<&OsStr>,
) -> Result<Vec<Entry>> {
    let n = format!("-n{limit}");
    let mut args: Vec<&OsStr> = [
        "--literal-pathspecs",
        "log",
        &n,
        "--no-ext-diff",
        "--no-textconv",
        "--find-renames",
        "--name-status",
        "-z",
        "--diff-merges=first-parent",
        "--date=format-local:%Y-%m-%d %H:%M",
        "--format=%H%x09%ct%x09%cd",
    ]
    .into_iter()
    .map(OsStr::new)
    .collect();
    if let Some(name) = file {
        args.extend([
            OsStr::new("--follow"),
            OsStr::new("--diff-filter=ACMRT"),
            OsStr::new("--"),
            name,
        ]);
    } else {
        args.extend([OsStr::new("--first-parent"), OsStr::new("--")]);
    }
    let output = run_git(git, dir, &args)?;
    ensure!(
        output.status.success(),
        "git log: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    parse(&output.stdout)
}

fn parse(bytes: &[u8]) -> Result<Vec<Entry>> {
    let mut parts = bytes.split(|b| *b == 0).peekable();
    let mut rows = Vec::new();
    while let Some(raw) = parts.next() {
        if raw.is_empty() {
            continue;
        }
        let header = std::str::from_utf8(raw)?.trim_start_matches('\n');
        let mut fields = header.splitn(3, '\t');
        let rev = fields.next().context("缺少版本")?;
        ensure!(
            matches!(rev.len(), 40 | 64) && rev.bytes().all(|b| b.is_ascii_hexdigit()),
            "無效的 Git 版本"
        );
        let secs = fields.next().context("缺少時間")?.parse()?;
        let when = fields.next().context("缺少日期")?.to_owned();
        let mut changes = Vec::new();
        while let Some(next) = parts.peek() {
            let status = next.strip_prefix(b"\n").unwrap_or(next);
            if status.is_empty() || status.contains(&b'\t') {
                break;
            }
            let action = status[0] as char;
            ensure!("ACDMRTUXB".contains(action), "無效的 Git 變更");
            parts.next();
            let first = path(parts.next().context("缺少路徑")?)?;
            let (from, path) = if matches!(action, 'C' | 'R') {
                (Some(first), path(parts.next().context("缺少新路徑")?)?)
            } else {
                (None, first)
            };
            changes.push(Change { action, path, from });
        }
        rows.push(Entry {
            rev: rev.into(),
            secs,
            when,
            changes,
        });
    }
    Ok(rows)
}

pub(crate) fn blob(git: &Path, folder: &Path, rev: &str, path: &Path) -> Result<String> {
    ensure!(
        rev.bytes().all(|b| b.is_ascii_hexdigit() || b == b'^') && !rev.is_empty(),
        "無效的版本"
    );
    let mut object = OsString::from_vec(format!("{rev}:").into_bytes());
    object.push(path);
    let size = run_git(
        git,
        folder,
        &[OsStr::new("cat-file"), OsStr::new("-s"), &object],
    )?;
    ensure!(size.status.success(), "找不到這份歷史檔案");
    ensure!(
        std::str::from_utf8(&size.stdout)?.trim().parse::<u64>()? <= 16 * 1024 * 1024,
        "版本超過 16 MiB，無法在此預覽"
    );
    let out = run_git(
        git,
        folder,
        &[OsStr::new("cat-file"), OsStr::new("blob"), &object],
    )?;
    ensure!(out.status.success(), "讀取歷史內容失敗");
    String::from_utf8(out.stdout).context("此版本不是 UTF-8 文字")
}

//! Browse committed history even after a note has disappeared from the sidebar.
use super::*;
use crate::{history, history_view, safe_files, timeline};
use anyhow::{ensure, Result};
use std::sync::mpsc::TryRecvError;

#[derive(Clone, Copy, PartialEq)]
enum Filter {
    All,
    Deleted,
    Renamed,
    Local,
}
#[derive(Clone)]
enum Origin {
    Git(String),
    Local,
    Conflict(String),
}
#[derive(Clone)]
struct Item {
    label: String,
    path: PathBuf,
    origin: Origin,
    filter: Filter,
}
struct Group {
    caption: String,
    items: Vec<Item>,
    other: Vec<String>,
}
struct Reading {
    item: Item,
    text: String,
    current: Option<String>,
}
type Background<T> = Receiver<Result<T>>;
pub(super) struct Recovery {
    root: PathBuf,
    limit: usize,
    filter: Filter,
    groups: Vec<Group>,
    loading: Option<Background<Vec<Group>>>,
    reading: Option<Reading>,
    pending: Option<Background<Reading>>,
    compare: bool,
    notice: String,
}
fn job<T: Send + 'static>(work: impl FnOnce() -> Result<T> + Send + 'static) -> Background<T> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(work());
    });
    rx
}
fn poll<T>(slot: &mut Option<Background<T>>) -> Option<Result<T>> {
    let r = match slot.as_ref()?.try_recv() {
        Ok(r) => r,
        Err(TryRecvError::Empty) => return None,
        Err(_) => Err(anyhow::anyhow!("讀取意外中止，請重新整理")),
    };
    *slot = None;
    Some(r)
}
fn backups(root: &Path, dir: &Path, items: &mut Vec<Item>) -> Result<()> {
    let directory = safe_files::directory(dir)?;
    for entry in rustix::fs::Dir::read_from(&directory)? {
        let entry = entry?;
        let Ok(name) = entry.file_name().to_str() else {
            continue;
        };
        let path = dir.join(name);
        if entry.file_type() == rustix::fs::FileType::Directory
            && !name.starts_with('.')
            && !matches!(name, "target" | "node_modules")
        {
            backups(root, &path, items)?;
        } else if name.starts_with(".harness-desktop-")
            && name.ends_with(".bak")
            && entry.file_type() == rustix::fs::FileType::RegularFile
        {
            let relative = path.strip_prefix(root)?.to_path_buf();
            items.push(Item {
                label: format!("儲存備份　{}", relative.display()),
                path: relative,
                origin: Origin::Local,
                filter: Filter::Local,
            });
        }
    }
    Ok(())
}
fn collect(git: &Path, root: &Path, limit: usize, conflict: Option<Item>) -> Result<Vec<Group>> {
    let mut items: Vec<_> = conflict.into_iter().collect();
    let mut groups = Vec::new();
    if let Err(e) = backups(root, root, &mut items) {
        groups.push(Group {
            caption: format!("部分本機備份無法列出：{e}"),
            items: vec![],
            other: vec![],
        });
    }
    let valid = crate::git_ops::is_git_repo(git, root)
        && crate::git_ops::outer_repo_root(git, root)?.is_none();
    let tip = if valid {
        let out = crate::git_ops::run_git(git, root, &["rev-parse", "--verify", "-q", "HEAD"])?;
        if out.status.success() {
            Some(String::from_utf8(out.stdout)?.trim().to_owned())
        } else {
            None
        }
    } else {
        None
    };
    if let Some(hash) = &tip {
        let deleted = crate::git_ops::run_git(
            git,
            root,
            &[
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--no-renames",
                "--diff-filter=D",
                "--name-only",
                "-z",
                hash,
                "--",
            ],
        )?;
        if deleted.status.success() {
            for raw in deleted.stdout.split(|b| *b == 0).filter(|p| !p.is_empty()) {
                use std::os::unix::ffi::OsStrExt;
                let path = PathBuf::from(std::ffi::OsStr::from_bytes(raw));
                if crate::notes::is_markdown(&path) {
                    items.push(Item {
                        label: format!("尚未提交的刪除　{}", path.display()),
                        path,
                        filter: Filter::Deleted,
                        origin: Origin::Git(hash.clone()),
                    });
                }
            }
        }
    }
    if !items.is_empty() {
        groups.push(Group {
            caption: "本機待復原".into(),
            items,
            other: vec![],
        });
    }
    if tip.is_none() {
        return Ok(groups);
    }
    for entry in timeline::history(git, root, limit, None)? {
        let mut items = Vec::new();
        let mut other = Vec::new();
        for c in entry.changes {
            if !crate::notes::is_markdown(&c.path) {
                other.push(c.caption());
                continue;
            }
            let (filter, rev) = match c.action {
                'D' => (Filter::Deleted, format!("{}^", entry.rev)),
                'R' => (Filter::Renamed, entry.rev.clone()),
                _ => (Filter::All, entry.rev.clone()),
            };
            items.push(Item {
                label: c.caption(),
                path: c.path,
                origin: Origin::Git(rev),
                filter,
            });
        }
        if !items.is_empty() || !other.is_empty() {
            groups.push(Group {
                caption: format!("{} · {:.8} · {} 則筆記", entry.when, entry.rev, items.len()),
                items,
                other,
            });
        }
    }
    Ok(groups)
}
fn read(git: &Path, root: &Path, item: Item) -> Result<Reading> {
    ensure!(
        item.path
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_))),
        "歷史路徑無效"
    );
    let path = root.join(&item.path);
    let text = match &item.origin {
        Origin::Git(rev) => timeline::blob(git, root, rev, &item.path)?,
        Origin::Local => safe_files::text(&path, 16 * 1024 * 1024)?,
        Origin::Conflict(text) => text.clone(),
    };
    let current = if matches!(item.origin, Origin::Local) {
        None
    } else {
        safe_files::text(&path, 16 * 1024 * 1024).ok()
    };
    Ok(Reading {
        item,
        text,
        current,
    })
}
impl NoteSyncApp {
    pub(super) fn open_recovery(&mut self, root: PathBuf, deleted: bool) {
        self.recovery = Some(Recovery {
            root,
            limit: 50,
            filter: if deleted {
                Filter::Deleted
            } else {
                Filter::All
            },
            groups: vec![],
            loading: None,
            reading: None,
            pending: None,
            compare: false,
            notice: String::new(),
        });
        self.load_recovery();
    }
    fn load_recovery(&mut self) {
        let Some(r) = &mut self.recovery else { return };
        r.groups.clear();
        r.notice.clear();
        r.reading = None;
        r.pending = None;
        let conflict = self
            .editor
            .as_ref()
            .filter(|e| e.has_conflict || e.is_unreadable)
            .and_then(|e| {
                let path = e.path.strip_prefix(&r.root).ok()?.to_owned();
                Some(Item {
                    label: format!("編輯衝突　{}", path.display()),
                    path,
                    origin: Origin::Conflict(e.text.clone()),
                    filter: Filter::Local,
                })
            });
        let root = r.root.clone();
        let limit = r.limit;
        let git = self.config.lock().unwrap().git_path.clone();
        r.loading = Some(job(move || collect(&git, &root, limit, conflict)));
    }
    pub(super) fn show_recovery(&mut self, ctx: &egui::Context) {
        let roots = self.folders();
        let Some(r) = &mut self.recovery else { return };
        if !roots.contains(&r.root) {
            self.recovery = None;
            return;
        }
        if let Some(result) = poll(&mut r.loading) {
            match result {
                Ok(v) => r.groups = v,
                Err(e) => r.notice = format!("歷史載入失敗：{e:#}"),
            }
        }
        if let Some(result) = poll(&mut r.pending) {
            match result {
                Ok(v) => r.reading = Some(v),
                Err(e) => r.notice = format!("無法預覽：{e:#}"),
            }
        }
        let mut close = false;
        let mut reload = false;
        let modal = egui::Modal::new(Id::new("recovery")).show(ctx, |ui| {
            ui.set_width((ctx.screen_rect().width() - 72.).clamp(220., 850.));
            ui.horizontal_wrapped(|ui| {
                ui.heading("備份時間軸與復原");
                close = ui.button("關閉").clicked();
            });
            let before = r.root.clone();
            egui::ComboBox::from_id_salt("recovery-root")
                .selected_text(r.root.display().to_string())
                .show_ui(ui, |ui| {
                    for root in &roots {
                        ui.selectable_value(&mut r.root, root.clone(), root.display().to_string());
                    }
                });
            if before != r.root {
                r.limit = 50;
                reload = true;
                return;
            }
            ui.horizontal_wrapped(|ui| {
                for (filter, title) in [
                    (Filter::All, "全部"),
                    (Filter::Deleted, "已刪除"),
                    (Filter::Renamed, "已改名"),
                    (Filter::Local, "衝突與儲存備份"),
                ] {
                    if ui.selectable_value(&mut r.filter, filter, title).changed() {
                        r.reading = None;
                        r.pending = None;
                    }
                }
                if ui
                    .add_enabled(r.loading.is_none(), egui::Button::new("重新整理"))
                    .clicked()
                {
                    reload = true;
                }
            });
            if r.loading.is_some() || r.pending.is_some() {
                ui.spinner();
                ctx.request_repaint_after(Duration::from_millis(50));
            }
            if !r.notice.is_empty() {
                ui.label(&r.notice);
            }
            let height = ctx.screen_rect().height();
            if let Some(v) = &r.reading {
                ui.label(&v.item.label);
                let mut back = false;
                ui.horizontal_wrapped(|ui| {
                    back = ui.button("回清單").clicked();
                    if v.current.is_some() {
                        ui.checkbox(&mut r.compare, "比較磁碟內容");
                    }
                    if ui.button("複製文字").clicked() {
                        ctx.copy_text(v.text.clone());
                    }
                    if ui
                        .add_enabled(
                            !self.scheduler.is_running(),
                            egui::Button::new("另存副本到根目錄"),
                        )
                        .clicked()
                    {
                        let dest = if matches!(v.item.origin, Origin::Local) {
                            r.root.join("復原筆記.md")
                        } else {
                            r.root.join(v.item.path.file_name().unwrap_or_default())
                        };
                        match history::save_as_new_note(
                            &dest,
                            &chrono::Local::now().format("%Y%m%d-%H%M%S").to_string(),
                            &v.text,
                        ) {
                            Ok(path) => {
                                r.notice = format!("已另存 {}", path.display());
                                self.rescan_queued = true;
                                self.last_saved.insert(r.root.clone(), SystemTime::now());
                            }
                            Err(e) => r.notice = format!("另存失敗：{e:#}"),
                        }
                    }
                });
                ui.allocate_ui(egui::vec2(ui.available_width(), height * 0.42), |ui| {
                    if let Some(current) = v.current.as_ref().filter(|_| r.compare) {
                        history_view::show_diff(ui, current, &v.text);
                    } else {
                        egui::ScrollArea::vertical()
                            .max_height(height * 0.42)
                            .show(ui, |ui| {
                                ui.monospace(&v.text);
                            });
                    }
                });
                if back {
                    r.reading = None
                }
            } else if r.loading.is_none() {
                let mut selected = None;
                egui::ScrollArea::vertical()
                    .max_height(height * 0.48)
                    .show(ui, |ui| {
                        let mut any = false;
                        for group in &r.groups {
                            let visible =
                                |item: &&Item| r.filter == Filter::All || r.filter == item.filter;
                            if r.filter != Filter::All && !group.items.iter().any(|i| visible(&i)) {
                                continue;
                            }
                            any = true;
                            ui.strong(&group.caption);
                            if r.filter == Filter::All && !group.other.is_empty() {
                                ui.push_id(&group.caption, |ui| {
                                    ui.collapsing(
                                        format!("其他 {} 個檔案的本機摘要", group.other.len()),
                                        |ui| {
                                            for item in &group.other {
                                                ui.label(item);
                                            }
                                        },
                                    );
                                });
                            }
                            for item in group.items.iter().filter(visible) {
                                if ui.selectable_label(false, &item.label).clicked() {
                                    selected = Some(item.clone());
                                }
                            }
                        }
                        if !any {
                            ui.label("目前範圍沒有符合的筆記。");
                        }
                    });
                if ui
                    .button(format!("載入更早 50 筆（目前查最近 {} 筆提交）", r.limit))
                    .clicked()
                {
                    r.limit += 50;
                    reload = true;
                }
                if let Some(item) = selected {
                    let git = self.config.lock().unwrap().git_path.clone();
                    let root = r.root.clone();
                    r.notice.clear();
                    r.pending = Some(job(move || read(&git, &root, item)));
                }
            }
        });
        if close || modal.should_close() {
            self.recovery = None
        } else if reload {
            self.load_recovery()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn workbench_deleted_and_backup_are_recoverable() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        let git = Path::new("git");
        let run = |a: &[&str]| {
            assert!(crate::git_ops::run_git(git, root, a)
                .unwrap()
                .status
                .success())
        };
        run(&["init"]);
        run(&["config", "user.name", "Test"]);
        run(&["config", "user.email", "t@example.com"]);
        let path = root.join("被刪除.md");
        std::fs::write(&path, "original").unwrap();
        run(&["add", "."]);
        run(&["commit", "-m", "create"]);
        std::fs::remove_file(&path).unwrap();
        for committed in [false, true] {
            if committed {
                run(&["commit", "-am", "delete"]);
            }
            let groups = collect(git, root, 50, None).unwrap();
            let item = groups
                .into_iter()
                .flat_map(|g| g.items)
                .find(|i| i.filter == Filter::Deleted)
                .unwrap();
            assert_eq!(read(git, root, item).unwrap().text, "original");
            assert!(!path.exists());
        }
        std::fs::write(root.join(".harness-desktop-1-1.bak"), "later").unwrap();
        let item = collect(git, root, 50, None)
            .unwrap()
            .remove(0)
            .items
            .remove(0);
        assert_eq!(read(git, root, item).unwrap().text, "later");
    }
}

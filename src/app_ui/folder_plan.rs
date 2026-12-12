//! Read-only folder preview. Configuration changes only after confirmation.
use super::NoteSyncApp;
use crate::git_ops;
use eframe::egui;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

#[derive(Default)]
struct Preview {
    markdown: Vec<PathBuf>,
    attachments: Vec<PathBuf>,
    other: Vec<PathBuf>,
    ignored: Vec<PathBuf>,
}

pub(super) struct FolderPlan {
    path: PathBuf,
    notes_only: bool,
    pending: Option<Receiver<Result<Preview, String>>>,
    result: Option<Result<Preview, String>>,
}

impl FolderPlan {
    fn start(path: PathBuf, notes_only: bool, git: PathBuf) -> Self {
        let (tx, rx) = mpsc::channel();
        let scan_path = path.clone();
        std::thread::spawn(move || {
            let _ = tx.send(preview(&git, &scan_path).map_err(|err| format!("{err:#}")));
        });
        Self {
            path,
            notes_only,
            pending: Some(rx),
            result: None,
        }
    }

    fn poll(&mut self) {
        let Some(rx) = &self.pending else { return };
        match rx.try_recv() {
            Ok(result) => {
                self.result = Some(result);
                self.pending = None;
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.result = Some(Err("預覽意外中止，請重新查詢。".into()));
                self.pending = None;
            }
            Err(mpsc::TryRecvError::Empty) => {}
        }
    }
}

impl NoteSyncApp {
    pub(super) fn preview_folder(&mut self, path: PathBuf) {
        let path = match path.canonicalize() {
            Ok(path) if path.is_dir() => path,
            _ => {
                self.folder_error = "無法讀取這個資料夾。".into();
                return;
            }
        };
        let config = self.config.lock().unwrap();
        if config.folders.contains(&path) {
            return;
        }
        if config
            .folders
            .iter()
            .any(|root| root.starts_with(&path) || path.starts_with(root))
        {
            self.folder_error = "這個位置與現有備份資料夾重疊，請選擇獨立的資料夾。".into();
            return;
        }
        let notes_only = self
            .hub_folder
            .as_ref()
            .and_then(|hub| hub.canonicalize().ok())
            .as_ref()
            != Some(&path);
        self.folder_plan = Some(FolderPlan::start(path, notes_only, config.git_path.clone()));
        self.folder_error.clear();
    }

    pub(super) fn show_folder_plan(&mut self, ctx: &egui::Context) {
        let Some(plan) = &mut self.folder_plan else {
            return;
        };
        plan.poll();
        if plan.pending.is_some() {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        let mut accept = false;
        let mut retry = false;
        let mut cancel = false;
        let response = egui::Modal::new(egui::Id::new("add-folder-preview")).show(ctx, |ui| {
            ui.set_width((ctx.screen_rect().width()-72.0).clamp(240.0,520.0));
            ui.heading("確認備份範圍");
            let path = plan.path.display().to_string();
            ui.add(egui::Label::new(&path).truncate()).on_hover_text(path);
            if plan.pending.is_some() {
                ui.horizontal(|ui| { ui.spinner(); ui.label("正在讀取檔案與 Git 忽略規則…"); });
            }
            match &plan.result {
                Some(Ok(preview)) => {
                    ui.label(format!("Markdown {} 個 · 附件 {} 個 · 其他 {} 個 · Git 忽略的筆記 {} 個",
                        preview.markdown.len(), preview.attachments.len(), preview.other.len(), preview.ignored.len()));
                    ui.radio_value(&mut plan.notes_only, true, "僅筆記與附件");
                    ui.small("包含 Markdown、PNG、JPEG、GIF、WebP、SVG、PDF。略過隱藏路徑、target 與 node_modules。");
                    ui.radio_value(&mut plan.notes_only, false, "整個 Git 儲存庫");
                    ui.small("未追蹤且被 Git 忽略的檔案不會備份。推送會傳送目前分支的提交，可能包含其他檔案與既有歷史。");
                    if self.config.lock().unwrap().auto_push {
                        ui.colored_label(ui.visuals().warn_fg_color, "已開啟自動推送，下次備份時會推送到已設定的上游。");
                    }
                    egui::CollapsingHeader::new("查看檔名").show(ui, |ui| {
                        egui::ScrollArea::vertical().max_height((ctx.screen_rect().height()-360.0).clamp(60.0,180.0)).show(ui, |ui| {
                            for (label, paths) in [("Markdown", &preview.markdown), ("附件", &preview.attachments),
                                ("其他", &preview.other), ("已忽略", &preview.ignored)] {
                                for path in paths {
                                    ui.label(format!("{label}　{}", path.display()));
                                }
                            }
                        });
                    });
                    accept = ui.button("確認加入備份").clicked();
                }
                Some(Err(error)) => {
                    ui.colored_label(ui.visuals().error_fg_color, error);
                    retry = ui.button("重新查詢").clicked();
                }
                None => {}
            }
            if !self.folder_error.is_empty() {
                ui.colored_label(ui.visuals().error_fg_color, &self.folder_error);
            }
            cancel = ui.button("取消").clicked();
        });
        if cancel || response.should_close() {
            self.folder_plan = None;
        } else if retry {
            let git = self.config.lock().unwrap().git_path.clone();
            self.folder_plan = Some(FolderPlan::start(plan.path.clone(), plan.notes_only, git));
        } else if accept {
            let path = plan.path.clone();
            let notes_only = plan.notes_only;
            // Another completed request may already have added this folder.
            if self.config.lock().unwrap().folders.contains(&path) {
                self.folder_plan = None;
                return;
            }
            if self.try_update_config(|config| {
                anyhow::ensure!(
                    path.is_dir() && path.canonicalize()? == path,
                    "資料夾位置已變更，請取消後重新選擇。"
                );
                anyhow::ensure!(
                    !config
                        .folders
                        .iter()
                        .any(|other| path.starts_with(other) || other.starts_with(&path)),
                    "清單已變更，請重新確認備份範圍。"
                );
                // Store exactly the approved path in both lists, even if a symlink changes later.
                config.folders.push(path.clone());
                config.notes_only.retain(|p| p != &path);
                if notes_only {
                    config.notes_only.push(path);
                }
                Ok(())
            }) {
                self.document.invalidate();
                self.rescan();
                self.folder_plan = None;
                if !self.scheduler.is_paused() {
                    self.scheduler.request_now();
                }
            }
        }
    }
}

fn preview(git: &Path, path: &Path) -> anyhow::Result<Preview> {
    use anyhow::{bail, Context};
    let temporary;
    let git_dir = if git_ops::is_git_repo(git, path) {
        if let Some(root) = git_ops::outer_repo_root(git, path)? {
            bail!(
                "這個資料夾位於 {} 內，請加入 Git 儲存庫根目錄。",
                root.display()
            );
        }
        None
    } else {
        temporary = tempfile::tempdir()?;
        let output = Command::new(git)
            .args(["init", "--quiet"])
            .current_dir(temporary.path())
            .output()?;
        anyhow::ensure!(output.status.success(), "無法建立隔離 Git 預覽");
        Some(temporary.path().join(".git"))
    };
    let list = |ignored: bool| -> anyhow::Result<Vec<PathBuf>> {
        let mut command = Command::new(git);
        if let Some(git_dir) = &git_dir {
            command
                .arg("--git-dir")
                .arg(git_dir)
                .arg("--work-tree")
                .arg(path);
        }
        command
            .current_dir(path)
            .args(["ls-files", "-z", "--exclude-standard", "--others"]);
        if ignored {
            command.arg("--ignored");
        } else {
            command.arg("--cached");
        }
        let output = command.output().context("讀取 Git 檔案範圍")?;
        anyhow::ensure!(
            output.status.success(),
            "Git 預覽失敗 {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
        let mut paths = Vec::new();
        for raw in output
            .stdout
            .split(|byte| *byte == 0)
            .filter(|raw| !raw.is_empty())
        {
            #[cfg(unix)]
            let path = {
                use std::os::unix::ffi::OsStrExt;
                PathBuf::from(std::ffi::OsStr::from_bytes(raw))
            };
            #[cfg(not(unix))]
            let path = PathBuf::from(String::from_utf8_lossy(raw).as_ref());
            paths.push(path);
        }
        paths.sort();
        paths.dedup();
        Ok(paths)
    };
    let mut result = Preview::default();
    for relative in list(false)? {
        let name = relative.file_name().unwrap_or_default().to_string_lossy();
        if name.starts_with(".harness-desktop-")
            && (name.ends_with(".bak") || name.ends_with(".bak.check"))
        {
            continue;
        }
        if path.join(&relative).join(".git").exists() {
            bail!("內含獨立 Git 儲存庫 {}，請分開加入。", relative.display());
        }
        if git_ops::is_note_asset(&relative) {
            if is_markdown(&relative) {
                result.markdown.push(relative);
            } else {
                result.attachments.push(relative);
            }
        } else {
            result.other.push(relative);
        }
    }
    result.ignored = list(true)?
        .into_iter()
        .filter(|path| is_markdown(path))
        .collect();
    Ok(result)
}

fn is_markdown(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            extension.eq_ignore_ascii_case("md") || extension.eq_ignore_ascii_case("markdown")
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn preview_is_read_only_and_respects_ignore_rules() {
        let dir = tempfile::tempdir().unwrap();
        for (path, text) in [
            ("a.md", "note"),
            ("image.PNG", "attachment"),
            ("code.rs", "other"),
            (".gitignore", "private.md"),
            ("private.md", "ignored"),
        ] {
            fs::write(dir.path().join(path), text).unwrap();
        }
        let result = preview(Path::new("git"), dir.path()).unwrap();
        assert_eq!(result.markdown, [PathBuf::from("a.md")]);
        assert_eq!(result.attachments, [PathBuf::from("image.PNG")]);
        assert!(result.other.contains(&PathBuf::from("code.rs")));
        assert_eq!(result.ignored, [PathBuf::from("private.md")]);
        assert!(!dir.path().join(".git").exists());
        assert!(preview(Path::new("/nonexistent/note-sync-git"), dir.path()).is_err());
        assert!(preview(Path::new("git"), dir.path()).is_ok());
    }

    #[test]
    fn outer_and_nested_repositories_are_rejected() {
        let dir = tempfile::tempdir().unwrap();
        git_ops::ensure_git_repo(Path::new("git"), dir.path()).unwrap();
        let nested = dir.path().join("nested");
        fs::create_dir(&nested).unwrap();
        assert!(preview(Path::new("git"), &nested).is_err());
        git_ops::ensure_git_repo(Path::new("git"), &nested).unwrap();
        // Git init inside an outer repo is intentionally explicit in this fixture.
        let output = Command::new("git")
            .args(["init", "--quiet"])
            .current_dir(&nested)
            .output()
            .unwrap();
        assert!(output.status.success());
        assert!(preview(Path::new("git"), dir.path()).is_err());
    }
}

//! Read-only projection of SDLC Hub schema v3. No commands or paths from Markdown are run.
use super::*;
use crate::notes::search::frontmatter;
use chrono::{Local, NaiveDate};
use std::collections::BTreeMap;

#[derive(Default, Debug)]
pub(super) struct Task {
    project: String,
    id: String,
    title: String,
    owner: String,
    level: String,
    status: String,
    date: String,
    revision: String,
    checks: Vec<(String, String)>,
    docs: BTreeMap<String, PathBuf>,
    ambiguous: bool,
    modified: Option<SystemTime>,
}
impl Task {
    fn result(&self) -> &'static str {
        if self.ambiguous {
            return "UNKNOWN";
        }
        for label in ["FAIL", "BLOCKED", "NOT RUN", "UNKNOWN"] {
            if self.checks.iter().any(|(_, s)| s == label) {
                return label;
            }
        }
        if self.checks.is_empty() {
            "NOT RUN"
        } else {
            "PASS"
        }
    }
    pub(super) fn next(&self) -> Option<&PathBuf> {
        let key = if self.result() != "PASS" {
            "verification"
        } else {
            "plan"
        };
        self.docs
            .get(key)
            .or_else(|| self.docs.get("plan"))
            .or_else(|| self.docs.values().next())
    }
    pub(super) fn summary(&self) -> String {
        format!(
            "{} · {} · {} · 驗證 {}",
            self.project,
            self.title,
            self.status,
            self.result()
        )
    }
    pub(super) fn matches(&self, query: &str) -> bool {
        format!("{} {} {}", self.summary(), self.owner, self.id)
            .to_lowercase()
            .contains(query)
    }
    fn handoff(&self) -> String {
        let mut lines = vec![
            format!("## {}", self.title),
            format!(
                "{} / {} · {} · {}",
                self.project, self.id, self.owner, self.level
            ),
            format!("狀態 {}，文件記載驗證 {}", self.status, self.result()),
            format!("受測版本 {}", self.revision),
        ];
        for (item, status) in &self.checks {
            if status != "PASS" {
                lines.push(format!("- {status}　{item}"));
            }
        }
        for (kind, path) in &self.docs {
            lines.push(format!("- {kind}　{}", path.display()));
        }
        lines.join("\n")
    }
}

fn checks(text: &str) -> Vec<(String, String)> {
    let mut rows = Vec::new();
    let mut table = false;
    let mut fenced = false;
    for line in text.lines().map(str::trim) {
        if line.starts_with("\x60\x60\x60") || line.starts_with("~~~") {
            fenced = !fenced;
            table = false;
            continue;
        }
        if fenced || !line.starts_with('|') {
            table = false;
            continue;
        }
        let col: Vec<_> = line.trim_matches('|').split('|').map(str::trim).collect();
        if col.get(3) == Some(&"結果") && col.get(4) == Some(&"證據") {
            table = true;
            continue;
        }
        if !table || col.first().is_some_and(|s| s.starts_with("---")) {
            continue;
        }
        let label = col.get(1).unwrap_or(&"未辨識項目").to_string();
        let result = match col.get(3).copied() {
            Some("PASS") if col.len() == 5 && !matches!(col[4], "" | "-" | "—") => "PASS",
            Some(s @ ("FAIL" | "NOT RUN" | "BLOCKED")) => s,
            _ => "UNKNOWN",
        };
        rows.push((label, result.to_owned()));
    }
    rows
}
pub(super) fn tasks(library: &[FolderNotes]) -> Vec<Task> {
    let mut map = BTreeMap::new();
    for n in library.iter().flat_map(|g| &g.notes) {
        let Some(meta) = frontmatter(&n.body) else {
            continue;
        };
        let get = |key: &str| meta.get(key).map_or("", String::as_str);
        let (id, project, kind) = (get("artifact_id"), get("project_id"), get("kind"));
        if get("schema_version") != "3"
            || !id.starts_with("AISDLC-")
            || project.is_empty()
            || !matches!(
                kind,
                "plan" | "verification" | "intent" | "spec" | "outcome" | "review"
            )
            || n.path.file_stem().and_then(|s| s.to_str()) != Some(kind)
        {
            continue;
        }
        let Some(parent) = n.path.parent() else {
            continue;
        };
        if parent.file_name().and_then(|s| s.to_str()) != Some(id) {
            continue;
        }
        let Some(container) = parent.parent() else {
            continue;
        };
        if container.file_name() != Some("initiatives".as_ref())
            || container
                .parent()
                .and_then(Path::file_name)
                .and_then(|s| s.to_str())
                != Some(project)
        {
            continue;
        }
        let task = map
            .entry((project.to_owned(), id.to_owned()))
            .or_insert_with(|| Task {
                project: project.into(),
                id: id.into(),
                title: id.into(),
                date: get("work_date").into(),
                status: "未知".into(),
                ..Default::default()
            });
        task.modified = task.modified.max(n.modified);
        if task.docs.values().any(|path| path.parent() != Some(parent)) {
            task.ambiguous = true;
            continue;
        }
        task.docs.insert(kind.into(), n.path.clone());
        if n.index_warning.is_some() {
            task.ambiguous = true;
        }
        if kind == "plan" {
            task.title = n
                .body
                .lines()
                .find_map(|l| l.strip_prefix("# "))
                .unwrap_or(id)
                .trim_start_matches("Plan — ")
                .into();
            task.status = get("status").into();
            task.owner = get("owner").into();
            task.level = get("workflow").into();
            task.date = get("work_date").into();
        } else if kind == "verification" {
            task.revision = get("tested_revision").into();
            task.checks = checks(&n.body);
            let draft = get("status").eq_ignore_ascii_case("draft")
                || get("draft").eq_ignore_ascii_case("true")
                || n.body.lines().any(|line| {
                    line.trim_start_matches([' ', '>'])
                        .starts_with("草稿尚未執行驗證")
                });
            if (draft || tested_hash(&task.revision).is_none())
                && task.checks.iter().any(|(_, s)| s == "PASS")
            {
                task.ambiguous = true;
            }
        }
    }
    let mut rows: Vec<_> = map.into_values().collect();
    rows.sort_by_key(|task| std::cmp::Reverse(task.modified));
    rows
}
fn tested_hash(rev: &str) -> Option<&str> {
    let raw = rev.rsplit_once('@')?.1.split_whitespace().next()?;
    (matches!(raw.len(), 40 | 64) && raw.bytes().all(|b| b.is_ascii_hexdigit())).then_some(raw)
}
fn compare_revision(git: &Path, root: &Path, revision: &str) -> anyhow::Result<String> {
    let sha = tested_hash(revision).ok_or_else(|| anyhow::anyhow!("紀錄未提供完整 Git 版本"))?;
    let run = |args: &[&str]| -> anyhow::Result<String> {
        let out = crate::git_ops::run_git(git, root, args)?;
        anyhow::ensure!(out.status.success(), "無法從所選儲存庫讀取版本");
        Ok(String::from_utf8(out.stdout)?.trim().to_string())
    };
    let current = run(&["rev-parse", "--verify", "HEAD"])?;
    run(&["cat-file", "-e", &format!("{sha}^{{commit}}")])?;
    let state = if current != sha {
        "HEAD 與受測版本不同"
    } else if !revision.ends_with(sha) || !run(&["status", "--porcelain", "-uall"])?.is_empty() {
        "HEAD 相同，但工作樹內容仍需核對"
    } else {
        "HEAD 相同且所選工作樹乾淨"
    };
    let summary = run(&[
        "diff",
        "--no-ext-diff",
        "--no-textconv",
        "--shortstat",
        sha,
        "--",
    ])?;
    Ok(format!(
        "{} · {:.10} · {state}\n{summary}",
        root.display(),
        current
    ))
}

#[derive(Default)]
pub(super) struct Board {
    query: String,
    filter: usize,
    start: String,
    end: String,
    pending: Option<Receiver<String>>,
    notice: String,
}
impl NoteSyncApp {
    pub(super) fn open_tasks(&mut self) {
        let today = Local::now().date_naive();
        self.board = Some(Board {
            start: (today - chrono::Duration::days(6)).to_string(),
            end: today.to_string(),
            ..Default::default()
        });
    }
    pub(super) fn show_tasks(&mut self, ctx: &egui::Context) {
        let Some(board) = &mut self.board else { return };
        let mut chosen = None;
        let mut close = false;
        if let Some(rx) = &board.pending {
            match rx.try_recv() {
                Ok(s) => {
                    board.notice = s;
                    board.pending = None;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    board.notice = "比對中止".into();
                    board.pending = None;
                }
                _ => ctx.request_repaint_after(Duration::from_millis(60)),
            }
        }
        let modal = egui::Modal::new(Id::new("task-board")).show(ctx, |ui| {
            ui.set_width((ctx.screen_rect().width() - 72.).clamp(210., 800.));
            ui.horizontal_wrapped(|ui| {
                ui.heading("任務工作台");
                if ui
                    .add_enabled(self.scan.is_none(), egui::Button::new("更新清單"))
                    .clicked()
                {
                    self.rescan_queued = true;
                }
                if self.scan.is_some() {
                    ui.spinner();
                }
                close = ui.button("關閉").clicked();
            });
            if self.library.iter().any(|g| {
                !g.exists
                    || !g.scan_errors.is_empty()
                    || g.notes.len() >= self.page_size
                    || g.notes.iter().any(|n| n.index_warning.is_some())
            }) {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    "索引可能不完整，請在筆記側欄檢查載入範圍。",
                );
            }
            ui.add(
                egui::TextEdit::singleline(&mut board.query)
                    .hint_text("搜尋專案、任務、負責人或編號")
                    .desired_width(f32::INFINITY),
            );
            ui.horizontal_wrapped(|ui| {
                for (i, label) in ["全部", "未完成", "待驗證", "受阻", "已完成"]
                    .iter()
                    .enumerate()
                {
                    ui.selectable_value(&mut board.filter, i, *label);
                }
            });
            let q = board.query.trim().to_lowercase();
            let rows: Vec<_> = self
                .task_index
                .iter()
                .filter(|t| {
                    let status = match board.filter {
                        1 => !matches!(t.status.as_str(), "completed" | "superseded" | "abandoned"),
                        2 => t.result() != "PASS",
                        3 => t.status == "blocked" || t.result() == "BLOCKED",
                        4 => t.status == "completed",
                        _ => true,
                    };
                    status && t.matches(&q)
                })
                .collect();
            ui.horizontal_wrapped(|ui| {
                ui.label(format!("{} 筆 · 工作日期", rows.len()));
                for date in [&mut board.start, &mut board.end] {
                    ui.add(egui::TextEdit::singleline(date).desired_width(92.));
                }
                if ui.button("複製週報素材").clicked() {
                    let parse = |s: &str| NaiveDate::parse_from_str(s, "%Y-%m-%d").ok();
                    match (parse(&board.start), parse(&board.end)) {
                        (Some(start), Some(end)) if start <= end => {
                            let lines: Vec<_> = rows
                                .iter()
                                .filter(|t| {
                                    parse(&t.date).is_some_and(|d| (start..=end).contains(&d))
                                })
                                .map(|t| format!("- {}（{}）", t.summary(), t.id))
                                .collect();
                            board.notice = format!("已複製 {} 筆工作紀錄", lines.len());
                            ctx.copy_text(format!("## {start} 至 {end}\n{}", lines.join("\n")));
                        }
                        _ => board.notice = "日期請用 YYYY-MM-DD，起日不可晚於迄日。".into(),
                    }
                }
            });
            ui.small("驗證結果依工程紀錄顯示。版本比對只讀取你選擇的 Git 工作樹。");
            if board.pending.is_some() {
                ui.spinner();
            }
            if !board.notice.is_empty() {
                ui.label(&board.notice);
            }
            egui::ScrollArea::vertical()
                .max_height(ctx.screen_rect().height() * 0.52)
                .show(ui, |ui| {
                    if rows.is_empty() {
                        ui.label("沒有符合的任務。請先加入 SDLC Hub 並確認索引完整。");
                    }
                    for task in rows {
                        theme::section_card(ui).inner_margin(10).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.strong(task.summary());
                            ui.small(format!(
                                "{} · {} · {} · {}",
                                task.id, task.owner, task.level, task.date
                            ));
                            ui.horizontal_wrapped(|ui| {
                                if ui.button("接續工作").clicked() {
                                    chosen = task.next().cloned();
                                }
                                for (kind, path) in &task.docs {
                                    let label = match kind.as_str() {
                                        "plan" => "計畫",
                                        "verification" => "驗證",
                                        "spec" => "規格",
                                        "intent" => "需求",
                                        "review" => "審查",
                                        _ => "成果",
                                    };
                                    if ui.small_button(label).clicked() {
                                        chosen = Some(path.clone());
                                    }
                                }
                                if ui.small_button("複製交接").clicked() {
                                    ctx.copy_text(task.handoff());
                                    board.notice = format!("已複製 {} 的交接內容", task.id);
                                }
                                if ui
                                    .add_enabled(
                                        board.pending.is_none()
                                            && tested_hash(&task.revision).is_some(),
                                        egui::Button::new("比對 Git 版本…"),
                                    )
                                    .clicked()
                                {
                                    let git = self.config.lock().unwrap().git_path.clone();
                                    let rev = task.revision.clone();
                                    let title = task.title.clone();
                                    let (tx, rx) = mpsc::channel();
                                    board.pending = Some(rx);
                                    std::thread::spawn(move || {
                                        let text = match choose_folder() {
                                            Ok(Some(root)) => compare_revision(&git, &root, &rev)
                                                .unwrap_or_else(|e| e.to_string()),
                                            Ok(None) => "已取消".into(),
                                            Err(e) => e,
                                        };
                                        let _ = tx.send(format!("{title}　{text}"));
                                    });
                                }
                            });
                            for (name, result) in task.checks.iter().filter(|(_, s)| s != "PASS") {
                                ui.small(format!("{result}　{name}"));
                            }
                        });
                    }
                });
        });
        if close || modal.should_close() || chosen.is_some() {
            self.board = None;
        }
        if let Some(path) = chosen {
            if crate::safe_files::regular(&path).is_ok()
                && self.folders().iter().any(|root| path.starts_with(root))
            {
                self.request_open(path);
            } else {
                self.open_error = "文件已移動或不在監看範圍。".into();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn workbench_revision_only_uses_the_chosen_tree_and_full_object_ids() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path();
        let git = Path::new("git");
        let run = |args: &[&str]| {
            let result = crate::git_ops::run_git(git, path, args).unwrap();
            assert!(result.status.success());
            String::from_utf8(result.stdout).unwrap().trim().to_owned()
        };
        run(&["init", "-q"]);
        let commit = || {
            run(&[
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "user.name=Tester",
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-qam",
                "update",
            ]);
        };
        std::fs::write(path.join("a.md"), "one").unwrap();
        run(&["add", "a.md"]);
        commit();
        let rev = format!("/not/read@{}", run(&["rev-parse", "HEAD"]));
        assert!(compare_revision(git, path, &rev).unwrap().contains("乾淨"));
        std::fs::write(path.join("a.md"), "two").unwrap();
        assert!(compare_revision(git, path, &rev)
            .unwrap()
            .contains("仍需核對"));
        commit();
        assert!(compare_revision(git, path, &rev)
            .unwrap()
            .contains("版本不同"));
        assert!(compare_revision(git, path, "/outside@--output=x").is_err());
        assert!(!path.join("x").exists());
    }

    #[test]
    fn workbench_task_identity() {
        let dir = tempfile::tempdir().unwrap();
        for project in ["a", "b"] {
            let folder = dir
                .path()
                .join(project)
                .join("initiatives/AISDLC-2026-1212-test");
            std::fs::create_dir_all(&folder).unwrap();
            for kind in ["plan", "verification"] {
                let result = if project == "a" { "PASS" } else { "NOT RUN" };
                let text = format!(
                    r#"---
schema_version: 3
project_id: "{project}"
artifact_id: "AISDLC-2026-1212-test"
kind: "{kind}"
status: "in-progress"
tested_revision: "fixture@{}"
---
# Plan — 測試
| # | 驗收條件 | 命令 | 結果 | 證據 |
| --- | --- | --- | --- | --- |
| 1 | test | run | {result} | sample |"#,
                    "a".repeat(40)
                );
                std::fs::write(folder.join(format!("{kind}.md")), text).unwrap();
            }
        }
        let library = notes::scan(&[dir.path().to_owned()]);
        let rows = tasks(&library);
        assert_eq!(rows.len(), 2);
        assert_eq!(
            rows.iter().find(|t| t.project == "a").unwrap().result(),
            "PASS"
        );
        assert!(rows
            .iter()
            .find(|t| t.project == "b")
            .unwrap()
            .handoff()
            .contains("NOT RUN"));
        assert_eq!(Task::default().result(), "NOT RUN");
        assert!(checks("PASS\n| 1 | a | run | PASS | fake |").is_empty());
        assert!(tested_hash("test@--output=other").is_none());
        let verification = dir
            .path()
            .join("a/initiatives/AISDLC-2026-1212-test/verification.md");
        let text = std::fs::read_to_string(&verification).unwrap();
        for draft in [
            text.replace("in-progress", "draft"),
            format!("{text}\n> 草稿尚未執行驗證，任何驗證結果預設為 NOT RUN"),
        ] {
            std::fs::write(&verification, draft).unwrap();
            let library = notes::scan(&[dir.path().to_owned()]);
            let rows = tasks(&library);
            assert_ne!(
                rows.iter().find(|t| t.project == "a").unwrap().result(),
                "PASS"
            );
        }
    }
}

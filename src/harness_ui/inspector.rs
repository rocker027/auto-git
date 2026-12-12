//! Independent, read-only comparisons. Both reads and diffing stay off the UI thread.
use super::*;
use crate::harness_runtime::inspect::{Cli, Comparison, Inventory, Side};
use egui::{Button, ComboBox, RichText, ScrollArea, Ui};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Health,
    Source,
    Versions,
    Clients,
}

type Pending<T> = Option<Receiver<Result<T>>>;
fn start<T: Send + 'static>(
    ctx: &egui::Context,
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Pending<T> {
    let ctx = ctx.clone();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let _ = tx.send(work());
        ctx.request_repaint();
    });
    Some(rx)
}
fn ready<T>(rx: &mut Pending<T>) -> Option<Result<T>> {
    let result = match rx.as_ref()?.try_recv() {
        Ok(v) => v,
        Err(TryRecvError::Empty) => return None,
        Err(_) => Err(anyhow::anyhow!("檢查已中斷，請重新開啟")),
    };
    *rx = None;
    Some(result)
}

pub(super) struct Inspector {
    mode: Mode,
    loading: Pending<Inventory>,
    inventory: Option<Inventory>,
    comparing: Pending<Comparison>,
    result: Option<Comparison>,
    error: String,
    from: Cli,
    to: Cli,
    left: String,
    right: String,
    file: PathBuf,
    search: String,
}

impl HarnessApp {
    pub(super) fn inspect_button(&mut self, ui: &mut Ui, mode: Mode, label: &str) {
        if ui
            .add_enabled(self.runtime.is_some() && !self.busy(), Button::new(label))
            .clicked()
        {
            if let Some(runtime) = self.runtime.clone() {
                let file = self
                    .draft
                    .as_ref()
                    .map(|d| d.doc.relative.clone())
                    .unwrap_or_else(|| "profiles/harness.json".into());
                self.inspector = Some(Inspector {
                    mode,
                    loading: start(ui.ctx(), move || runtime.inventory()),
                    inventory: None,
                    comparing: None,
                    result: None,
                    error: String::new(),
                    from: Cli::Codex,
                    to: Cli::Claude,
                    left: String::new(),
                    right: String::new(),
                    file,
                    search: String::new(),
                });
            }
        }
    }

    pub(super) fn show_inspector(&mut self, ctx: &egui::Context) {
        let (Some(runtime), Some(panel)) = (&self.runtime, &mut self.inspector) else {
            return;
        };
        let source = self
            .workspace
            .as_ref()
            .filter(|w| w.source.root() == Path::new(self.source_input.trim()));
        if let Some(done) = ready(&mut panel.loading) {
            match done {
                Ok(inv) => {
                    panel.left = inv
                        .health
                        .iter()
                        .find(|r| r.cli == panel.from)
                        .and_then(|r| r.release.clone())
                        .filter(|hash| inv.releases.contains_key(hash))
                        .or_else(|| inv.releases.keys().next().cloned())
                        .unwrap_or_default();
                    panel.right = inv
                        .releases
                        .keys()
                        .find(|hash| **hash != panel.left)
                        .cloned()
                        .unwrap_or_default();
                    panel.inventory = Some(inv);
                }
                Err(e) => panel.error = format!("{e:#}"),
            }
        }
        if let Some(done) = ready(&mut panel.comparing) {
            match done {
                Ok(result) => panel.result = Some(result),
                Err(e) => panel.error = format!("{e:#}"),
            }
        }
        let modal = egui::Modal::new(egui::Id::new("harness-inspector")).show(ctx, |ui| {
            ui.set_width((ctx.screen_rect().width() - 68.).clamp(260., 850.));
            let close = ui
                .horizontal(|ui| {
                    ui.heading("本機部署檢查");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| ui.button("關閉").clicked()).inner
                })
                .inner;
            if panel.loading.is_some() {
                ui.spinner();
                ui.label("正在核對指令、技能與快照…");
            }
            if let Some(inv) = &panel.inventory {
                let before = panel.mode;
                ui.horizontal_wrapped(|ui| {
                    for (mode, title) in [(Mode::Health, "健康檢查"), (Mode::Source, "部署與來源"), (Mode::Versions, "兩個快照"), (Mode::Clients, "不同 CLI")] {
                        ui.selectable_value(&mut panel.mode, mode, title);
                    }
                });
                if panel.mode != before {
                    panel.result = None;
                    panel.error.clear();
                    panel.comparing = None;
                    panel.search.clear();
                    if panel.mode == Mode::Clients {
                        panel.file.clear();
                    }
                }
                ui.separator();
                if panel.mode == Mode::Health {
                    show_health(ui, inv);
                } else {
                    let previous = (panel.from, panel.to, panel.left.clone(), panel.right.clone(), panel.file.clone());
                    let mut files = Vec::new();
                    let mut sides = None;
                    match panel.mode {
                        Mode::Source => {
                            if let Some(workspace) = source {
                                ui.small("左側為該 CLI 登記的部署快照，右側為已儲存來源。未儲存的草稿不列入。");
                                cli_picker(ui, "source-cli", &mut panel.from);
                                files.extend(workspace.documents.iter().map(|doc| doc.relative.clone()));
                            } else {
                                ui.label("請先在部署概覽選擇可編輯的來源專案。");
                            }
                        }
                        Mode::Versions => {
                            ui.horizontal_wrapped(|ui| {
                                release_picker(ui, inv, "左側", &mut panel.left);
                                release_picker(ui, inv, "右側", &mut panel.right);
                            });
                            if !panel.right.is_empty() && panel.left != panel.right {
                                sides = Some((Side::Release(panel.left.clone()), Side::Release(panel.right.clone())));
                            } else {
                                ui.label("請選擇兩個不同的本機版本。");
                            }
                            files.extend(inv.files.iter().cloned());
                        }
                        Mode::Clients => {
                            ui.horizontal_wrapped(|ui| {
                                cli_picker(ui, "left-cli", &mut panel.from);
                                ui.label("與");
                                cli_picker(ui, "right-cli", &mut panel.to);
                            });
                            if panel.from != panel.to {
                                sides = Some((Side::Live(panel.from), Side::Live(panel.to)));
                            }
                            files.push(PathBuf::new());
                            files.extend(inv.files.iter().filter(|p| crate::harness_source::is_skill_path(p)).cloned());
                        }
                        Mode::Health => (),
                    }
                    if !files.is_empty() {
                        if !files.contains(&panel.file) {
                            panel.file = files[0].clone();
                        }
                        file_picker(ui, &files, &mut panel.file, &mut panel.search);
                        if panel.mode == Mode::Source {
                            let deployed = inv.health.iter().find(|r| r.cli == panel.from).and_then(|r| {
                                if crate::harness_source::is_skill_path(&panel.file) {
                                    r.skills_release.as_ref()
                                } else {
                                    r.release.as_ref()
                                }
                            });
                            if let Some(hash) = deployed {
                                ui.small(format!("部署快照 · {:.12}", hash));
                                sides = Some((Side::Release(hash.clone()), Side::Source));
                            } else {
                                ui.label("這個 CLI 沒有對應的部署版本。");
                            }
                        }
                    }
                    if previous != (panel.from, panel.to, panel.left.clone(), panel.right.clone(), panel.file.clone()) {
                        panel.result = None;
                        panel.error.clear();
                        panel.comparing = None;
                    }
                    let enabled = sides.is_some() && !files.is_empty() && panel.comparing.is_none();
                    if ui.add_enabled(enabled, Button::new("逐行比較")).clicked() {
                        if let Some((from, to)) = sides {
                            panel.result = None;
                            panel.error.clear();
                            let runtime = runtime.clone();
                            let file = panel.file.clone();
                            let selected = source.map(|w| w.source.clone());
                            panel.comparing = start(ctx, move || runtime.compare(selected.as_ref(), &from, &to, &file));
                        }
                    }
                    if panel.comparing.is_some() {
                        ui.spinner();
                    }
                    if let Some(result) = &panel.result {
                        show_changes(ui, result);
                    }
                }
            }
            if !panel.error.is_empty() {
                ui.colored_label(ui.visuals().error_fg_color, &panel.error);
            }
            close
        });
        if modal.should_close() || modal.inner {
            self.inspector = None;
        }
    }
}

fn cli_picker(ui: &mut Ui, id: &str, cli: &mut Cli) {
    ComboBox::from_id_salt(id)
        .selected_text(cli.name())
        .show_ui(ui, |ui| {
            for choice in Cli::ALL {
                ui.selectable_value(cli, choice, choice.name());
            }
        });
}
fn release_picker(ui: &mut Ui, inv: &Inventory, id: &str, value: &mut String) {
    ui.label(id);
    ComboBox::from_id_salt(id)
        .selected_text(inv.releases.get(value).map_or("選擇快照", String::as_str))
        .show_ui(ui, |ui| {
            for (hash, label) in &inv.releases {
                ui.selectable_value(value, hash.clone(), label)
                    .on_hover_text(hash);
            }
        });
}
fn file_picker(ui: &mut Ui, files: &[PathBuf], file: &mut PathBuf, search: &mut String) {
    let label = |p: &Path| {
        if p.as_os_str().is_empty() {
            "已安裝的主指令檔".to_owned()
        } else {
            p.display().to_string()
        }
    };
    ComboBox::from_id_salt("inspect-file")
        .width(ui.available_width())
        .selected_text(label(file))
        .show_ui(ui, |ui| {
            ui.add(egui::TextEdit::singleline(search).hint_text("輸入檔名縮小範圍"));
            let q = search.trim().to_lowercase();
            for p in files {
                let name = label(p);
                if name.to_lowercase().contains(&q) {
                    ui.selectable_value(file, p.clone(), name);
                }
            }
        });
}
fn show_health(ui: &mut Ui, inv: &Inventory) {
    ui.small(
        "僅檢查本機的可執行檔、受管指令內容和已登記技能的 SKILL.md。未執行 CLI、登入或模型請求。",
    );
    ScrollArea::vertical()
        .max_height(ui.ctx().screen_rect().height() * 0.58)
        .show(ui, |ui| {
            for row in &inv.health {
                ui.strong(row.cli.name());
                let release = |s: &Option<String>| {
                    s.as_deref()
                        .map_or("未登記".to_string(), |v| format!("{v:.12}"))
                };
                ui.horizontal_wrapped(|ui| {
                    if let Some(path) = &row.binary {
                        ui.label("找到執行檔")
                            .on_hover_text(path.display().to_string());
                    } else {
                        ui.colored_label(ui.visuals().warn_fg_color, "PATH 未找到");
                    }
                    ui.label(format!(
                        "指令 {} · {}",
                        release(&row.release),
                        row.instruction
                    ));
                    ui.label(format!(
                        "技能 {} · {}",
                        release(&row.skills_release),
                        row.skills
                    ));
                    ui.small("執行驗證 NOT RUN");
                });
                ui.separator();
            }
            for message in &inv.warnings {
                ui.colored_label(ui.visuals().warn_fg_color, message);
            }
        });
}
fn show_changes(ui: &mut Ui, diff: &Comparison) {
    ui.label(format!(
        "左側移除 {} 行 · 右側新增 {} 行　{}",
        diff.removed, diff.added, diff.notice
    ));
    if diff.changes.is_empty() {
        if diff.notice.is_empty() {
            ui.label("內容相同");
        }
        return;
    }
    let height = ui.text_style_height(&egui::TextStyle::Monospace);
    ScrollArea::both()
        .max_height((ui.ctx().screen_rect().height() - 345.).max(92.))
        .show_rows(ui, height, diff.changes.len(), |ui, range| {
            for i in range {
                let change = &diff.changes[i];
                let (sign, color) = if change.added {
                    ("+", ui.visuals().hyperlink_color)
                } else {
                    ("−", ui.visuals().error_fg_color)
                };
                let mut line = change.text.chars().take(2000).collect::<String>();
                if line.len() < change.text.len() {
                    line.push_str(" …（僅顯示前 2000 字）");
                }
                ui.add(
                    egui::Label::new(
                        RichText::new(format!("{sign} {:>5}  {line}", change.line))
                            .monospace()
                            .color(color),
                    )
                    .extend(),
                );
            }
        });
}

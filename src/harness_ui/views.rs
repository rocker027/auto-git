//! Views for versions, source files and the local publication transaction.

use super::*;
use crate::widgets::{add_primary_button, primary_button, secondary_label};
use egui::{Button, RichText, ScrollArea, TextEdit, Ui};

impl HarnessApp {
    pub(super) fn show(&mut self, ctx: &egui::Context) {
        self.hub.poll(ctx);
        let current = self.page;
        let mut selected = current;
        ctx.input(|input| {
            for event in &input.events {
                match event {
                    egui::Event::Ime(egui::ImeEvent::Preedit(text))
                        if self.page == Page::Editor =>
                    {
                        self.composing = !text.is_empty()
                    }
                    egui::Event::Ime(egui::ImeEvent::Commit(_) | egui::ImeEvent::Disabled)
                    | egui::Event::WindowFocused(false) => self.composing = false,
                    _ => (),
                }
            }
        });
        if self.confirm.is_none()
            && self.page == Page::Editor
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::S))
        {
            self.save_requested = true;
        }
        egui::TopBottomPanel::top("workspace-tabs").show(ctx, |ui| {
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                ui.selectable_value(&mut selected, Page::Overview, "部署總覽");
                ui.selectable_value(&mut selected, Page::Editor, "設定編輯");
                ui.selectable_value(&mut selected, Page::Publish, "本機發布");
                ui.selectable_value(&mut selected, Page::Hub, "SDLC Hub");
            });
            ui.add_space(4.0);
        });

        if self.page != Page::Editor {
            self.composing = false;
        }
        if self.page == Page::Hub {
            self.hub.show(ctx);
        } else {
            self.status_bar(ctx);
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.spacing_mut().item_spacing.y = 9.0;
                ScrollArea::vertical()
                    .id_salt(("workspace-page", self.page as u8))
                    .auto_shrink([false, false])
                    .show(ui, |ui| match self.page {
                        Page::Overview => self.overview(ui),
                        Page::Editor => self.editor(ui),
                        Page::Publish => self.publication(ui),
                        Page::Hub => unreachable!(),
                    });
            });
        }
        // Apply all text and input-method events in this frame before taking the save snapshot.
        if std::mem::take(&mut self.save_requested) {
            self.save(ctx);
        }
        if selected != current && (current != Page::Hub || self.save_note_before_leaving()) {
            self.page = selected;
            ctx.request_repaint();
        }
        self.confirmation(ctx);
    }

    fn status_bar(&mut self, ctx: &egui::Context) {
        if self.job.is_none() && self.notice.is_none() {
            return;
        }
        egui::TopBottomPanel::bottom("workspace-status").show(ctx, |ui| {
            if let Some(job) = &self.job {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(job.title);
                });
            } else if let Some(notice) = &self.notice {
                ScrollArea::vertical()
                    .id_salt("action-status")
                    .max_height(88.0)
                    .show(ui, |ui| {
                        let color = if notice.error {
                            ui.visuals().error_fg_color
                        } else {
                            ui.visuals().text_color()
                        };
                        ui.colored_label(color, &notice.text);
                    });
            }
        });
    }

    fn overview(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            ui.heading("本機部署版本");
            if ui
                .add_enabled(!self.busy(), Button::new("重新整理"))
                .clicked()
            {
                self.reload_deployment(ui.ctx());
            }
        });
        if let Some(err) = &self.identity_error {
            ui.colored_label(ui.visuals().error_fg_color, err);
        }
        if let Some(identity) = &self.identity {
            ui.horizontal_wrapped(|ui| {
                ui.strong("管理工具");
                ui.label(&identity.tool);
            });
            ui.add_space(6.0);
            if identity.clis.is_empty() {
                ui.label("目前尚無 CLI 部署登記。");
            } else {
                ui.columns(3, |cols| {
                    for (cell, title) in cols.iter_mut().zip(["CLI", "指令版本", "技能版本"])
                    {
                        cell.strong(title);
                    }
                });
                ui.separator();
                for (name, instructions, skills) in &identity.clis {
                    ui.columns(3, |cols| {
                        cols[0].label(name);
                        cols[1].label(instructions);
                        cols[2].label(skills);
                    });
                }
            }
        } else if !self.busy() {
            ui.label("尚未取得本機部署版本。");
        }
        ui.add_space(16.0);
        ui.separator();
        self.source_controls(ui);
        if self.source_selected() && ui.button("編輯設定檔").clicked() {
            self.page = Page::Editor;
        }
    }

    fn source_controls(&mut self, ui: &mut Ui) {
        ui.strong("設定來源目錄");
        let unlocked = !self.should_hold_window();
        let input = ui.add_enabled(
            unlocked,
            TextEdit::singleline(&mut self.source_input)
                .desired_width(f32::INFINITY)
                .hint_text("Harness Git 工作目錄的完整路徑"),
        );
        if input.changed() {
            self.plan = None;
        }
        let submitted = input.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        let ctx = ui.ctx().clone();
        ui.horizontal_wrapped(|ui| {
            let label = if self.source_selected() {
                "重新載入來源"
            } else {
                "開啟來源"
            };
            if ui
                .add_enabled(
                    unlocked && !self.source_input.trim().is_empty(),
                    Button::new(label),
                )
                .clicked()
                || submitted
            {
                self.open_workspace(&ctx, false);
            }
            if ui
                .add_enabled(unlocked, Button::new("選擇資料夾…"))
                .clicked()
            {
                self.open_workspace(&ctx, true);
            }
        });
        if let Some(ws) = &self.workspace {
            if self.source_selected() {
                secondary_label(ui, &format!("已載入 {} 份設定檔", ws.documents.len()));
            } else {
                secondary_label(ui, "按「開啟來源」載入輸入的路徑。");
            }
        }
    }

    fn editor(&mut self, ui: &mut Ui) {
        ui.heading("設定編輯");
        if !self.source_selected() {
            self.source_controls(ui);
            return;
        }
        if let Some(ws) = &self.workspace {
            secondary_label(ui, &ws.source.root().display().to_string());
        }
        self.document_picker(ui);
        let Some(draft) = self.draft.as_ref() else {
            ui.label("選取檔案後即可編輯。");
            return;
        };
        ui.separator();
        ui.strong(draft.doc.relative.display().to_string());
        let help = match draft.doc.kind {
            DocumentKind::Profile => "可調整各角色的 instructions 清單，路徑從來源目錄起算。",
            DocumentKind::Instruction => "編輯共用或角色指令。",
            DocumentKind::Skill => match draft.skill_routing {
                Some(SkillRouting::Metadata) => "技能的發布對象由檔頭 metadata.harness_roles 決定。",
                Some(SkillRouting::Profile) => "此來源由 profiles/harness.json 的 core_skills、角色技能清單與分類決定發布對象。可在下方編輯技能原始檔。",
                _ => "此來源的 skill_routing 設定無法辨識。可在下方編輯技能原始檔。",
            },
        };
        secondary_label(ui, help);
        self.editor_actions(ui);
        let Some(draft) = &self.draft else { return };
        if draft.doc.kind == DocumentKind::Profile
            || draft.skill_routing == Some(SkillRouting::Metadata)
        {
            ui.horizontal(|ui| {
                ui.selectable_value(&mut self.raw_editor, false, "設定表單");
                ui.selectable_value(&mut self.raw_editor, true, "原始檔");
            });
            if !self.raw_editor {
                let idle = !self.busy();
                let Some(draft) = &mut self.draft else { return };
                let changed = ui
                    .push_id(("settings-form", self.editor_epoch), |ui| {
                        ui.add_enabled_ui(idle, |ui| {
                            forms::settings_form(ui, draft.doc.kind, &mut draft.text)
                        })
                        .inner
                    })
                    .inner;
                if changed {
                    self.plan = None;
                }
                return;
            }
        }
        self.editor_text(ui);
    }

    fn document_picker(&mut self, ui: &mut Ui) {
        let dirty = self.dirty();
        let enabled = !self.busy() && !dirty;
        let Some(workspace) = &self.workspace else {
            return;
        };
        let label = self.draft.as_ref().map_or_else(
            || "選擇設定檔…".to_owned(),
            |d| d.doc.relative.display().to_string(),
        );
        let mut chosen = None;
        ui.add_enabled_ui(enabled, |ui| {
            egui::ComboBox::from_id_salt("source-files")
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .selected_text(label)
                .width(ui.available_width())
                .height(310.0)
                .show_ui(ui, |ui| {
                    ui.add(
                        TextEdit::singleline(&mut self.filter)
                            .desired_width(f32::INFINITY)
                            .hint_text("搜尋檔案路徑"),
                    );
                    let query = self.filter.trim().to_lowercase();
                    let mut count = 0;
                    for doc in &workspace.documents {
                        let path = doc.relative.to_string_lossy();
                        if !path.to_lowercase().contains(&query) {
                            continue;
                        }
                        count += 1;
                        let selected = self
                            .draft
                            .as_ref()
                            .is_some_and(|d| d.doc.relative == doc.relative);
                        if ui.selectable_label(selected, path.as_ref()).clicked() {
                            chosen = Some(doc.clone());
                            ui.memory_mut(|memory| memory.close_popup());
                        }
                    }
                    if count == 0 {
                        ui.label("找不到符合的設定檔。");
                    }
                });
        });
        if let Some(doc) = chosen {
            self.read_doc(ui.ctx(), doc);
        }
    }

    fn editor_actions(&mut self, ui: &mut Ui) {
        let dirty = self.dirty();
        let idle = !self.busy();
        ui.horizontal_wrapped(|ui| {
            if add_primary_button(
                ui,
                idle && dirty && !self.composing,
                primary_button("儲存到來源", 14.0),
            )
            .on_hover_text("⌘S")
            .clicked()
            {
                self.save_requested = true;
            }
            if dirty {
                if ui.add_enabled(idle, Button::new("捨棄修改…")).clicked() {
                    self.confirm = Some(Confirmation::Discard);
                }
                ui.label("有未儲存的修改");
            } else if ui.add_enabled(idle, Button::new("重新讀取檔案")).clicked() {
                if let Some(draft) = &self.draft {
                    self.read_doc(ui.ctx(), draft.doc.clone());
                }
            }
            if ui
                .add_enabled(idle && !dirty, Button::new("前往發布"))
                .clicked()
            {
                self.page = Page::Publish;
            }
        });
    }

    fn editor_text(&mut self, ui: &mut Ui) {
        let idle = !self.busy();
        let Some(draft) = &mut self.draft else { return };
        let path = draft.doc.relative.clone();
        let available = ui.available_height().max(160.0);
        ScrollArea::vertical()
            .id_salt(("source-text", &path))
            .max_height(available)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                if ui
                    .add_enabled(
                        idle,
                        TextEdit::multiline(&mut draft.text)
                            .id_salt(("edit", self.editor_epoch))
                            .code_editor()
                            .lock_focus(false)
                            .desired_width(f32::INFINITY)
                            .desired_rows(14),
                    )
                    .changed()
                {
                    self.plan = None;
                }
            });
    }

    fn publication(&mut self, ui: &mut Ui) {
        ui.heading("本機發布");
        if let Some(workspace) = &self.workspace {
            ui.label(format!("來源目錄　{}", workspace.source.root().display()));
        }
        if !self.source_selected() {
            secondary_label(ui, "請至部署總覽開啟設定來源目錄。");
        }
        if self.runtime.is_none() && !self.busy() {
            secondary_label(ui, "尚未連接管理工具，請至部署總覽重新整理。");
        }
        if self.dirty() {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                "編輯器有未儲存的內容。請先儲存或捨棄修改。",
            );
        }
        let mut scope = self.scope;
        ui.add_enabled_ui(!self.busy(), |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.strong("發布範圍");
                scope_picker(ui, &mut scope);
            });
        });
        self.set_scope(scope);
        ui.label(match scope {
            Scope::Instructions => "更新四個 CLI 的受管指令。",
            Scope::Skills => "依技能的角色設定同步到對應 CLI。",
            Scope::Configuration => "套用四個 CLI 的完整設定，包含 MCP、指令與技能。",
        });
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(self.deployment_ready(), Button::new("預覽變更"))
                .clicked()
            {
                self.preview(ui.ctx());
            }
            let ready = self.deployment_ready() && self.plan.as_ref().is_some_and(|p| p.can_apply);
            if add_primary_button(ui, ready, primary_button("發布此預覽", 14.0)).clicked() {
                self.publish(ui.ctx());
            }
        });
        if let Some(plan) = &self.plan {
            ui.separator();
            ui.strong(if plan.can_apply {
                "待發布的變更"
            } else {
                "目前無可發布的變更"
            });
            if !plan.hash.is_empty() {
                secondary_label(ui, &format!("預覽識別碼　{}", plan.hash));
            }
            ui.label(RichText::new(&plan.summary).monospace());
        }
        ui.add_space(12.0);
        ui.separator();
        self.rollback_controls(ui);
    }

    fn rollback_controls(&mut self, ui: &mut Ui) {
        let open = !self.receipt.is_empty();
        egui::CollapsingHeader::new("交易收據與回退")
            .default_open(open)
            .show(ui, |ui| {
                ui.add_enabled_ui(!self.busy(), |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label("收據類型");
                        scope_picker(ui, &mut self.receipt_scope);
                    });
                    ui.add(
                        TextEdit::singleline(&mut self.receipt)
                            .desired_width(f32::INFINITY)
                            .hint_text("貼上交易收據的完整路徑"),
                    );
                });
                if self.receipt_scope == Scope::Configuration {
                    secondary_label(
                        ui,
                        "目前管理工具僅支援回退最新一筆完整配置。桌面版可回看收據路徑。",
                    );
                    return;
                }
                let path = PathBuf::from(&self.receipt);
                let ready =
                    self.runtime.is_some() && !self.should_hold_window() && path.is_absolute();
                if ui.add_enabled(ready, Button::new("依收據回退…")).clicked() {
                    self.confirm = Some(Confirmation::Rollback(self.receipt_scope, path));
                }
            });
    }

    fn confirmation(&mut self, ctx: &egui::Context) {
        let Some(action) = &self.confirm else { return };
        let response = egui::Modal::new(egui::Id::new("harness-confirm")).show(ctx, |ui| {
            ui.set_max_width(440.0);
            let button = match action {
                Confirmation::Discard => {
                    ui.heading("捨棄未儲存的修改？");
                    if let Some(draft) = &self.draft {
                        ui.label(draft.doc.relative.display().to_string());
                    }
                    "捨棄修改"
                }
                Confirmation::Rollback(scope, path) => {
                    ui.heading("回退這次本機部署？");
                    ui.label(format!("{}交易收據", scope_name(*scope)));
                    ui.label(path.display().to_string());
                    "回退此部署"
                }
            };
            ui.horizontal(|ui| {
                if ui.button("取消").clicked() {
                    Some(false)
                } else if ui.button(button).clicked() {
                    Some(true)
                } else {
                    None
                }
            })
            .inner
        });
        if response.inner == Some(true) {
            match self.confirm.take() {
                Some(Confirmation::Discard) => self.discard_draft(),
                Some(Confirmation::Rollback(scope, path)) => self.rollback(ctx, scope, path),
                None => (),
            }
        } else if response.inner == Some(false) || response.should_close() {
            self.confirm = None;
        }
    }
}

fn scope_picker(ui: &mut Ui, selected: &mut Scope) {
    for scope in [Scope::Instructions, Scope::Skills, Scope::Configuration] {
        ui.selectable_value(selected, scope, scope_name(scope));
    }
}

fn scope_name(scope: Scope) -> &'static str {
    match scope {
        Scope::Instructions => "指令",
        Scope::Skills => "技能",
        Scope::Configuration => "完整配置",
    }
}

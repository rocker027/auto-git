//! Views for the three-destination workspace, versions, source files and local publication.

use super::*;
use crate::controls::{segmented, status_pill, underline_tabs};
use crate::tab_bar::Tab;
use crate::theme;
use crate::widgets::{add_primary_button, primary_button, secondary_label};
use egui::{Button, Margin, RichText, ScrollArea, Stroke, TextEdit, Ui};

pub(super) const SETTINGS_MAX_WIDTH: f32 = 760.0;

impl HarnessApp {
    pub(super) fn show(&mut self, ctx: &egui::Context) {
        self.hub.poll(ctx);
        let current = self.page;
        let mut selected = current;
        crate::editor_view::replay_ime(ctx, &mut self.deferred_ime);
        let composing_field = if current == Page::Editor && self.composing {
            crate::editor_view::ComposingField::focused(ctx)
        } else {
            None
        };
        self.track_editor_ime(ctx);
        self.handle_global_shortcuts(ctx, current, &mut selected);
        self.show_top_bar(ctx, current, &mut selected);
        self.show_lookup_progress(ctx);

        if self.page != Page::Editor {
            self.composing = false;
        }
        if !self.page.is_settings() {
            let hub_tab = if self.page == Page::Backup {
                Tab::Backup
            } else {
                Tab::Notes
            };
            if let Some(after_tab) = self.hub.show(ctx, hub_tab) {
                let synced = match after_tab {
                    Tab::Notes => Page::Notes,
                    Tab::Backup => Page::Backup,
                };
                if selected == current && synced != current {
                    selected = synced;
                }
            }
        } else {
            self.status_bar(ctx);
            self.show_settings_panel(ctx, &mut selected);
        }
        if let Some(field) = composing_field {
            if ctx.input(|input| input.focused)
                && field.restore_if_unfocused(ctx, &mut self.deferred_ime)
            {
                self.composing = true;
            }
        }
        if std::mem::take(&mut self.save_requested) {
            self.save(ctx);
        }
        if let Some(request) = self.hub.notes_mut().and_then(|app| app.settings_request()) {
            selected = match request {
                "editor" => Page::Editor,
                "versions" => Page::Versions,
                "publish" => Page::Publish,
                _ => Page::Overview,
            };
        }
        self.apply_navigation(ctx, current, selected);
        if self.page.is_settings() {
            self.settings_page = self.page;
        }
        self.confirmation(ctx);
        self.show_inspector(ctx);
    }

    fn handle_global_shortcuts(&mut self, ctx: &egui::Context, current: Page, selected: &mut Page) {
        if self.confirm.is_some() || self.inspector.is_some() {
            return;
        }
        if let Some(notes) = self.hub.notes_mut() {
            if notes.hotkey(ctx) && !self.composing {
                *selected = Page::Notes;
            }
            if current.is_settings()
                && !self.composing
                && ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::K))
            {
                notes.open_palette();
                *selected = Page::Notes;
            }
        }
        if current == Page::Editor
            && ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::S))
        {
            self.save_requested = true;
        }
        if current.is_settings() {
            let command = egui::Modifiers::COMMAND;
            let (to_notes, to_backup) = ctx.input_mut(|i| {
                (
                    i.consume_key(command, egui::Key::Num1),
                    i.consume_key(command, egui::Key::Num2),
                )
            });
            if to_notes {
                *selected = Page::Notes;
            } else if to_backup {
                *selected = Page::Backup;
            }
        }
    }

    fn apply_navigation(&mut self, ctx: &egui::Context, current: Page, selected: Page) {
        if selected == current {
            return;
        }
        if current == Page::Editor && self.composing {
            self.set_notice("請先完成輸入法選字，再離開設定編輯。", false);
            ctx.request_repaint();
            return;
        }
        let allowed = match (current, selected) {
            (Page::Notes, Page::Backup) => self
                .hub
                .notes_mut()
                .is_none_or(|notes| notes.switch_tab(Tab::Backup)),
            (Page::Notes, _) => self.save_note_before_leaving(),
            (_, Page::Notes) => {
                if let Some(notes) = self.hub.notes_mut() {
                    let _ = notes.switch_tab(Tab::Notes);
                }
                true
            }
            (_, Page::Backup) => {
                if let Some(notes) = self.hub.notes_mut() {
                    let _ = notes.switch_tab(Tab::Backup);
                }
                true
            }
            _ => true,
        };
        if allowed {
            self.page = selected;
            ctx.request_repaint();
        }
    }

    fn track_editor_ime(&mut self, ctx: &egui::Context) {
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
    }

    fn show_top_bar(&self, ctx: &egui::Context, current: Page, selected: &mut Page) {
        let colors = theme::palette(ctx.style().visuals.dark_mode);
        let bar_margin = Margin {
            left: 14,
            right: 14,
            top: 6,
            bottom: 6,
        };
        egui::TopBottomPanel::top("workspace-tabs")
            .frame(
                egui::Frame::new()
                    .fill(colors.background)
                    .inner_margin(bar_margin),
            )
            .show_separator_line(true)
            .show(ctx, |ui| {
                ui.horizontal_wrapped(|ui| {
                    show_workspace_switcher(ui, current, self.settings_page, selected);
                    self.show_top_status_badge(ui, current);
                });
            });
    }

    fn show_top_status_badge(&self, ui: &mut Ui, current: Page) {
        let colors = theme::of(ui);
        if self.dirty() {
            status_pill(ui, "設定未儲存", colors.warning);
        } else if self.plan.as_ref().is_some_and(|plan| plan.can_apply) {
            status_pill(ui, "設定待套用", colors.accent_text);
        } else if !current.is_settings() && self.identity_error.is_some() {
            status_pill(ui, "無法讀取設定版本", colors.error);
        }
    }

    fn show_settings_panel(&mut self, ctx: &egui::Context, selected: &mut Page) {
        let colors = theme::palette(ctx.style().visuals.dark_mode);
        let panel_margin = Margin {
            left: 20,
            right: 20,
            top: 10,
            bottom: 10,
        };
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(colors.background)
                    .inner_margin(panel_margin),
            )
            .show(ctx, |ui| {
                theme::centered_column(ui, SETTINGS_MAX_WIDTH, |ui| {
                    let sections = [
                        (Page::Overview, "部署概覽"),
                        (Page::Editor, "指令與技能"),
                        (Page::Publish, "發布變更"),
                        (Page::Versions, "版本管理"),
                    ];
                    underline_tabs(ui, selected, &sections);
                });
                ui.add_space(2.0);
                ScrollArea::vertical()
                    .id_salt(("workspace-page", self.page as u8))
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        theme::centered_column(ui, SETTINGS_MAX_WIDTH, |ui| {
                            ui.spacing_mut().item_spacing.y = 8.0;
                            match self.page {
                                Page::Overview => self.overview(ui),
                                Page::Editor => self.editor(ui),
                                Page::Publish => self.publication(ui),
                                Page::Versions => self.version_management(ui),
                                Page::Notes | Page::Backup => unreachable!(),
                            }
                        });
                    });
            });
    }

    fn status_bar(&mut self, ctx: &egui::Context) {
        if self.job.is_none() && self.notice.is_none() {
            return;
        }
        let colors = theme::palette(ctx.style().visuals.dark_mode);
        let margin = Margin {
            left: 16,
            right: 16,
            top: 6,
            bottom: 10,
        };
        egui::TopBottomPanel::bottom("workspace-status")
            .frame(
                egui::Frame::new()
                    .fill(colors.background)
                    .inner_margin(margin),
            )
            .show_separator_line(true)
            .show(ctx, |ui| {
                if let Some(job) = &self.job {
                    theme::recessed_box(ui, 8).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(job.title);
                        });
                    });
                } else if let Some(notice) = &self.notice {
                    show_notice_banner(ui, notice);
                }
            });
    }

    fn overview(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.heading("本機部署版本");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add_enabled(!self.busy(), Button::new("重新整理"))
                    .clicked()
                {
                    self.reload_deployment(ui.ctx());
                }
            });
        });
        theme::section_card(ui).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 8.0;
            self.show_deployment_table(ui);
            self.inspect_button(ui, inspector::Mode::Health, "檢查四個 CLI 與比較內容");
        });
        theme::section_card(ui).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 8.0;
            self.source_controls(ui);
            if self.source_selected() && ui.button("編輯設定檔").clicked() {
                self.page = Page::Editor;
            }
        });
    }

    fn show_deployment_table(&self, ui: &mut Ui) {
        if let Some(err) = &self.identity_error {
            ui.colored_label(ui.visuals().error_fg_color, err);
        }
        let Some(identity) = &self.identity else {
            if !self.busy() {
                secondary_label(ui, "尚未取得本機部署版本。");
            }
            return;
        };
        theme::recessed_box(ui, 8).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.strong("管理工具");
                ui.label(RichText::new(&identity.tool).monospace());
            });
        });
        if identity.clis.is_empty() {
            secondary_label(ui, "目前尚無 CLI 部署登記。");
            return;
        }
        let colors = theme::of(ui);
        ui.columns(3, |cols| {
            for (cell, title) in cols.iter_mut().zip(["CLI", "指令版本", "技能版本"]) {
                cell.label(
                    RichText::new(title)
                        .small()
                        .strong()
                        .color(colors.secondary),
                );
            }
        });
        ui.separator();
        for (name, instructions, skills) in &identity.clis {
            ui.columns(3, |cols| {
                cols[0].strong(name);
                cols[1].label(RichText::new(instructions).monospace());
                cols[2].label(RichText::new(skills).monospace());
            });
        }
    }

    fn source_controls(&mut self, ui: &mut Ui) {
        let unlocked = !self.should_hold_window();
        ui.strong("設定資料夾");
        if let Some(ws) = &self.workspace {
            theme::recessed_box(ui, 8).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.add(
                    egui::Label::new(
                        RichText::new(ws.source.root().display().to_string())
                            .monospace()
                            .size(12.5),
                    )
                    .wrap(),
                );
            });
        } else {
            secondary_label(ui, "選擇存放 Harness 設定檔的 Git 資料夾。");
        }
        let choose = if self.source_selected() || !unlocked {
            ui.add_enabled(unlocked, Button::new("選擇設定資料夾…"))
        } else {
            add_primary_button(ui, true, primary_button("選擇設定資料夾…", 13.5))
        };
        if choose.clicked() {
            self.open_workspace(ui.ctx(), true);
        }
        self.show_manual_source_input(ui, unlocked);
    }

    fn show_manual_source_input(&mut self, ui: &mut Ui, unlocked: bool) {
        egui::CollapsingHeader::new("輸入資料夾路徑")
            .id_salt(("source-path", self.page as u8))
            .show(ui, |ui| {
                let input = ui.add_enabled(
                    unlocked,
                    TextEdit::singleline(&mut self.source_input)
                        .desired_width(f32::INFINITY)
                        .hint_text("完整路徑"),
                );
                if input.changed() {
                    self.plan = None;
                }
                let submitted = input.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                let label = if self.source_selected() {
                    "重新載入"
                } else {
                    "開啟資料夾"
                };
                let can_open = unlocked && !self.source_input.trim().is_empty();
                if ui.add_enabled(can_open, Button::new(label)).clicked() || submitted {
                    self.open_workspace(ui.ctx(), false);
                }
            });
    }

    fn editor(&mut self, ui: &mut Ui) {
        ui.heading("編輯設定檔");
        if !self.source_selected() {
            theme::section_card(ui).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 8.0;
                self.source_controls(ui);
            });
            return;
        }
        theme::compact_card(ui).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 6.0;
            if let Some(ws) = &self.workspace {
                secondary_label(ui, &ws.source.root().display().to_string());
            }
            self.document_picker(ui);
            if self.draft.is_none() {
                let hint = if self.lookup.is_some() {
                    "可選取檔案閱讀，版本查詢結束後即可編輯。"
                } else {
                    "選取檔案後即可編輯。"
                };
                secondary_label(ui, hint);
            } else {
                self.show_draft_header(ui);
            }
        });
        if self.draft.is_some() {
            self.show_draft_body(ui);
        }
    }

    fn show_draft_header(&mut self, ui: &mut Ui) {
        let Some(draft) = self.draft.as_ref() else {
            return;
        };
        ui.separator();
        ui.label(
            RichText::new(draft.doc.relative.display().to_string())
                .strong()
                .monospace(),
        );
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
    }

    fn show_draft_body(&mut self, ui: &mut Ui) {
        let has_form = self.draft.as_ref().is_some_and(|draft| {
            draft.doc.kind == DocumentKind::Profile
                || draft.skill_routing == Some(SkillRouting::Metadata)
        });
        theme::section_card(ui).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 8.0;
            if has_form {
                let modes = [(false, "設定表單", ""), (true, "原始檔", "")];
                segmented(ui, &mut self.raw_editor, &modes);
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
        });
    }

    fn document_picker(&mut self, ui: &mut Ui) {
        let enabled = self.can_read_source();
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
                primary_button("儲存設定檔", 13.5),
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
                secondary_label(ui, "先儲存或捨棄修改，才能換檔。");
            } else if ui
                .add_enabled(self.can_read_source(), Button::new("重新讀取檔案"))
                .clicked()
            {
                if let Some(draft) = &self.draft {
                    self.read_doc(ui.ctx(), draft.doc.clone());
                }
            }
            if ui
                .add_enabled(idle && !dirty, Button::new("前往套用設定"))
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
        let available = ui.available_height().max(180.0);
        theme::recessed_box(ui, 8).show(ui, |ui| {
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
                                .frame(false)
                                .lock_focus(false)
                                .desired_width(f32::INFINITY)
                                .desired_rows(14),
                        )
                        .changed()
                    {
                        self.plan = None;
                    }
                });
        });
    }

    fn publication(&mut self, ui: &mut Ui) {
        ui.heading("套用到這台電腦");
        self.inspect_button(ui, inspector::Mode::Source, "逐行比較部署與來源");
        theme::compact_card(ui).inner_margin(10).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 5.0;
            self.show_publication_prerequisites(ui);
            self.show_scope_and_preview_trigger(ui);
        });
        if self.plan.is_some() {
            self.show_plan_card(ui);
        }
    }

    fn version_management(&mut self, ui: &mut Ui) {
        ui.heading("版本管理");
        self.inspect_button(ui, inspector::Mode::Versions, "比較歷史版本或不同 CLI");
        theme::compact_card(ui).inner_margin(10).show(ui, |ui| {
            ui.set_width(ui.available_width());
            self.rollback_controls(ui);
            self.release_cleanup(ui);
            self.evidence_storage(ui);
        });
    }

    fn show_publication_prerequisites(&mut self, ui: &mut Ui) {
        if !self.source_selected() {
            self.source_controls(ui);
            ui.separator();
        } else if let Some(workspace) = &self.workspace {
            let root = workspace.source.root();
            let name = crate::labels::file_name(root);
            egui::CollapsingHeader::new(format!("設定來源　{name}"))
                .id_salt(("publication-source", root))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new(root.display().to_string())
                            .monospace()
                            .small(),
                    );
                });
        }
        if self.runtime.is_none() && !self.busy() {
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(ui.visuals().warn_fg_color, "未連接 Harness 管理工具。");
                let reconnect = if self.source_selected() && !self.dirty() {
                    add_primary_button(ui, true, primary_button("重新連接", 13.5))
                } else {
                    ui.button("重新連接")
                };
                if reconnect.clicked() {
                    self.reload_deployment(ui.ctx());
                }
            });
        }
        if self.dirty() {
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(ui.visuals().warn_fg_color, "設定檔有未儲存的修改。");
                if ui.button("返回編輯").clicked() {
                    self.page = Page::Editor;
                }
            });
        }
    }

    fn show_scope_and_preview_trigger(&mut self, ui: &mut Ui) {
        let mut scope = self.scope;
        ui.add_enabled_ui(self.job.is_none(), |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.strong("套用範圍");
                scope_picker(ui, &mut scope);
            });
        });
        self.set_scope(scope);
        let desc = match scope {
            Scope::Instructions => "更新四個 CLI 的受管指令。",
            Scope::Skills => "依技能的角色設定同步到對應 CLI。",
            Scope::Configuration => "套用四個 CLI 的完整設定，包含 MCP、指令與技能。",
        };
        let preview_label = if self.plan.is_some() {
            "更新預覽"
        } else {
            "預覽變更"
        };
        let ready = self.can_preview();
        ui.horizontal_wrapped(|ui| {
            let preview = if ready && !self.plan.as_ref().is_some_and(|p| p.can_apply) {
                add_primary_button(ui, true, primary_button(preview_label, 13.5))
            } else {
                ui.add_enabled(ready, Button::new(preview_label))
            };
            if preview.clicked() {
                self.preview(ui.ctx());
            }
            secondary_label(ui, desc);
        });
    }

    fn show_plan_card(&mut self, ui: &mut Ui) {
        let ready = self.deployment_ready();
        let mut confirm_apply = false;
        if let Some(plan) = &self.plan {
            theme::compact_card(ui).inner_margin(10).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 5.0;
                ui.strong(if plan.can_apply {
                    "即將套用的變更"
                } else {
                    "設定已是最新"
                });
                theme::recessed_box(ui, 8).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal_wrapped(|ui| {
                        ui.label(format!("套用工具　{}", plan.tool_names()));
                        ui.separator();
                        ui.label(format!("變更位置　{} 個", plan.change_count));
                    });
                });
                if ready
                    && plan.can_apply
                    && add_primary_button(ui, true, primary_button("確認套用", 13.5)).clicked()
                {
                    confirm_apply = true;
                }
                let details = match plan.warning_count {
                    0 => "查看變更明細".to_owned(),
                    n => format!("查看 {n} 則提醒與變更明細"),
                };
                egui::CollapsingHeader::new(details)
                    .id_salt(("publication-details", &plan.hash))
                    .show(ui, |ui| {
                        theme::recessed_box(ui, 8).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.label(RichText::new(&plan.summary).monospace().size(12.5));
                        });
                    });
            });
        }
        if confirm_apply {
            self.publish(ui.ctx());
        }
    }

    fn release_cleanup(&mut self, ui: &mut Ui) {
        egui::CollapsingHeader::new("舊版本與空間清理").show(ui, |ui| {
            let ready = self.runtime.is_some() && !self.busy();
            let previous = self.retention_keep;
            ui.add_enabled_ui(ready, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label("額外保留最近版本");
                    for count in [0, 1, 3, 5] {
                        ui.selectable_value(&mut self.retention_keep, count, count.to_string());
                    }
                });
            });
            if previous != self.retention_keep {
                self.retention = None;
                self.lookup_notice = None;
            }
            secondary_label(ui, "使用中的版本與可辨識的引用會自動保留。數量是額外保留的最近版本。");
            if ui.add_enabled(ready, Button::new("查詢本機版本")).clicked() {
                self.start_lookup();
            }
            if let Some(notice) = &self.lookup_notice {
                show_notice_banner(ui, notice);
            }
            let Some(plan) = &self.retention else { return };
            for (label, entries) in [("保留", &plan.retained), ("可清理", &plan.candidates)] {
                for entry in entries {
                    let version = entry.label.as_deref().unwrap_or("版本名稱未知");
                    let age = entry
                        .created
                        .and_then(|time| time.elapsed().ok())
                        .map(|d| format!("本機建立於{}", crate::status::time_ago(d)))
                        .or_else(|| entry.modified.and_then(|time| time.elapsed().ok()).map(|d| format!("更新於{}", crate::status::time_ago(d))))
                        .unwrap_or_else(|| "建立時間未知".into());
                    ui.label(format!("{label}　{version}　{:.12}　{:.1} MB　{age}", entry.hash, entry.bytes as f64 / 1e6))
                        .on_hover_text(format!("{}\n{}", entry.hash, entry.reasons.join("\n")));
                }
            }
            if !plan.candidates.is_empty() {
                let impact = &plan.impact;
                ui.strong(format!("已檢查 {} 張本機收據 · 影響 {} 張 · 未知 {} 項", impact.checked, impact.affected.len(), impact.unknown.len()));
                secondary_label(
                    ui,
                    "檢查本機的指令、技能和設定交易。只列還原時會重新引用清理版本的收據。其他位置、封存收據和未能核對的項目仍可能受影響。",
                );
                if !impact.affected.is_empty() || !impact.unknown.is_empty() {
                    ui.collapsing("查看收據影響", |ui| {
                        for (id, hashes) in &impact.affected {
                            let versions = hashes.iter().map(|h| format!("{h:.12}")).collect::<Vec<_>>().join("、");
                            ui.label(format!("{id} → {versions}")).on_hover_text(hashes.iter().cloned().collect::<Vec<_>>().join("\n"));
                        }
                        for id in &impact.unknown {
                            ui.colored_label(ui.visuals().warn_fg_color, format!("無法完整核對　{id}"));
                        }
                    });
                }
            }
            if !plan.unknown_references.is_empty() {
                ui.colored_label(ui.visuals().warn_fg_color, "有版本引用無法確認，已暫停清理。")
                    .on_hover_text(plan.unknown_references.join("\n"));
            } else if plan.candidates.is_empty() {
                ui.label("目前沒有可清理的版本。");
            } else {
                let label = format!("清理 {} 個版本（{:.1} MB）…", plan.candidates.len(), plan.eligible_bytes as f64 / 1e6);
                if ui.add_enabled(ready, Button::new(label)).clicked() {
                    self.confirm = Some(Confirmation::Prune);
                }
            }
        });
    }

    fn rollback_controls(&mut self, ui: &mut Ui) {
        egui::CollapsingHeader::new("發布紀錄與還原").show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            ui.add_enabled_ui(!self.busy(), |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label("收據類型");
                    scope_picker(ui, &mut self.receipt_scope);
                });
                if let Some(hash) = self
                    .plan
                    .as_ref()
                    .map(|p| &p.hash)
                    .filter(|hash| !hash.is_empty())
                {
                    secondary_label(ui, &format!("預覽識別碼　{hash}"));
                }
                if ui.button("選擇收據檔…").clicked() {
                    self.submit(ui.ctx(), "正在選擇收據", || {
                        let picked = crate::platform::choose_harness_receipt()
                            .map_err(anyhow::Error::msg)?;
                        Ok(picked.map_or(Outcome::Cancelled, Outcome::ReceiptSelected))
                    });
                }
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
            let ready = self.runtime.is_some() && !self.should_hold_window() && path.is_absolute();
            if ui
                .add_enabled(ready, Button::new("還原這次變更…"))
                .clicked()
            {
                self.confirm = Some(Confirmation::Rollback(self.receipt_scope, path));
            }
        });
    }

    fn confirmation(&mut self, ctx: &egui::Context) {
        let Some(action) = &self.confirm else { return };
        let response = egui::Modal::new(egui::Id::new("harness-confirm")).show(ctx, |ui| {
            ui.set_max_width(440.0);
            let button = match action {
                Confirmation::Prune => {
                    ui.heading("永久刪除這些舊版本？");
                    if let Some(plan) = &self.retention {
                        ui.label(format!(
                            "共 {} 個版本，預計釋放 {:.1} MB。依賴這些版本的收據可能無法還原。",
                            plan.candidates.len(),
                            plan.eligible_bytes as f64 / 1e6
                        ));
                        ui.label(format!(
                            "已知影響 {} 張收據，另有 {} 項無法完整核對。",
                            plan.impact.affected.len(),
                            plan.impact.unknown.len()
                        ));
                    }
                    "永久刪除"
                }
                Confirmation::Discard => {
                    ui.heading("捨棄未儲存的修改？");
                    if let Some(draft) = &self.draft {
                        ui.label(draft.doc.relative.display().to_string());
                    }
                    "捨棄修改"
                }
                Confirmation::Rollback(scope, path) => {
                    ui.heading("還原這次套用的變更？");
                    ui.label(format!("{}交易收據", scope_name(*scope)));
                    ui.label(path.display().to_string());
                    "確認還原"
                }
            };
            ui.add_space(8.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button(button).clicked() {
                    Some(true)
                } else if ui.button("取消").clicked() {
                    Some(false)
                } else {
                    None
                }
            })
            .inner
        });
        if response.inner == Some(true) {
            match self.confirm.take() {
                Some(Confirmation::Prune) if !self.busy() => {
                    if let (Some(runtime), Some(plan)) =
                        (self.runtime.clone(), self.retention.take())
                    {
                        self.submit(ctx, "正在清理舊版本", move || {
                            let keep = plan.keep;
                            let bytes = runtime.prune(plan)?;
                            Ok(Outcome::Pruned {
                                bytes,
                                refreshed: runtime.retention_plan_with_keep(keep),
                            })
                        });
                    }
                }
                Some(Confirmation::Discard) => self.discard_draft(),
                Some(Confirmation::Rollback(scope, path)) => self.rollback(ctx, scope, path),
                Some(Confirmation::Prune) | None => (),
            }
        } else if response.inner == Some(false) || response.should_close() {
            self.confirm = None;
        }
    }
}

fn show_workspace_switcher(ui: &mut Ui, current: Page, settings_page: Page, selected: &mut Page) {
    let settings_target = if current.is_settings() {
        current
    } else {
        settings_page
    };
    let mut pick = current;
    let options = [
        (Page::Notes, "筆記", "⌘1"),
        (Page::Backup, "備份", "⌘2"),
        (settings_target, "Harness 設定", ""),
    ];
    segmented(ui, &mut pick, &options);
    if pick != current {
        *selected = pick;
    }
}

fn show_notice_banner(ui: &mut Ui, notice: &Notice) {
    let colors = theme::of(ui);
    let (fill, border, fg) = if notice.error {
        let err = ui.visuals().error_fg_color;
        (theme::tint(err, ui), err.gamma_multiply(0.35), err)
    } else {
        (colors.surface, colors.separator, colors.text)
    };
    egui::Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0_f32, border))
        .corner_radius(theme::CONTROL_RADIUS)
        .inner_margin(10)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ScrollArea::vertical()
                .id_salt("action-status")
                .max_height(76.0)
                .show(ui, |ui| {
                    ui.colored_label(fg, &notice.text);
                });
        });
}

fn scope_picker(ui: &mut Ui, selected: &mut Scope) {
    let options = [
        (Scope::Instructions, scope_name(Scope::Instructions), ""),
        (Scope::Skills, scope_name(Scope::Skills), ""),
        (Scope::Configuration, scope_name(Scope::Configuration), ""),
    ];
    segmented(ui, selected, &options);
}

fn scope_name(scope: Scope) -> &'static str {
    match scope {
        Scope::Instructions => "指令",
        Scope::Skills => "技能",
        Scope::Configuration => "完整配置",
    }
}

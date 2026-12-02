//! The 歷史 mode of the editor panel: backed-up versions of the open note,
//! a read-only view of one, and ways to get its text back without touching the note.

use crate::history::{self, HistoryError, NoteVersion, VersionTextError};
use crate::status::time_ago;
use crate::theme;
use eframe::egui::{self, RichText};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

const LIST_WIDTH: f32 = 168.0;
/// Below this width, a version picker leaves the full line available for reading.
const TWO_COLUMN_WIDTH: f32 = 480.0;
const HISTORY_MAX_WIDTH: f32 = 760.0;

/// Loaded once per note and per chosen version; git never runs on a plain repaint,
/// failures included.
#[derive(Default)]
pub struct HistoryPanel {
    note: Option<PathBuf>,
    versions: Option<Result<Vec<NoteVersion>, HistoryError>>,
    selected: Option<usize>,
    /// Text of the selected version, or why it cannot be shown.
    shown: Option<Result<String, VersionTextError>>,
    notice: String,
}

impl HistoryPanel {
    /// Drops what was loaded, so entering 歷史 again reads fresh versions.
    pub fn forget(&mut self) {
        if self.note.is_some() {
            *self = Self::default();
        }
    }

    /// Returns the path of a note saved from an old version, to be opened.
    /// `can_write` is false while a backup runs, so a half-written copy is never committed.
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        note: &Path,
        git: &Path,
        can_write: bool,
    ) -> Option<PathBuf> {
        if self.note.as_deref() != Some(note) {
            self.load(note, git);
        }
        theme::centered_column(ui, HISTORY_MAX_WIDTH, |ui| {
            self.show_loaded(ui, note, git, can_write)
        })
    }

    fn show_loaded(
        &mut self,
        ui: &mut egui::Ui,
        note: &Path,
        git: &Path,
        can_write: bool,
    ) -> Option<PathBuf> {
        let versions = match &self.versions {
            Some(Err(HistoryError::NoVersions)) | None => {
                theme::recessed_box(ui, 14).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    crate::widgets::secondary_label(
                        ui,
                        "還沒有備份過的版本。自動備份建立版本後，就會出現在這裡。",
                    );
                });
                return None;
            }
            Some(Err(HistoryError::Failed(raw))) => {
                ui.colored_label(ui.visuals().error_fg_color, "讀不到備份紀錄")
                    .on_hover_text(raw);
                return None;
            }
            Some(Ok(versions)) => versions,
        };
        if ui.available_width() < TWO_COLUMN_WIDTH {
            let mut selected = self.selected;
            ui.horizontal_wrapped(|ui| {
                let label = ui.label("備份版本");
                egui::ComboBox::from_id_salt(("history-picker", note))
                    .selected_text(self.selected_when().as_deref().unwrap_or("選擇版本"))
                    .show_ui(ui, |ui| {
                        for (index, version) in versions.iter().enumerate() {
                            ui.selectable_value(&mut selected, Some(index), &version.when);
                        }
                    })
                    .response
                    .labelled_by(label.id)
                    .on_hover_text("只列出已備份的版本，不含改名前的");
            });
            if let Some(index) = selected.filter(|index| self.selected != Some(*index)) {
                self.select(index, note, git);
            }
            return self.show_selected(ui, note, can_write);
        }
        let mut saved = None;
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 16.0;
            self.show_version_list(ui, note, git);
            ui.vertical(|ui| saved = self.show_selected(ui, note, can_write));
        });
        saved
    }

    fn load(&mut self, note: &Path, git: &Path) {
        *self = Self {
            note: Some(note.to_path_buf()),
            versions: Some(history::note_versions(git, note)),
            ..Self::default()
        };
        if matches!(self.versions, Some(Ok(_))) {
            self.select(0, note, git);
        }
    }

    fn select(&mut self, index: usize, note: &Path, git: &Path) {
        let Some(Ok(versions)) = &self.versions else {
            return;
        };
        let Some(version) = versions.get(index) else {
            return;
        };
        let text = history::note_text_at(git, note, &version.rev);
        self.selected = Some(index);
        self.shown = Some(text);
        self.notice.clear();
    }

    fn show_version_list(&mut self, ui: &mut egui::Ui, note: &Path, git: &Path) {
        let Some(Ok(versions)) = &self.versions else {
            return;
        };
        let now = SystemTime::now();
        let mut clicked = None;
        theme::recessed_box(ui, 8).show(ui, |ui| {
            ui.set_width(LIST_WIDTH);
            let caption = RichText::new("只列出已備份的版本，不含改名前的").small();
            ui.label(caption.color(crate::widgets::secondary_color(ui)));
            ui.add_space(4.0);
            egui::ScrollArea::vertical()
                .id_salt("history-list")
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    for (index, version) in versions.iter().enumerate() {
                        let age = time_ago(
                            now.duration_since(version.committed_at).unwrap_or_default(),
                        );
                        let row = crate::widgets::note_row(
                            ui,
                            &version.when,
                            &age,
                            self.selected == Some(index),
                        );
                        if row.clicked() {
                            clicked = Some(index);
                        }
                    }
                });
        });
        if let Some(index) = clicked.filter(|index| self.selected != Some(*index)) {
            self.select(index, note, git);
        }
    }

    fn show_selected(&mut self, ui: &mut egui::Ui, note: &Path, can_write: bool) -> Option<PathBuf> {
        let text = match &self.shown {
            Some(Ok(text)) => text,
            Some(Err(VersionTextError::NotText)) => {
                ui.colored_label(ui.visuals().error_fg_color, "這個版本不是文字，無法顯示");
                return None;
            }
            Some(Err(VersionTextError::Failed(raw))) => {
                ui.colored_label(ui.visuals().error_fg_color, "這個版本無法顯示")
                    .on_hover_text(raw);
                return None;
            }
            None => return None,
        };
        let when = self.selected_when().unwrap_or_default();
        let mut saved = None;
        ui.horizontal_wrapped(|ui| {
            if ui.button("複製內容").clicked() {
                ui.ctx().copy_text(text.clone());
                self.notice = "已複製到剪貼簿".into();
            }
            let save_button = ui
                .add_enabled(can_write, egui::Button::new("另存成新筆記"))
                .on_hover_text("原本的筆記不會被改動")
                .on_disabled_hover_text("正在備份，請稍候");
            if save_button.clicked() {
                match history::save_as_new_note(note, &when, text) {
                    Ok(path) => saved = Some(path),
                    Err(err) => self.notice = format!("另存失敗：{err:#}"),
                }
            }
            if !self.notice.is_empty() {
                crate::widgets::secondary_label(ui, &self.notice);
            }
        });
        ui.add_space(4.0);
        show_read_only(ui, text);
        saved
    }

    fn selected_when(&self) -> Option<String> {
        let Some(Ok(versions)) = &self.versions else {
            return None;
        };
        versions.get(self.selected?).map(|version| version.when.clone())
    }
}

/// Selectable but not editable; the note in the editor is never changed from here.
fn show_read_only(ui: &mut egui::Ui, text: &str) {
    let mut view = text;
    theme::recessed_box(ui, 12).show(ui, |ui| {
        egui::ScrollArea::vertical()
            .id_salt("history-text")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.add_sized(
                    ui.available_size(),
                    egui::TextEdit::multiline(&mut view)
                        .frame(false)
                        .font(egui::FontId::proportional(15.0)),
                );
            });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Width left for the chosen version at the smallest window, 640×420.
    const NARROW_COLUMN: f32 = 150.0;

    #[test]
    fn a_narrow_history_uses_one_column_for_the_picker_and_document() {
        let ctx = egui::Context::default();
        crate::theme::apply_style(&ctx);
        let note = Path::new("/notes/test.md");
        let date = "2026-12-01 10:30";
        let text = "Contents of the selected version";
        let mut panel = HistoryPanel {
            note: Some(note.to_path_buf()),
            versions: Some(Ok(vec![NoteVersion {
                rev: "fixture".into(),
                committed_at: SystemTime::UNIX_EPOCH,
                when: date.into(),
            }])),
            selected: Some(0),
            shown: Some(Ok(text.into())),
            ..HistoryPanel::default()
        };
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(280.0, 360.0),
            )),
            ..Default::default()
        };
        let output = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let _ = panel.show(ui, note, Path::new("git"), true);
            });
        });
        let position = |label: &str| {
            output
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(item) if item.galley.text() == label => {
                        Some(item.visual_bounding_rect())
                    }
                    _ => None,
                })
                .unwrap()
        };
        let picker = position(date);
        let content = position(text);
        assert!(picker.bottom() < content.top());
        assert!(content.left() < 36.0 && content.right() < 280.0);
    }

    #[test]
    fn the_actions_of_a_version_wrap_instead_of_running_past_a_narrow_column() {
        let ctx = egui::Context::default();
        crate::theme::apply_style(&ctx);
        let mut panel = HistoryPanel {
            shown: Some(Ok("old text".to_string())),
            ..HistoryPanel::default()
        };
        let mut used = egui::Rect::NOTHING;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(NARROW_COLUMN, 400.0),
            )),
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default()
                .frame(egui::Frame::new())
                .show(ctx, |ui| {
                    let _ = panel.show_selected(ui, Path::new("/n/a.md"), true);
                    used = ui.min_rect();
                });
        });
        assert!(used.right() <= NARROW_COLUMN + 0.5, "{used:?}");
    }
}

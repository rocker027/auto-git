//! The 歷史 mode of the editor panel: backed-up versions of the open note,
//! a read-only view of one, and ways to get its text back without touching the note.

use crate::history::{self, HistoryError, NoteVersion, VersionTextError};
use crate::status::time_ago;
use crate::theme;
use eframe::egui::{self, RichText};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::Duration;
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
    pending_versions: Option<Receiver<Result<Vec<NoteVersion>, HistoryError>>>,
    pending_text: Option<Receiver<Result<String, VersionTextError>>>,
    cache: VecDeque<(String, Result<String, VersionTextError>)>,
    current: Option<String>,
    compare: bool,
}

impl HistoryPanel {
    pub fn show_with_current(
        &mut self,
        ui: &mut egui::Ui,
        note: &Path,
        git: &Path,
        can_write: bool,
        current: &str,
    ) -> Option<PathBuf> {
        if self.note.as_deref() != Some(note) {
            self.load(note, git);
        }
        if self.current.as_deref() != Some(current) {
            self.current = Some(current.to_owned());
        }
        self.show(ui, note, git, can_write)
    }

    fn poll(&mut self, note: &Path, git: &Path) {
        if let Some(receiver) = &self.pending_versions {
            let result = match receiver.try_recv() {
                Ok(value) => Some(value),
                Err(TryRecvError::Disconnected) => {
                    Some(Err(HistoryError::Failed("讀取工作中止，請重新整理".into())))
                }
                Err(TryRecvError::Empty) => None,
            };
            if let Some(result) = result {
                self.pending_versions = None;
                self.versions = Some(result);
                self.select(0, note, git);
            }
        }
        if let Some(receiver) = &self.pending_text {
            let result = match receiver.try_recv() {
                Ok(value) => Some(value),
                Err(TryRecvError::Disconnected) => Some(Err(VersionTextError::Failed(
                    "讀取工作中止，請重新選擇版本".into(),
                ))),
                Err(TryRecvError::Empty) => None,
            };
            if let Some(result) = result {
                self.pending_text = None;
                let bytes = result.as_ref().map_or(0, String::len);
                while self.cache.len() >= 8
                    || self
                        .cache
                        .iter()
                        .map(|(_, r)| r.as_ref().map_or(0, String::len))
                        .sum::<usize>()
                        + bytes
                        > 8 * 1024 * 1024
                {
                    if self.cache.pop_front().is_none() {
                        break;
                    }
                }
                if bytes <= 8 * 1024 * 1024 {
                    if let Some(Ok(versions)) = &self.versions {
                        if let Some(version) = self.selected.and_then(|i| versions.get(i)) {
                            self.cache.push_back((version.rev.clone(), result.clone()));
                        }
                    }
                }
                self.shown = Some(result);
            }
        }
    }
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
        self.poll(note, git);
        if self.pending_versions.is_some() || self.pending_text.is_some() {
            ui.ctx().request_repaint_after(Duration::from_millis(40));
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
        if self.pending_versions.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("正在讀取備份紀錄…");
            });
            return None;
        }
        if ui.button("重新整理版本").clicked() {
            let current = self.current.take();
            self.load(note, git);
            self.current = current;
            return None;
        }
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
                ui.colored_label(
                    ui.visuals().error_fg_color,
                    "讀不到備份紀錄，請重新整理版本",
                );
                ui.add(egui::Label::new(raw).wrap());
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
        let (sender, receiver) = mpsc::channel();
        *self = Self {
            note: Some(note.to_path_buf()),
            pending_versions: Some(receiver),
            ..Self::default()
        };
        let (note, git) = (note.to_owned(), git.to_owned());
        std::thread::spawn(move || {
            let _ = sender.send(history::note_versions(&git, &note));
        });
    }

    fn select(&mut self, index: usize, note: &Path, git: &Path) {
        let Some(Ok(versions)) = &self.versions else {
            return;
        };
        let Some(version) = versions.get(index) else {
            return;
        };
        let rev = version.rev.clone();
        self.selected = Some(index);
        self.pending_text = None;
        self.shown = self
            .cache
            .iter()
            .find(|(key, _)| key == &rev)
            .map(|(_, value)| value.clone());
        self.notice.clear();
        if self.shown.is_some() {
            return;
        }
        let (sender, receiver) = mpsc::channel();
        self.pending_text = Some(receiver);
        let (note, git) = (note.to_owned(), git.to_owned());
        std::thread::spawn(move || {
            let _ = sender.send(history::note_text_at(&git, &note, &rev));
        });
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
                        let age =
                            time_ago(now.duration_since(version.committed_at).unwrap_or_default());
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

    fn show_selected(
        &mut self,
        ui: &mut egui::Ui,
        note: &Path,
        can_write: bool,
    ) -> Option<PathBuf> {
        if self.pending_text.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("正在讀取版本內容…");
            });
            return None;
        }
        let text = match &self.shown {
            Some(Ok(text)) => text,
            Some(Err(VersionTextError::NotText)) => {
                ui.colored_label(ui.visuals().error_fg_color, "這個版本不是文字，無法顯示");
                return None;
            }
            Some(Err(VersionTextError::Failed(raw))) => {
                ui.colored_label(
                    ui.visuals().error_fg_color,
                    "這個版本無法顯示，請重新整理版本",
                );
                ui.add(egui::Label::new(raw).wrap());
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
        if let Some(current) = &self.current {
            ui.checkbox(&mut self.compare, "與目前編輯內容比較");
            if self.compare {
                show_diff(ui, current, text);
            } else {
                show_read_only(ui, text);
            }
        } else {
            show_read_only(ui, text);
        }
        saved
    }

    fn selected_when(&self) -> Option<String> {
        let Some(Ok(versions)) = &self.versions else {
            return None;
        };
        versions
            .get(self.selected?)
            .map(|version| version.when.clone())
    }
}

/// Compares complete lines in linear time. Only visible rows are laid out.
/// The changed middle is shown as two blocks, retaining all text without a quadratic LCS.
pub(crate) fn show_diff(ui: &mut egui::Ui, local: &str, other: &str) {
    if local == other {
        ui.label("內容相同");
        return;
    }
    let (left, right, prefix, suffix) = diff_parts(local, other);
    ui.label("− 目前編輯內容　＋ 比較版本（變更區段）");
    if local.ends_with('\n') != other.ends_with('\n') {
        ui.label("兩個版本的結尾換行不同");
    }
    let removed = left.len() - prefix - suffix;
    let added = right.len() - prefix - suffix;
    let rows = prefix + removed + added + suffix;
    let height = ui.text_style_height(&egui::TextStyle::Monospace);
    egui::ScrollArea::both()
        .id_salt("version-diff")
        .auto_shrink([false, false])
        .show_rows(ui, height, rows, |ui, range| {
            for row in range {
                let (marker, text, color) = if row < prefix {
                    (" ", left[row], ui.visuals().text_color())
                } else if row < prefix + removed {
                    ("−", left[row], ui.visuals().error_fg_color)
                } else if row < prefix + removed + added {
                    ("+", right[row - removed], ui.visuals().warn_fg_color)
                } else {
                    (" ", left[row - added], ui.visuals().text_color())
                };
                // A single very long line must not produce an unbounded glyph layout.
                let text = text.trim_end_matches(['\r', '\n']);
                let clipped: String = text.chars().take(2000).collect();
                let ellipsis = if clipped.len() < text.len() {
                    " …（此行僅顯示前 2000 字）"
                } else {
                    ""
                };
                ui.add(
                    egui::Label::new(
                        RichText::new(format!("{marker} {clipped}{ellipsis}"))
                            .monospace()
                            .color(color),
                    )
                    .wrap_mode(egui::TextWrapMode::Extend),
                );
            }
        });
}

fn diff_parts<'a>(local: &'a str, other: &'a str) -> (Vec<&'a str>, Vec<&'a str>, usize, usize) {
    // split_inclusive preserves terminal-newline differences.
    let left: Vec<_> = local.split_inclusive('\n').collect();
    let right: Vec<_> = other.split_inclusive('\n').collect();
    let prefix = left.iter().zip(&right).take_while(|(a, b)| a == b).count();
    let suffix = left[prefix..]
        .iter()
        .rev()
        .zip(right[prefix..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    (left, right, prefix, suffix)
}

/// Selectable but not editable; the note in the editor is never changed from here.
fn show_read_only(ui: &mut egui::Ui, text: &str) {
    if text.len() > 256 * 1024 {
        ui.label("大型版本以逐行方式顯示，可使用「複製內容」取得全文。");
        let lines: Vec<_> = text.lines().collect();
        let height = ui.text_style_height(&egui::TextStyle::Monospace);
        egui::ScrollArea::both()
            .id_salt("history-large-text")
            .auto_shrink([false, false])
            .show_rows(ui, height, lines.len(), |ui, range| {
                for row in range {
                    let line: String = lines[row].chars().take(2000).collect();
                    let clipped = if line.len() < lines[row].len() {
                        " …（此行僅顯示前 2000 字）"
                    } else {
                        ""
                    };
                    ui.add(
                        egui::Label::new(RichText::new(format!("{line}{clipped}")).monospace())
                            .wrap_mode(egui::TextWrapMode::Extend),
                    );
                }
            });
        return;
    }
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

    fn versions() -> Vec<NoteVersion> {
        ["old", "new"]
            .into_iter()
            .map(|rev| NoteVersion {
                rev: rev.into(),
                when: rev.into(),
                committed_at: SystemTime::UNIX_EPOCH,
            })
            .collect()
    }

    #[test]
    fn background_reads_real_git_history_and_selected_text() {
        let dir = tempfile::tempdir().unwrap();
        let git = Path::new("git");
        for args in [
            vec!["init", "-q"],
            vec!["config", "user.name", "fixture"],
            vec!["config", "user.email", "fixture@example.invalid"],
            vec!["config", "commit.gpgsign", "false"],
        ] {
            assert!(crate::git_ops::run_git(git, dir.path(), &args)
                .unwrap()
                .status
                .success());
        }
        let note = dir.path().join("note.md");
        std::fs::write(&note, "backed up\n").unwrap();
        for args in [
            vec!["add", "note.md"],
            vec!["-c", "core.hooksPath=/dev/null", "commit", "-qm", "fixture"],
        ] {
            assert!(crate::git_ops::run_git(git, dir.path(), &args)
                .unwrap()
                .status
                .success());
        }
        let mut panel = HistoryPanel::default();
        panel.load(&note, git);
        assert!(panel.versions.is_none() && panel.pending_versions.is_some());
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while panel.shown.is_none() && std::time::Instant::now() < deadline {
            panel.poll(&note, git);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(panel.shown, Some(Ok("backed up\n".into())));
        assert_eq!(panel.cache.len(), 1);
    }

    #[test]
    fn late_content_cannot_replace_a_cached_selection() {
        let (sender, receiver) = mpsc::channel();
        let mut panel = HistoryPanel {
            versions: Some(Ok(versions())),
            selected: Some(0),
            pending_text: Some(receiver),
            cache: VecDeque::from([("new".into(), Ok("new text".into()))]),
            ..Default::default()
        };
        panel.select(1, Path::new("note.md"), Path::new("git"));
        assert!(sender.send(Ok("stale".into())).is_err());
        panel.poll(Path::new("note.md"), Path::new("git"));
        assert_eq!(panel.shown, Some(Ok("new text".into())));
        assert!(panel.pending_text.is_none());
    }

    #[test]
    fn forgetting_a_note_rejects_old_list_and_content_results() {
        let (sender, receiver) = mpsc::channel();
        let mut panel = HistoryPanel {
            note: Some("old.md".into()),
            pending_versions: Some(receiver),
            ..Default::default()
        };
        panel.forget();
        assert!(sender.send(Ok(versions())).is_err());
        assert!(panel.note.is_none() && panel.versions.is_none());
    }

    #[test]
    fn completed_content_is_cached_and_large_content_is_not_retained_twice() {
        let mut panel = HistoryPanel {
            versions: Some(Ok(versions())),
            selected: Some(0),
            ..Default::default()
        };
        for text in ["old text".to_owned(), "a".repeat(8 * 1024 * 1024 + 1)] {
            let (sender, receiver) = mpsc::channel();
            panel.pending_text = Some(receiver);
            sender.send(Ok(text.clone())).unwrap();
            panel.poll(Path::new("note.md"), Path::new("git"));
            assert_eq!(panel.shown.as_ref().unwrap().as_ref().unwrap(), &text);
            if text.len() < 1024 {
                assert_eq!(panel.cache.len(), 1);
            } else {
                assert!(panel.cache.is_empty());
            }
        }
    }

    #[test]
    fn diff_preserves_terminal_newlines_and_empty_sides() {
        let (a, b, prefix, suffix) = diff_parts("same\nold\ntail\n", "same\nnew\ntail\n");
        assert_eq!((prefix, suffix), (1, 1));
        assert_eq!(a[1], "old\n");
        assert_eq!(b[1], "new\n");
        assert_eq!(diff_parts("line", "line\n").2, 0);
        assert_eq!(diff_parts("", "line").0.len(), 0);
        assert_eq!(diff_parts("line", "").1.len(), 0);
    }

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

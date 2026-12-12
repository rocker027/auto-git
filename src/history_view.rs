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
const VERSION_SCOPE: &str = "含 Git 辨識的改名版本";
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
    limit: usize,
    more: bool,
    resume: usize,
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
            if let Some(mut result) = result {
                self.pending_versions = None;
                if let Ok(versions) = &mut result {
                    self.more = versions.len() > self.limit;
                    versions.truncate(self.limit);
                    self.resume = self.resume.min(versions.len().saturating_sub(1));
                }
                self.versions = Some(result);
                self.select(self.resume, note, git);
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
        // The two scroll areas need the full pane, not the height of a toolbar row.
        let mut pane = ui.available_rect_before_wrap();
        let inset = ((pane.width() - HISTORY_MAX_WIDTH) * 0.5).max(0.0);
        pane = pane.shrink2(egui::vec2(inset, 0.0));
        ui.scope_builder(egui::UiBuilder::new().max_rect(pane), |ui| {
            self.show_loaded(ui, note, git, can_write)
        })
        .inner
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
        let mut expand = false;
        let refresh = ui
            .horizontal_wrapped(|ui| {
                let refresh = ui.button("重新整理版本").clicked();
                if self.more {
                    expand = ui.button("載入更早 50 筆").clicked();
                }
                if let Some(Ok(versions)) = &self.versions {
                    if let Some(v) = self.selected.and_then(|i| versions.get(i)) {
                        ui.add(
                            egui::Label::new(v.historical_path.display().to_string()).truncate(),
                        )
                        .on_hover_text(v.historical_path.display().to_string());
                    }
                }
                refresh
            })
            .inner;
        if expand {
            let current = self.current.take();
            self.load_limit(note, git, self.limit + history::MAX_VERSIONS, self.limit);
            self.current = current;
            return None;
        }
        if refresh {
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
                    .selected_text(
                        selected
                            .and_then(|i| versions.get(i))
                            .map(|version| picker_label(version, versions))
                            .unwrap_or_else(|| "選擇版本".into()),
                    )
                    .show_ui(ui, |ui| {
                        for (index, version) in versions.iter().enumerate() {
                            ui.selectable_value(
                                &mut selected,
                                Some(index),
                                picker_label(version, versions),
                            );
                        }
                    })
                    .response
                    .labelled_by(label.id)
                    .on_hover_text(VERSION_SCOPE);
                // The picker remains available when shortcuts would cost a reading row.
                let button_font = egui::TextStyle::Button.resolve(ui.style());
                let button_pair = 2.0
                    * (2.0 * button_font.size + 2.0 * ui.spacing().button_padding.x)
                    + ui.spacing().item_spacing.x;
                if let Some(index) = selected.filter(|_| {
                    versions.len() > 1 && ui.available_size_before_wrap().x >= button_pair
                }) {
                    if ui
                        .add_enabled(index > 0, egui::Button::new("較新"))
                        .clicked()
                    {
                        selected = index.checked_sub(1);
                    }
                    if ui
                        .add_enabled(index + 1 < versions.len(), egui::Button::new("較舊"))
                        .clicked()
                    {
                        selected = Some(index + 1);
                    }
                }
            });
            if let Some(index) = selected.filter(|index| self.selected != Some(*index)) {
                self.select(index, note, git);
            }
            return self.show_selected(ui, note, can_write);
        }
        let mut saved = None;
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 16.0;
            ui.vertical(|ui| self.show_version_list(ui, note, git));
            ui.vertical(|ui| saved = self.show_selected(ui, note, can_write));
        });
        saved
    }

    fn load(&mut self, note: &Path, git: &Path) {
        self.load_limit(note, git, history::MAX_VERSIONS, 0);
    }
    fn load_limit(&mut self, note: &Path, git: &Path, limit: usize, resume: usize) {
        let (sender, receiver) = mpsc::channel();
        *self = Self {
            note: Some(note.to_path_buf()),
            pending_versions: Some(receiver),
            limit,
            resume,
            ..Self::default()
        };
        let (note, git) = (note.to_owned(), git.to_owned());
        std::thread::spawn(move || {
            let _ = sender.send(history::versions(&git, &note, limit.saturating_add(1)));
        });
    }

    fn select(&mut self, index: usize, note: &Path, git: &Path) {
        let Some(Ok(versions)) = &self.versions else {
            return;
        };
        let Some(version) = versions.get(index) else {
            return;
        };
        let version = version.clone();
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
            let _ = sender.send(history::version_text(&git, &note, &version));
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
            let caption = RichText::new(VERSION_SCOPE).small();
            ui.add(egui::Label::new(caption.color(crate::widgets::secondary_color(ui))).wrap());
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
                            &format!("{:.7} · {age}", version.rev),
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

fn picker_label(version: &NoteVersion, versions: &[NoteVersion]) -> String {
    if versions
        .iter()
        .any(|other| other.when == version.when && other.rev != version.rev)
    {
        format!("{} · {:.7}", version.when, version.rev)
    } else {
        version.when.clone()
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
                historical_path: PathBuf::new(),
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

    fn history_frame(
        ctx: &egui::Context,
        panel: &mut HistoryPanel,
        width: f32,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(width, 540.0),
            )),
            events,
            ..Default::default()
        };
        ctx.run(input, |ctx| {
            egui::CentralPanel::default()
                .frame(egui::Frame::new())
                .show(ctx, |ui| {
                    panel.show(ui, Path::new("notes.md"), Path::new("git"), true);
                });
        })
    }

    fn same_minute_history() -> HistoryPanel {
        let revisions = ["aa11111a", "bb22222b", "cc33333c"];
        HistoryPanel {
            note: Some("notes.md".into()),
            versions: Some(Ok(revisions
                .map(|rev| NoteVersion {
                    historical_path: PathBuf::new(),
                    rev: rev.into(),
                    when: "2026-12-01 10:30".into(),
                    committed_at: SystemTime::UNIX_EPOCH,
                })
                .to_vec())),
            selected: Some(0),
            shown: Some(Ok("complete\n".repeat(80))),
            cache: VecDeque::from([("bb22222b".into(), Ok("review".into()))]),
            current: Some("current".into()),
            ..Default::default()
        }
    }

    #[test]
    fn narrow_picker_and_adjacent_buttons_switch_the_visible_version() {
        let ctx = egui::Context::default();
        crate::theme::apply_style(&ctx);
        ctx.style_mut(|style| style.animation_time = 0.0);
        let mut panel = same_minute_history();
        panel
            .cache
            .push_front(("aa11111a".into(), Ok("complete".into())));
        let click = |panel: &mut HistoryPanel, label: &str| {
            let frame = history_frame(&ctx, panel, 420.0, vec![]);
            let pos = frame
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text().contains(label) => {
                        Some(t.visual_bounding_rect().intersect(s.clip_rect).center())
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing {label}"));
            for pressed in [true, false] {
                history_frame(
                    &ctx,
                    panel,
                    420.0,
                    vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                );
            }
        };
        click(&mut panel, "較新");
        assert_eq!(panel.selected, Some(0));
        click(&mut panel, "較舊");
        assert_eq!(panel.shown, Some(Ok("review".into())));
        click(&mut panel, "較新");
        assert_eq!(panel.shown, Some(Ok("complete".into())));
        click(&mut panel, "aa11111");
        history_frame(&ctx, &mut panel, 420.0, vec![]);
        click(&mut panel, "bb22222");
        assert_eq!(panel.shown, Some(Ok("review".into())));
    }

    #[test]
    fn wide_history_has_separate_clickable_rows_for_same_minute_commits() {
        for width in [TWO_COLUMN_WIDTH, 720.0, 960.0] {
            let ctx = egui::Context::default();
            crate::theme::apply_style(&ctx);
            let mut panel = same_minute_history();
            let frame = history_frame(&ctx, &mut panel, width, vec![]);
            let rows: Vec<_> = frame
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == "2026-12-01 10:30" => {
                        Some(t.visual_bounding_rect().intersect(s.clip_rect))
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(rows.len(), 3, "missing rows at width {width}");
            assert!(rows.iter().all(|rect| rect.width() > 80.0), "{rows:?}");
            assert!(rows.windows(2).all(|pair| pair[0].bottom() < pair[1].top()));
            for code in ["aa11111", "bb22222", "cc33333"] {
                assert!(frame.shapes.iter().any(|s| matches!(&s.shape,
                    egui::Shape::Text(t) if t.galley.text().contains(code))));
            }
            let pos = rows[1].center();
            for pressed in [true, false] {
                history_frame(
                    &ctx,
                    &mut panel,
                    width,
                    vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                );
            }
            assert_eq!(panel.shown, Some(Ok("review".into())));
        }
    }

    #[test]
    fn history_text_and_diff_take_the_remaining_height_on_both_layouts() {
        for width in [340.0, 479.0, 480.0, 720.0, 960.0] {
            for compare in [false, true] {
                let ctx = egui::Context::default();
                crate::theme::apply_style(&ctx);
                let mut panel = same_minute_history();
                panel.compare = compare;
                let frame = history_frame(&ctx, &mut panel, width, vec![]);
                let clip = frame
                    .shapes
                    .iter()
                    .find_map(|s| match &s.shape {
                        egui::Shape::Text(t) if t.galley.text().contains("complete") => {
                            Some(s.clip_rect)
                        }
                        _ => None,
                    })
                    .unwrap();
                assert!(
                    clip.height() > 300.0 && clip.bottom() > 500.0,
                    "{width}, compare={compare}, {clip:?}"
                );
            }
        }
    }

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
                historical_path: PathBuf::new(),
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

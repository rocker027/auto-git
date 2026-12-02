//! Keyboard shortcuts and the two-destination switcher for Note Sync workspaces.

use crate::controls::segmented;
use eframe::egui::Ui;

/// Which top-level destination Note Sync shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    /// Note sidebar on the left and the open document on the right.
    Notes,
    /// Full-width backup status, schedule, remote sync and watched folders.
    Backup,
}

impl Tab {
    pub const ALL: [Self; 2] = [Self::Notes, Self::Backup];

    pub fn label(self) -> &'static str {
        match self {
            Self::Notes => "筆記",
            Self::Backup => "備份",
        }
    }

    pub fn shortcut(self) -> &'static str {
        match self {
            Self::Notes => "⌘1",
            Self::Backup => "⌘2",
        }
    }
}

/// Keyboard requests that can change the destination this frame.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TabKeys {
    /// ⌘F: jumps to Notes and focuses the search field.
    pub find: bool,
    /// ⌘1
    pub notes: bool,
    /// ⌘2
    pub backup: bool,
}

/// The destination after this frame's shortcuts. ⌘F wins so the search field exists to take focus.
pub fn tab_after_keys(current: Tab, keys: TabKeys) -> Tab {
    if keys.find || keys.notes {
        Tab::Notes
    } else if keys.backup {
        Tab::Backup
    } else {
        current
    }
}

/// Compact recessed toolbar switcher for standalone Note Sync.
pub fn show(ui: &mut Ui, current: Tab) -> Option<Tab> {
    let mut next = current;
    let options = [
        (Tab::Notes, Tab::Notes.label(), Tab::Notes.shortcut()),
        (Tab::Backup, Tab::Backup.label(), Tab::Backup.shortcut()),
    ];
    segmented(ui, &mut next, &options);
    (next != current).then_some(next)
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{self, pos2, vec2, Pos2, Rect};

    const NARROW: f32 = 196.0;

    fn frame(ctx: &egui::Context, current: Tab, events: Vec<egui::Event>) -> (Option<Tab>, Rect) {
        let mut clicked = None;
        let mut bar = Rect::NOTHING;
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(NARROW, 420.0))),
            events,
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default()
                .frame(egui::Frame::new())
                .show(ctx, |ui| {
                    let row = ui.horizontal(|ui| {
                        clicked = show(ui, current);
                    });
                    bar = row.response.rect;
                });
        });
        (clicked, bar)
    }

    fn click(pos: Pos2) -> Vec<egui::Event> {
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        vec![egui::Event::PointerMoved(pos), button(true), button(false)]
    }

    #[test]
    fn clicking_the_right_half_picks_backup_and_the_left_half_notes() {
        let ctx = egui::Context::default();
        let (clicked, bar) = frame(&ctx, Tab::Notes, vec![]);
        assert_eq!(clicked, None);
        assert!(bar.is_positive());
        let right = pos2(bar.left() + bar.width() * 0.75, bar.center().y);
        let left = pos2(bar.left() + bar.width() * 0.25, bar.center().y);
        assert_eq!(frame(&ctx, Tab::Notes, click(right)).0, Some(Tab::Backup));
        assert_eq!(frame(&ctx, Tab::Backup, click(left)).0, Some(Tab::Notes));
    }

    #[test]
    fn find_moves_to_the_notes_tab_where_the_search_field_is() {
        let find = TabKeys {
            find: true,
            ..TabKeys::default()
        };
        assert_eq!(tab_after_keys(Tab::Backup, find), Tab::Notes);
        assert_eq!(tab_after_keys(Tab::Notes, find), Tab::Notes);
        let backup = TabKeys {
            backup: true,
            ..TabKeys::default()
        };
        assert_eq!(tab_after_keys(Tab::Notes, backup), Tab::Backup);
        let notes = TabKeys {
            notes: true,
            ..TabKeys::default()
        };
        assert_eq!(tab_after_keys(Tab::Backup, notes), Tab::Notes);
        assert_eq!(tab_after_keys(Tab::Backup, TabKeys::default()), Tab::Backup);
        let both = TabKeys {
            find: true,
            backup: true,
            ..TabKeys::default()
        };
        assert_eq!(
            tab_after_keys(Tab::Notes, both),
            Tab::Notes,
            "⌘F needs its field"
        );
    }
}

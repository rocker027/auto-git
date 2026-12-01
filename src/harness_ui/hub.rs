use crate::app_ui::NoteSyncApp;
use crate::config::AppConfig;
use crate::note_owner::{NoteHost, NoteOwner, Ownership, RunningOwner};
use crate::scheduler::Scheduler;
use anyhow::Result;
use eframe::egui;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub(super) enum HubWorkspace {
    Inactive,
    Local(Box<NoteSyncApp>),
    Elsewhere {
        owner: RunningOwner,
        recheck: Instant,
        activation_error: Option<String>,
    },
    Unavailable(String),
}

impl HubWorkspace {
    pub(super) fn connect() -> Self {
        Self::open().unwrap_or_else(|err| Self::Unavailable(format!("{err:#}")))
    }

    fn open() -> Result<Self> {
        Ok(match NoteOwner::acquire(NoteHost::Harness)? {
            Ownership::Acquired(owner) => {
                let config = Arc::new(Mutex::new(AppConfig::load()?));
                let dirty = Arc::new(AtomicBool::new(false));
                let scheduler = Scheduler::start_owned(config.clone(), dirty.clone(), owner);
                Self::Local(Box::new(NoteSyncApp::embedded(config, dirty, scheduler)))
            }
            Ownership::Busy(owner) => Self::Elsewhere {
                owner,
                recheck: Instant::now() + Duration::from_secs(5),
                activation_error: None,
            },
        })
    }

    pub(super) fn poll(&mut self, ctx: &egui::Context) {
        let Self::Elsewhere {
            recheck,
            activation_error,
            ..
        } = self
        else {
            return;
        };
        let remaining = recheck.saturating_duration_since(Instant::now());
        if !remaining.is_zero() {
            ctx.request_repaint_after(remaining);
            return;
        }

        let mut next = Self::connect();
        if let Self::Elsewhere {
            activation_error: error,
            ..
        } = &mut next
        {
            *error = activation_error.take();
        }
        *self = next;
        ctx.request_repaint();
    }

    pub(super) fn notes(&self) -> Option<&NoteSyncApp> {
        match self {
            Self::Local(notes) => Some(notes),
            _ => None,
        }
    }

    pub(super) fn notes_mut(&mut self) -> Option<&mut NoteSyncApp> {
        match self {
            Self::Local(notes) => Some(notes),
            _ => None,
        }
    }

    pub(super) fn show(&mut self, ctx: &egui::Context) {
        if let Self::Local(notes) = self {
            notes.show_embedded(ctx);
            return;
        }
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.heading("SDLC Hub");
            match self {
                Self::Elsewhere {
                    owner,
                    activation_error,
                    ..
                } => {
                    ui.label(format!(
                        "{} 正在管理筆記與 Git 備份。結束該程式後，這個視窗會自動接手。",
                        owner.label()
                    ));
                    if ui.button(format!("顯示 {}", owner.label())).clicked() {
                        *activation_error = owner.activate().err().map(|e| format!("{e:#}"));
                    }
                    if let Some(error) = activation_error {
                        ui.colored_label(ui.visuals().error_fg_color, error.as_str());
                    }
                }
                Self::Unavailable(error) => {
                    ui.colored_label(
                        ui.visuals().error_fg_color,
                        format!("無法開啟筆記工作區：{error}"),
                    );
                }
                _ => (),
            }
            if ui.button("重新連接").clicked() {
                *self = Self::connect();
            }
        });
    }
}

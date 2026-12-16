//! Desktop workspace for inspecting the deployment and editing its source checkout.

mod forms;
mod hub;
#[cfg(test)]
mod hub_flow_test;
mod inspector;
mod storage_view;
mod version_lookup;

use hub::HubWorkspace;
use version_lookup::VersionLookup;
#[cfg(test)]
mod tests;
mod views;

use crate::harness_prefs;
use crate::harness_runtime::{
    next_release_version, Identity, LabelBump, Plan, Publication, RetentionPlan, Runtime, Scope,
    VersionStep,
};
use crate::harness_source::{Document, DocumentKind, SkillRouting, Source};
use crate::storage_watch::{system_notifier, StorageWatch};
use anyhow::{Context, Result};
use eframe::egui;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Page {
    Notes,
    Backup,
    Overview,
    Editor,
    Publish,
    Versions,
}

impl Page {
    fn is_settings(self) -> bool {
        matches!(
            self,
            Self::Overview | Self::Editor | Self::Publish | Self::Versions
        )
    }
}

struct Draft {
    doc: Document,
    skill_routing: Option<SkillRouting>,
    original: String,
    text: String,
}

impl Draft {
    fn dirty(&self) -> bool {
        self.text != self.original
    }
}

struct Workspace {
    source: Source,
    documents: Vec<Document>,
}

impl Workspace {
    fn open(path: &Path) -> Result<Self> {
        let source = Source::open(path)?;
        let documents = source.documents()?;
        Ok(Self { source, documents })
    }
}

struct Notice {
    text: String,
    error: bool,
}

enum Outcome {
    Startup {
        deployment: Result<(Runtime, Identity)>,
        workspace: Option<Result<Workspace>>,
    },
    Deployment(Runtime, Identity),
    Workspace(Workspace),
    Cancelled,
    ReceiptSelected(PathBuf),
    Document(Draft),
    Saved {
        documents: Result<Vec<Document>>,
        notice: Option<String>,
    },
    Preview(Plan),
    Pruned {
        bytes: u64,
        refreshed: Result<RetentionPlan>,
    },
    /// The release label was committed, so the operator must confirm a new preview.
    VersionBumped {
        plan: Result<Plan>,
        note: String,
    },
    Published {
        scope: Scope,
        result: Result<Publication>,
        note: String,
        versions: Result<Identity>,
    },
    RolledBack {
        scope: Scope,
        path: PathBuf,
        result: Result<()>,
        versions: Result<Identity>,
    },
}

struct Job {
    title: &'static str,
    receiver: Receiver<Result<Outcome>>,
}

enum Confirmation {
    Prune,
    Discard,
    Rollback(Scope, PathBuf),
}

/// Harness configuration and the shared SDLC notes workspace in one window.
pub struct HarnessApp {
    page: Page,
    settings_page: Page,
    hub: HubWorkspace,
    runtime: Option<Runtime>,
    identity: Option<Identity>,
    identity_error: Option<String>,
    workspace: Option<Workspace>,
    source_input: String,
    draft: Option<Draft>,
    filter: String,
    raw_editor: bool,
    editor_epoch: u64,
    composing: bool,
    deferred_ime: Vec<egui::Event>,
    save_requested: bool,
    scope: Scope,
    plan: Option<Plan>,
    retention: Option<RetentionPlan>,
    retention_keep: u32,
    lookup: Option<VersionLookup>,
    lookup_notice: Option<Notice>,
    inspector: Option<inspector::Inspector>,
    receipt: String,
    receipt_scope: Scope,
    notice: Option<Notice>,
    job: Option<Job>,
    confirm: Option<Confirmation>,
    storage: Option<StorageWatch>,
}

impl HarnessApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let saved_source = harness_prefs::preferred_source();
        let known_source = saved_source.is_some();
        let candidate = saved_source.or_else(|| {
            directories::BaseDirs::new()
                .map(|dirs| dirs.home_dir().join("Documents/code/ai_coding_labs"))
        });
        let mut app = Self::empty(candidate.as_deref());
        app.hub = HubWorkspace::connect();
        app.storage = Some(start_storage_watch());
        if let Some((scope, path)) = harness_prefs::last_receipt() {
            app.receipt_scope = scope;
            app.receipt = path.display().to_string();
        }
        app.submit(&cc.egui_ctx, "正在讀取本機部署", move || {
            let deployment = discover();
            let workspace = candidate
                .filter(|path| known_source || path.is_dir())
                .map(|path| Workspace::open(&path));
            Ok(Outcome::Startup {
                deployment,
                workspace,
            })
        });
        app
    }

    fn empty(candidate: Option<&Path>) -> Self {
        Self {
            page: Page::Notes,
            settings_page: Page::Overview,
            hub: HubWorkspace::Inactive,
            runtime: None,
            identity: None,
            identity_error: None,
            workspace: None,
            source_input: candidate.map_or_else(String::new, |path| path.display().to_string()),
            draft: None,
            filter: String::new(),
            raw_editor: false,
            editor_epoch: 0,
            composing: false,
            deferred_ime: Vec::new(),
            save_requested: false,
            scope: Scope::Instructions,
            plan: None,
            retention: None,
            retention_keep: 3,
            lookup: None,
            lookup_notice: None,
            inspector: None,
            receipt: String::new(),
            receipt_scope: Scope::Instructions,
            notice: None,
            job: None,
            confirm: None,
            storage: None,
        }
    }

    pub fn busy(&self) -> bool {
        self.job.is_some() || self.lookup.is_some()
    }

    pub fn should_hold_window(&self) -> bool {
        self.busy() || self.dirty()
    }

    pub fn exit_busy(&self) -> bool {
        // A read-only lookup can be stopped on quit. Writes and backups must finish.
        self.job.is_some() || self.hub.notes().is_some_and(|notes| notes.backup_active())
    }

    pub fn should_hold_exit(&self) -> bool {
        self.exit_busy()
            || self.dirty()
            || self
                .hub
                .notes()
                .is_some_and(|notes| notes.has_unsaved_note())
    }

    pub fn save_note_before_leaving(&mut self) -> bool {
        self.hub
            .notes_mut()
            .is_none_or(|notes| notes.leave_embedded())
    }

    pub fn discard_for_exit(&mut self) {
        if let Some(notes) = self.hub.notes_mut() {
            notes.discard_unsaved_note();
        }
        self.discard_draft();
    }

    pub fn finish_notes(&mut self) {
        self.lookup = None;
        self.storage = None;
        if let Some(notes) = self.hub.notes_mut() {
            notes.finish_embedded();
        }
    }

    /// Called after the user explicitly chooses to discard local edits.
    pub fn discard_draft(&mut self) {
        if let Some(draft) = &mut self.draft {
            draft.text.clone_from(&draft.original);
        }
        self.reset_editor_state();
        self.confirm = None;
    }

    // New content gets a fresh undo stack even when the file keeps its path.
    fn reset_editor_state(&mut self) {
        self.editor_epoch = self.editor_epoch.wrapping_add(1);
        self.composing = false;
        self.deferred_ime.clear();
    }

    fn dirty(&self) -> bool {
        self.draft.as_ref().is_some_and(Draft::dirty)
    }

    fn set_notice(&mut self, text: impl Into<String>, error: bool) {
        self.notice = Some(Notice {
            text: text.into(),
            error,
        });
    }

    fn set_scope(&mut self, scope: Scope) {
        if scope != self.scope {
            self.scope = scope;
            self.plan = None;
        }
    }

    fn submit(
        &mut self,
        ctx: &egui::Context,
        title: &'static str,
        work: impl FnOnce() -> Result<Outcome> + Send + 'static,
    ) {
        if self.lookup.is_none() {
            self.start_job(ctx, title, work);
        }
    }

    // Only source reads and dry-run previews may share the runtime with a lookup.
    fn start_job(
        &mut self,
        ctx: &egui::Context,
        title: &'static str,
        work: impl FnOnce() -> Result<Outcome> + Send + 'static,
    ) {
        if self.job.is_some() {
            return;
        }
        let (sender, receiver) = mpsc::channel();
        let ctx = ctx.clone();
        self.job = Some(Job { title, receiver });
        self.notice = None;
        thread::spawn(move || {
            let _ = sender.send(work());
            ctx.request_repaint();
        });
    }

    fn poll(&mut self) {
        self.poll_lookup();
        let Some(job) = &self.job else { return };
        let result = match job.receiver.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {
                Err(anyhow::anyhow!("背景工作已中斷，請重新整理狀態。"))
            }
        };
        let title = job.title;
        self.job = None;
        match result {
            Ok(outcome) => self.finish(outcome),
            Err(error) => self.set_notice(format!("{title}時發生錯誤。\n{error:#}"), true),
        }
    }

    fn finish(&mut self, outcome: Outcome) {
        match outcome {
            Outcome::Startup {
                deployment,
                workspace,
            } => {
                match deployment {
                    Ok((runtime, identity)) => self.set_deployment(runtime, identity),
                    Err(err) => self.identity_error = Some(format!("{err:#}")),
                }
                match workspace {
                    Some(Ok(workspace)) => self.use_workspace(workspace),
                    Some(Err(err)) => self.set_notice(format!("無法讀取預設來源。\n{err:#}"), true),
                    None => (),
                }
            }
            Outcome::Deployment(runtime, identity) => self.set_deployment(runtime, identity),
            Outcome::Workspace(workspace) => {
                let saved = harness_prefs::remember_source(workspace.source.root());
                self.use_workspace(workspace);
                if let Err(err) = saved {
                    self.set_notice(
                        format!("已開啟來源。無法記住目錄，下次需重新選取。\n{err:#}"),
                        true,
                    );
                }
            }
            Outcome::ReceiptSelected(path) => self.receipt = path.display().to_string(),
            Outcome::Cancelled => (),
            Outcome::Document(draft) => {
                self.set_scope(scope_for(draft.doc.kind));
                self.raw_editor = false;
                self.reset_editor_state();
                self.draft = Some(draft);
            }
            Outcome::Saved { documents, notice } => self.saved(documents, notice),
            Outcome::Pruned { bytes, refreshed } => {
                let message = format!("已清理 {:.1} MB 的舊版本。", bytes as f64 / 1e6);
                match refreshed {
                    Ok(plan) => {
                        self.retention = Some(plan);
                        self.set_notice(message, false);
                    }
                    Err(err) => {
                        self.retention = None;
                        self.set_notice(
                            format!("{message} 無法更新清單，請重新查詢。\n{err:#}"),
                            true,
                        );
                    }
                }
            }
            Outcome::Preview(plan) => self.plan = Some(plan),
            Outcome::VersionBumped { plan, note } => self.version_bumped(plan, note),
            Outcome::Published {
                scope,
                result,
                note,
                versions,
            } => {
                self.refresh_versions(versions);
                match result {
                    Ok(publication) => self.published(scope, publication, &note),
                    Err(err) => self.set_notice(format!("發布未完成，請重新預覽。\n{err:#}"), true),
                }
            }
            Outcome::RolledBack {
                scope,
                path,
                result,
                versions,
            } => {
                self.refresh_versions(versions);
                match result {
                    Ok(()) => {
                        self.receipt.clear();
                        match harness_prefs::forget_receipt_if(scope, &path) {
                            Ok(()) => self.set_notice("已依收據回退本機部署。", false),
                            Err(err) => self.set_notice(
                                format!("已回退部署，無法更新已記住的收據。\n{err:#}"),
                                true,
                            ),
                        }
                    }
                    Err(err) => self.set_notice(format!("回退未完成。\n{err:#}"), true),
                }
            }
        }
    }

    fn version_bumped(&mut self, plan: Result<Plan>, note: String) {
        match plan {
            Ok(plan) => {
                self.plan = Some(plan);
                self.set_notice(
                    format!("{note}\n版號變更後預覽已更新，請確認內容後再按一次發布。"),
                    false,
                );
            }
            Err(err) => self.set_notice(
                format!("{note}\n重新預覽失敗，請手動重新預覽。\n{err:#}"),
                true,
            ),
        }
    }

    fn published(&mut self, scope: Scope, publication: Publication, note: &str) {
        let mut message = publication.verification;
        if !note.is_empty() {
            message.push_str(&format!("\n{note}"));
        }
        let mut warning = !publication.verified;
        if let Some(path) = publication.receipt {
            self.receipt = path.display().to_string();
            self.receipt_scope = scope;
            message.push_str(&format!("\n交易收據　{}", self.receipt));
            if let Err(err) = harness_prefs::remember_receipt(scope, &path) {
                message.push_str(&format!("\n無法記住這筆收據，請保留路徑。{err:#}"));
                warning = true;
            }
        }
        self.set_notice(message, warning);
    }

    fn set_deployment(&mut self, runtime: Runtime, identity: Identity) {
        self.lookup = None;
        self.lookup_notice = None;
        self.retention = None;
        self.runtime = Some(runtime);
        self.refresh_versions(Ok(identity));
        self.plan = None;
    }

    fn refresh_versions(&mut self, versions: Result<Identity>) {
        match versions {
            Ok(identity) => {
                self.identity = Some(identity);
                self.identity_error = None;
            }
            Err(err) => {
                self.identity = None;
                self.identity_error = Some(format!("{err:#}"));
            }
        }
    }

    fn use_workspace(&mut self, workspace: Workspace) {
        self.source_input = workspace.source.root().display().to_string();
        self.workspace = Some(workspace);
        self.draft = None;
        self.plan = None;
        self.filter.clear();
        self.scope = Scope::Instructions;
    }

    fn source_selected(&self) -> bool {
        self.workspace
            .as_ref()
            .is_some_and(|ws| ws.source.root() == Path::new(&self.source_input))
    }

    fn deployment_ready(&self) -> bool {
        self.can_preview() && self.lookup.is_none()
    }

    fn can_read_source(&self) -> bool {
        self.job.is_none() && self.source_selected() && !self.dirty() && !self.composing
    }

    fn can_preview(&self) -> bool {
        self.runtime.is_some() && self.can_read_source()
    }

    fn open_workspace(&mut self, ctx: &egui::Context, picker: bool) {
        if self.should_hold_window() {
            return;
        }
        self.plan = None;
        let input = self.source_input.clone();
        self.submit(ctx, "正在開啟來源目錄", move || {
            let path = if picker {
                let Some(path) =
                    crate::platform::choose_harness_folder().map_err(anyhow::Error::msg)?
                else {
                    return Ok(Outcome::Cancelled);
                };
                path
            } else {
                PathBuf::from(input)
            };
            Ok(Outcome::Workspace(Workspace::open(&path)?))
        });
    }

    fn read_doc(&mut self, ctx: &egui::Context, doc: Document) {
        if !self.can_read_source() {
            return;
        }
        let Some(source) = self.workspace.as_ref().map(|w| w.source.clone()) else {
            return;
        };
        self.start_job(ctx, "正在讀取設定檔", move || {
            let text = source.read(&doc)?;
            let skill_routing = (doc.kind == DocumentKind::Skill)
                .then(|| source.skill_routing())
                .transpose()?;
            Ok(Outcome::Document(Draft {
                doc,
                skill_routing,
                original: text.clone(),
                text,
            }))
        });
    }

    fn save(&mut self, ctx: &egui::Context) {
        if self.busy() || self.composing || !self.dirty() || !self.source_selected() {
            return;
        }
        let (Some(draft), Some(workspace)) = (&self.draft, &self.workspace) else {
            return;
        };
        let (source, doc) = (workspace.source.clone(), draft.doc.clone());
        let skill_routing = draft.skill_routing;
        let (original, text) = (draft.original.clone(), draft.text.clone());
        self.plan = None;
        self.submit(ctx, "正在儲存設定", move || {
            if let Some(routing) = skill_routing {
                anyhow::ensure!(
                    source.skill_routing()? == routing,
                    "來源的技能路由設定已變更。請先複製草稿，再重新讀取檔案。"
                );
            }
            let notice = source.save_with_notice(&doc, &original, &text)?;
            Ok(Outcome::Saved {
                documents: source.documents(),
                notice,
            })
        });
    }

    fn saved(&mut self, documents: Result<Vec<Document>>, notice: Option<String>) {
        if let Some(draft) = &mut self.draft {
            draft.original.clone_from(&draft.text);
            self.scope = scope_for(draft.doc.kind);
        }
        self.plan = None;
        let mut message = String::from("已儲存設定檔，尚未套用到這台電腦。");
        if let Some(notice) = notice.as_deref() {
            message.push('\n');
            message.push_str(notice);
        }
        let warning = notice.is_some() || documents.is_err();
        match documents {
            Ok(list) => {
                if let Some(ws) = &mut self.workspace {
                    ws.documents = list;
                }
            }
            Err(err) => message.push_str(&format!("\n請檢查設定後重新載入清單。\n{err:#}")),
        }
        self.set_notice(message, warning);
    }

    fn preview(&mut self, ctx: &egui::Context) {
        if !self.can_preview() {
            return;
        }
        let (Some(runtime), Some(ws)) = (self.runtime.clone(), &self.workspace) else {
            return;
        };
        let source = ws.source.clone();
        let scope = self.scope;
        self.plan = None;
        self.start_job(ctx, "正在預覽變更", move || {
            let plan = checked_preview(&source, |root| runtime.plan(root, scope))?;
            Ok(Outcome::Preview(plan))
        });
    }

    fn publish(&mut self, ctx: &egui::Context) {
        if !self.deployment_ready() || !self.plan.as_ref().is_some_and(|p| p.can_apply) {
            return;
        }
        self.retention = None;
        let (Some(runtime), Some(ws), Some(plan)) =
            (self.runtime.clone(), &self.workspace, self.plan.take())
        else {
            return;
        };
        let scope = self.scope;
        let source = ws.source.clone();
        self.submit(ctx, "正在發布並驗證", move || {
            let step = source
                .ensure_current()
                .context("請重新開啟來源目錄，再預覽發布")
                .and_then(|()| next_release_version(&runtime, &source));
            let (result, note) = match step {
                Ok(VersionStep::Bump(bump)) => {
                    match commit_label(&runtime, &source, &plan, &bump) {
                        Ok(note) => {
                            let plan = checked_preview(&source, |root| runtime.plan(root, scope));
                            return Ok(Outcome::VersionBumped { plan, note });
                        }
                        Err(err) => (Err(err), String::new()),
                    }
                }
                Ok(VersionStep::Unchanged(note)) => (runtime.publish(&plan), note),
                Err(err) => (Err(err), String::new()),
            };
            Ok(Outcome::Published {
                scope,
                result,
                note,
                versions: runtime.identity(),
            })
        });
    }

    fn rollback(&mut self, ctx: &egui::Context, scope: Scope, path: PathBuf) {
        if self.should_hold_window() || scope == Scope::Configuration || !path.is_absolute() {
            return;
        }
        self.retention = None;
        let Some(runtime) = self.runtime.clone() else {
            return;
        };
        self.plan = None;
        self.submit(ctx, "正在回退部署", move || {
            let result = runtime.rollback(scope, &path);
            Ok(Outcome::RolledBack {
                scope,
                path,
                result,
                versions: runtime.identity(),
            })
        });
    }

    fn reload_deployment(&mut self, ctx: &egui::Context) {
        if self.busy() {
            return;
        }
        self.retention = None;
        self.lookup_notice = None;
        self.runtime = None;
        self.identity = None;
        self.identity_error = None;
        self.plan = None;
        self.submit(ctx, "正在讀取部署狀態", || {
            let (runtime, identity) = discover()?;
            Ok(Outcome::Deployment(runtime, identity))
        });
    }
}

// The manager addresses the checkout by path. Only offer its result if that
// path still points to the directory the operator actually opened.
fn checked_preview<T>(source: &Source, build: impl FnOnce(&Path) -> Result<T>) -> Result<T> {
    source
        .ensure_current()
        .context("請重新開啟來源目錄再預覽")?;
    let plan = build(source.root())?;
    source
        .ensure_current()
        .context("預覽時來源目錄已變更，請重新開啟來源")?;
    Ok(plan)
}

/// A new label changes the release hash, so only a fresh preview may be applied
/// afterwards. Commit it only while the previewed plan is still current.
fn commit_label(
    runtime: &Runtime,
    source: &Source,
    plan: &Plan,
    bump: &LabelBump,
) -> Result<String> {
    let fresh = checked_preview(source, |root| runtime.plan(root, plan.scope))?;
    anyhow::ensure!(
        fresh.hash == plan.hash,
        "預覽已過期，未更新版號，請重新預覽。"
    );
    bump.commit(source)
}

fn start_storage_watch() -> StorageWatch {
    StorageWatch::start(
        harness_prefs::storage_watch_file().ok(),
        Box::new(|cancel| Runtime::discover()?.storage_overview(cancel)),
        system_notifier(),
    )
}

fn discover() -> Result<(Runtime, Identity)> {
    let runtime = Runtime::discover()?;
    let identity = runtime.identity()?;
    Ok((runtime, identity))
}

fn scope_for(kind: DocumentKind) -> Scope {
    match kind {
        DocumentKind::Skill => Scope::Skills,
        DocumentKind::Instruction | DocumentKind::Profile => Scope::Instructions,
    }
}

impl eframe::App for HarnessApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll();
        self.show(ctx);
    }
}

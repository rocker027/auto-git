use super::*;
use crate::git_ops::{run_git, CommitOutcome};
use crate::scheduler::FolderBackup;
use std::fs;
use std::thread;

fn git(repo: &Path, args: &[&str]) -> String {
    let output = run_git(Path::new("git"), repo, args).unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

fn init_repo(repo: &Path) {
    git(repo, &["init", "-q"]);
    for (setting, value) in [
        ("user.name", "Hub Test"),
        ("user.email", "hub@example.invalid"),
        ("commit.gpgsign", "false"),
        ("core.hooksPath", ".git/disabled-test-hooks"),
    ] {
        git(repo, &["config", "--local", setting, value]);
    }
}

pub(super) fn frame(
    app: &mut NoteSyncApp,
    ctx: &egui::Context,
    events: Vec<egui::Event>,
) -> egui::FullOutput {
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(740.0, 500.0),
        )),
        events,
        ..Default::default()
    };
    ctx.run(input, |ctx| app.show_embedded(ctx))
}

pub(super) fn text_position(frame: &egui::FullOutput, label: &str) -> Option<egui::Pos2> {
    frame.shapes.iter().find_map(|shape| match &shape.shape {
        egui::Shape::Text(text) if text.galley.job.text == label => {
            let pos = text.visual_bounding_rect().center();
            shape.clip_rect.contains(pos).then_some(pos)
        }
        _ => None,
    })
}

pub(super) fn click(
    app: &mut NoteSyncApp,
    ctx: &egui::Context,
    position: egui::Pos2,
) -> egui::FullOutput {
    let button = |pressed| egui::Event::PointerButton {
        pos: position,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame(
        app,
        ctx,
        vec![
            egui::Event::PointerMoved(position),
            button(true),
            button(false),
        ],
    )
}

fn wait_for<T>(description: &str, mut condition: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(value) = condition() {
            return value;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {description}"
        );
        thread::sleep(Duration::from_millis(20));
    }
}

fn workbench_app(root: &Path) -> NoteSyncApp {
    let config = Arc::new(Mutex::new(AppConfig {
        folders: vec![root.to_owned()],
        ..Default::default()
    }));
    let dirty = Arc::new(AtomicBool::new(false));
    let scheduler = Scheduler::start(config.clone(), dirty.clone());
    scheduler.set_paused(true);
    NoteSyncApp::embedded(config, dirty, scheduler)
}

fn shortcut(key: egui::Key, modifiers: egui::Modifiers) -> egui::Event {
    egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    }
}

#[test]
fn workbench_palette_finds_an_indexed_task_and_weekly_report_respects_dates() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let today = chrono::Local::now().date_naive().to_string();
    for (key, date) in [("today", today.as_str()), ("old", "2000-01-01")] {
        let folder = root
            .join("example/initiatives")
            .join(format!("AISDLC-{key}"));
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("plan.md"),format!("---\nschema_version: 3\nkind: \"plan\"\nproject_id: \"example\"\nartifact_id: \"AISDLC-{key}\"\nstatus: \"in-progress\"\nowner: \"Codex\"\nwork_date: \"{date}\"\n---\n# Plan — 跨專案工作 {key}")).unwrap();
    }
    let mut app = workbench_app(&root);
    let ctx = egui::Context::default();
    wait_for("task scan", || {
        app.poll_library();
        (app.task_index.len() == 2).then_some(())
    });
    app.open_tasks();
    frame(&mut app, &ctx, vec![]);
    let panel = frame(&mut app, &ctx, vec![]);
    let pos = text_position(&panel, "複製週報素材").expect("weekly report control");
    let output = click(&mut app, &ctx, pos);
    let copied = output
        .platform_output
        .commands
        .iter()
        .find_map(|cmd| match cmd {
            egui::OutputCommand::CopyText(text) => Some(text),
            _ => None,
        })
        .expect("report was copied");
    assert!(copied.contains("AISDLC-today") && !copied.contains("AISDLC-old"));
    frame(
        &mut app,
        &ctx,
        vec![shortcut(egui::Key::Escape, egui::Modifiers::NONE)],
    );
    frame(
        &mut app,
        &ctx,
        vec![shortcut(egui::Key::K, egui::Modifiers::COMMAND)],
    );
    frame(
        &mut app,
        &ctx,
        vec![egui::Event::Text("AISDLC-today".into())],
    );
    frame(
        &mut app,
        &ctx,
        vec![shortcut(egui::Key::Enter, egui::Modifiers::NONE)],
    );
    let path = root.join("example/initiatives/AISDLC-today/plan.md");
    assert_eq!(app.editor.as_ref().map(|e| &e.path), Some(&path));
    app.finish_embedded();
}

#[test]
fn workbench_scoped_enable_requires_review_and_rechecks_folder_list() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    init_repo(&root);
    let mut app = workbench_app(&root);
    app.config.lock().unwrap().notes_only.push(root.clone());
    app.set_auto_push(true);
    assert!(app.push_enable.is_some());
    assert!(!app.config.lock().unwrap().auto_push);
    let ctx = egui::Context::default();
    let button = wait_for("scope review", || {
        text_position(&frame(&mut app, &ctx, vec![]), "開啟自動推送")
    });
    wait_for("local upstream check", || {
        text_position(&frame(&mut app, &ctx, vec![]), "尚未設定上游，僅備份到本機")
    });
    app.config.lock().unwrap().notes_only.clear();
    let output = frame(&mut app, &ctx, vec![]);
    let button = text_position(&output, "開啟自動推送").unwrap_or(button);
    click(&mut app, &ctx, button);
    assert!(app.push_enable.is_none());
    assert!(!app.config.lock().unwrap().auto_push);
    assert!(app.folder_error.contains("已變更"));
    app.set_auto_push(true);
    assert!(app.push_enable.is_none());
    assert!(app.config.lock().unwrap().auto_push);
    app.finish_embedded();
}

#[test]
fn workbench_quick_capture_is_explicit_and_preserves_a_draft() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let mut app = workbench_app(&root);
    let ctx = egui::Context::default();
    let quick = || {
        shortcut(
            egui::Key::N,
            egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
        )
    };
    frame(&mut app, &ctx, vec![quick()]);
    frame(&mut app, &ctx, vec![egui::Event::Text("明天看報告".into())]);
    frame(
        &mut app,
        &ctx,
        vec![shortcut(egui::Key::Escape, egui::Modifiers::NONE)],
    );
    assert!(!app.document.modal_open());
    assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
    assert_eq!(app.commands.quick_text, "明天看報告");
    frame(&mut app, &ctx, vec![quick()]);
    frame(
        &mut app,
        &ctx,
        vec![shortcut(egui::Key::Enter, egui::Modifiers::COMMAND)],
    );
    assert!(!app.document.modal_open());
    let editor = app.editor.as_ref().unwrap();
    assert!(editor.path.starts_with(&root));
    assert_eq!(fs::read_to_string(&editor.path).unwrap(), "明天看報告");
    assert!(app.commands.quick_text.is_empty());
    app.finish_embedded();
}

#[test]
fn workbench_travel_saves_or_stays_and_heading_uses_character_offsets() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let a = root.join("甲.md");
    let b = root.join("乙.md");
    fs::write(&a, "## 標題\n筆記\n# 次標題").unwrap();
    fs::write(&b, "B").unwrap();
    let ctx = egui::Context::default();
    let mut app = workbench_app(&root);
    app.request_open_in_mode(a.clone(), ViewMode::Edit);
    let id = Id::new(("note-editor", &a));
    crate::editor_view::jump_to(&ctx, id, 9);
    frame(&mut app, &ctx, vec![]);
    let state = egui::text_edit::TextEditState::load(&ctx, id).unwrap();
    assert_eq!(state.cursor.char_range().unwrap().primary.index, 9);
    app.request_open(b.clone());
    let editor = app.editor.as_mut().unwrap();
    editor.text.push('2');
    editor.mark_edited(Instant::now());
    app.travel(-1);
    assert_eq!(app.editor.as_ref().unwrap().path, a);
    assert_eq!(app.mode, ViewMode::Edit);
    assert_eq!(fs::read_to_string(&b).unwrap(), "B2");
    let editor = app.editor.as_mut().unwrap();
    editor.text.push('!');
    editor.mark_edited(Instant::now());
    fs::write(&a, "外部改寫").unwrap();
    app.travel(1);
    assert!(app.pending.is_some());
    app.resolve_pending(Choice::Cancel, &ctx);
    assert_eq!(app.editor.as_ref().unwrap().path, a);
    assert_eq!(fs::read_to_string(&a).unwrap(), "外部改寫");
    app.travel(1);
    app.resolve_pending(Choice::Discard, &ctx);
    assert_eq!(app.editor.as_ref().unwrap().path, b);
    frame(
        &mut app,
        &ctx,
        vec![shortcut(egui::Key::K, egui::Modifiers::COMMAND)],
    );
    assert!(text_position(&frame(&mut app, &ctx, vec![]), "快速指令").is_some());
    app.finish_embedded();
}

#[test]
fn new_note_return_protects_duplicates_and_waits_for_ime_confirmation() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let original = root.join("讀書計畫.md");
    fs::write(&original, "original").unwrap();
    let config = Arc::new(Mutex::new(AppConfig {
        folders: vec![root.clone()],
        ..Default::default()
    }));
    let dirty = Arc::new(AtomicBool::new(false));
    let scheduler = Scheduler::start(config.clone(), dirty.clone());
    scheduler.set_paused(true);
    let mut app = NoteSyncApp::embedded(config, dirty, scheduler);
    let ctx = egui::Context::default();
    let enter = || egui::Event::Key {
        key: egui::Key::Enter,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    app.begin_new_note();
    frame(&mut app, &ctx, vec![]);
    frame(&mut app, &ctx, vec![egui::Event::Text("讀書計畫".into())]);
    frame(&mut app, &ctx, vec![enter()]);
    let warning = "已有同名檔案，請換個名稱。";
    assert!(text_position(&frame(&mut app, &ctx, vec![]), warning).is_some());
    let edited = frame(&mut app, &ctx, vec![egui::Event::Text("新".into())]);
    assert!(text_position(&edited, warning).is_none());
    frame(
        &mut app,
        &ctx,
        vec![
            egui::Event::Ime(egui::ImeEvent::Enabled),
            egui::Event::Ime(egui::ImeEvent::Preedit("ㄅ".into())),
        ],
    );
    frame(
        &mut app,
        &ctx,
        vec![
            egui::Event::Ime(egui::ImeEvent::Commit("版".into())),
            enter(),
        ],
    );
    assert!(app.document.modal_open());
    assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
    frame(
        &mut app,
        &ctx,
        vec![egui::Event::Ime(egui::ImeEvent::Disabled)],
    );
    frame(&mut app, &ctx, vec![enter()]);
    assert!(!app.document.modal_open());
    assert_eq!(
        app.editor.as_ref().unwrap().path,
        root.join("讀書計畫新版.md")
    );
    assert!(root.join("讀書計畫新版.md").is_file());
    assert_eq!(fs::read_to_string(original).unwrap(), "original");
    app.finish_embedded();
}

#[test]
fn new_note_shortcut_split_view_conflict_copy_and_restore() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let config = Arc::new(Mutex::new(AppConfig {
        folders: vec![root.clone()],
        ..Default::default()
    }));
    let dirty = Arc::new(AtomicBool::new(false));
    let scheduler = Scheduler::start(config.clone(), dirty.clone());
    scheduler.set_paused(true);
    let mut app = NoteSyncApp::embedded(config, dirty, scheduler);
    let ctx = egui::Context::default();
    let press = |app: &mut NoteSyncApp, label: &str| {
        // The previous frame can have a different viewport or just have opened a modal.
        frame(app, &ctx, vec![]);
        let pos = wait_for(label, || text_position(&frame(app, &ctx, vec![]), label));
        click(app, &ctx, pos);
    };
    frame(
        &mut app,
        &ctx,
        vec![egui::Event::Key {
            key: egui::Key::N,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::COMMAND,
        }],
    );
    frame(&mut app, &ctx, vec![]);
    frame(&mut app, &ctx, vec![egui::Event::Text("新筆記".into())]);
    press(&mut app, "建立筆記");
    let path = root.join("新筆記.md");
    assert!(path.is_file());
    frame(&mut app, &ctx, vec![]);
    frame(&mut app, &ctx, vec![egui::Event::Text("# Draft".into())]);
    assert_eq!(app.editor.as_ref().unwrap().text, "# Draft");
    press(&mut app, "並排");
    let wide = ctx.run(
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1240.0, 750.0),
            )),
            ..Default::default()
        },
        |ctx| app.show_embedded(ctx),
    );
    assert!(text_position(&wide, "Draft").is_some());
    assert!(text_position(&wide, "# Draft").is_some());
    assert!(!app.editor.as_ref().unwrap().is_composing);
    fs::write(&path, "External").unwrap();
    assert!(!app.save_before_leaving());
    press(&mut app, "保留我的副本");
    let copy = app.editor.as_ref().unwrap().path.clone();
    assert_ne!(copy, path, "{}", app.open_error);
    assert_eq!(fs::read_to_string(&copy).unwrap(), "# Draft");
    assert_eq!(fs::read_to_string(&path).unwrap(), "External");
    fs::remove_file(&copy).unwrap();
    app.editor.as_mut().unwrap().text.push('!');
    assert!(!app.save());
    press(&mut app, "重新建立原檔…");
    assert!(!copy.exists());
    press(&mut app, "重新建立");
    assert_eq!(fs::read_to_string(&copy).unwrap(), "# Draft!");
    app.scheduler.stop();
}

#[test]
fn embedded_markdown_review_shows_git_history_and_backs_up_while_away() {
    const OLD: &str = "# Original decision";
    const CURRENT: &str = "# Reviewed decision\n\n**Approved**";
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().canonicalize().unwrap();
    init_repo(&repo);
    let file = repo.join("review.md");
    fs::write(&file, OLD).unwrap();
    git(&repo, &["add", "--", "review.md"]);
    git(&repo, &["commit", "-qm", "Initial decision"]);
    fs::write(&file, CURRENT).unwrap();

    let config = Arc::new(Mutex::new(AppConfig {
        folders: vec![repo.clone()],
        ..AppConfig::default()
    }));
    let dirty = Arc::new(AtomicBool::new(true));
    let scheduler = Scheduler::start(config.clone(), dirty.clone());
    // Hold the first timer tick until after the user has left the workspace.
    scheduler.set_paused(true);
    dirty.store(false, Ordering::Relaxed);
    let mut app = NoteSyncApp::embedded(config, dirty, scheduler);
    app.hub_folder = Some(repo.clone());
    let ctx = egui::Context::default();
    let note = wait_for("review.md in the recent notes list", || {
        text_position(&frame(&mut app, &ctx, vec![]), "review")
    });
    click(&mut app, &ctx, note);
    let preview = frame(&mut app, &ctx, vec![]);
    assert_eq!(app.mode, ViewMode::Preview);
    assert!(text_position(&preview, "Reviewed decision").is_some());
    assert!(text_position(&preview, "Approved").is_some());

    click(&mut app, &ctx, text_position(&preview, "歷史").unwrap());
    let history = wait_for("background history contents", || {
        let history = frame(&mut app, &ctx, vec![]);
        text_position(&history, OLD).map(|_| history)
    });
    assert_eq!(app.mode, ViewMode::History);
    click(&mut app, &ctx, text_position(&history, OLD).unwrap());
    let after_typing = frame(&mut app, &ctx, vec![egui::Event::Text("X".into())]);
    assert!(text_position(&after_typing, OLD).is_some());
    assert!(!app.has_unsaved_note());
    assert_eq!(fs::read_to_string(&file).unwrap(), CURRENT);

    assert!(app.leave_embedded());
    app.scheduler.set_paused(false);
    // No UI frame or manual backup request drives the scheduler from here.
    let report = wait_for("scheduled Git backup", || app.last_backup_report());
    assert!(
        matches!(
            report.folders.as_slice(),
            [(path, FolderBackup::Done(CommitOutcome::Committed { files: 1, .. }))] if path == &repo
        ),
        "{report:?}"
    );
    assert!(report.pushes.is_empty());
    assert_eq!(git(&repo, &["show", "HEAD:review.md"]), CURRENT);
    assert_eq!(git(&repo, &["show", "HEAD^:review.md"]), OLD);
    assert!(git(&repo, &["status", "--porcelain"]).is_empty());
    let reopened = wait_for("refreshed version on return", || {
        let view = frame(&mut app, &ctx, vec![]);
        text_position(&view, CURRENT).map(|_| view)
    });
    assert!(
        text_position(&reopened, CURRENT).is_some(),
        "returning to History should display the newly committed version"
    );
    app.scheduler.stop();
}

#[test]
fn read_a_named_folder_and_manually_commit_at_the_minimum_window_size() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().canonicalize().unwrap();
    init_repo(&repo);
    for (project, document) in [("alpha", "# First decision"), ("beta", "# Second decision")] {
        let folder = repo.join(project).join("reviews");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("plan.md"), document).unwrap();
    }
    let config = Arc::new(Mutex::new(AppConfig {
        folders: vec![repo.clone()],
        ..AppConfig::default()
    }));
    let dirty = Arc::new(AtomicBool::new(false));
    let scheduler = Scheduler::start(config.clone(), dirty.clone());
    scheduler.set_paused(true);
    let mut app = NoteSyncApp::from_parts(config.clone(), dirty, scheduler, None);
    let ctx = egui::Context::default();
    theme::apply_style(&ctx);

    let (first, second) = wait_for("distinct project names for recent plan.md notes", || {
        let notes = frame(&mut app, &ctx, vec![]);
        let folder_position = |prefix: &str| {
            notes.shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.job.text.starts_with(prefix) => {
                    let pos = text.visual_bounding_rect().center();
                    shape.clip_rect.contains(pos).then_some(pos)
                }
                _ => None,
            })
        };
        Some((
            folder_position("alpha/reviews")?,
            folder_position("beta/reviews")?,
        ))
    });
    assert_ne!(first, second);
    click(&mut app, &ctx, second);
    let note = frame(&mut app, &ctx, vec![]);
    assert!(text_position(&note, "Second decision").is_some());
    assert_eq!(
        app.editor.as_ref().unwrap().path,
        repo.join("beta/reviews/plan.md")
    );

    click(&mut app, &ctx, text_position(&note, "備份").unwrap());
    let settings = frame(&mut app, &ctx, vec![]);
    assert!(text_position(&settings, "自動備份").is_some());
    assert!(text_position(&settings, "自動推送").is_some());
    click(
        &mut app,
        &ctx,
        text_position(&settings, "立即備份").unwrap(),
    );
    let report = wait_for("requested local commit", || app.last_backup_report());
    assert!(matches!(
        report.folders[0].1,
        FolderBackup::Done(CommitOutcome::Committed { files: 2, .. })
    ));
    assert!(report.pushes.is_empty());
    assert!(app.scheduler.is_paused());
    assert!(!config.lock().unwrap().auto_push);
    assert_eq!(
        git(&repo, &["show", "HEAD:beta/reviews/plan.md"]),
        "# Second decision"
    );
    app.scheduler.stop();
}

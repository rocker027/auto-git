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

pub(super) fn frame(
    app: &mut NoteSyncApp,
    ctx: &egui::Context,
    events: Vec<egui::Event>,
) -> egui::FullOutput {
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1120.0, 760.0),
        )),
        events,
        ..Default::default()
    };
    ctx.run(input, |ctx| app.show_embedded(ctx))
}

pub(super) fn text_position(frame: &egui::FullOutput, label: &str) -> Option<egui::Pos2> {
    frame.shapes.iter().find_map(|shape| match &shape.shape {
        egui::Shape::Text(text) if text.galley.job.text == label => {
            Some(text.visual_bounding_rect().center())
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

#[test]
fn embedded_markdown_review_shows_git_history_and_backs_up_while_away() {
    const OLD: &str = "# Original decision";
    const CURRENT: &str = "# Reviewed decision\n\n**Approved**";
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().canonicalize().unwrap();
    git(&repo, &["init", "-q"]);
    for (setting, value) in [
        ("user.name", "Hub Test"),
        ("user.email", "hub@example.invalid"),
        ("commit.gpgsign", "false"),
        ("core.hooksPath", ".git/disabled-test-hooks"),
    ] {
        git(&repo, &["config", "--local", setting, value]);
    }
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
    let history = frame(&mut app, &ctx, vec![]);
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
    let reopened = frame(&mut app, &ctx, vec![]);
    assert!(
        text_position(&reopened, CURRENT).is_some(),
        "returning to History should display the newly committed version"
    );
    app.scheduler.stop();
}

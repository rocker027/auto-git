use super::*;
use crate::app_ui::NoteSyncApp;
use crate::config::AppConfig;
use crate::scheduler::Scheduler;
use std::collections::HashMap;
use std::fs;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn render(
    app: &mut HarnessApp,
    ctx: &egui::Context,
    events: Vec<egui::Event>,
) -> HashMap<String, egui::Pos2> {
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1120.0, 760.0),
        )),
        events,
        ..Default::default()
    };
    ctx.run(input, |ctx| app.show(ctx))
        .shapes
        .into_iter()
        .filter_map(|shape| {
            if let egui::Shape::Text(text) = shape.shape {
                Some((
                    text.galley.job.text.clone(),
                    text.visual_bounding_rect().center(),
                ))
            } else {
                None
            }
        })
        .collect()
}

fn click(app: &mut HarnessApp, ctx: &egui::Context, label: &str) {
    let deadline = Instant::now() + Duration::from_secs(5);
    let pos = loop {
        let labels = render(app, ctx, vec![]);
        if let Some(pos) = labels.get(label) {
            break *pos;
        }
        assert!(
            Instant::now() < deadline,
            "missing {label}: {:?}",
            labels.keys()
        );
        thread::sleep(Duration::from_millis(20));
    };
    let button = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    render(
        app,
        ctx,
        vec![egui::Event::PointerMoved(pos), button(true), button(false)],
    );
}

#[test]
fn hub_navigation_preserves_the_note_and_external_edits_on_a_conflict() {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("team-review.md");
    fs::write(&file, "Original").unwrap();
    let config = Arc::new(Mutex::new(AppConfig {
        folders: vec![temp.path().to_path_buf()],
        ..AppConfig::default()
    }));
    let dirty = Arc::new(AtomicBool::new(false));
    let scheduler = Scheduler::start(config.clone(), dirty.clone());
    scheduler.set_paused(true);
    let mut app = HarnessApp::empty(None);
    app.hub = HubWorkspace::Local(Box::new(NoteSyncApp::embedded(config, dirty, scheduler)));
    let ctx = egui::Context::default();

    assert!(render(&mut app, &ctx, vec![]).contains_key("本機部署版本"));
    click(&mut app, &ctx, "SDLC Hub");
    click(&mut app, &ctx, "備份");
    let backup = render(&mut app, &ctx, vec![]);
    assert!(backup.contains_key("自動備份") && backup.contains_key("立即備份"));
    click(&mut app, &ctx, "筆記");
    click(&mut app, &ctx, "team-review");
    click(&mut app, &ctx, "編輯");
    render(
        &mut app,
        &ctx,
        vec![egui::Event::Text("LOCAL DRAFT".into())],
    );
    assert!(app.should_hold_exit());

    fs::write(&file, "External revision").unwrap();
    click(&mut app, &ctx, "部署總覽");
    assert!(matches!(app.page, Page::Hub));
    let conflict = render(&mut app, &ctx, vec![]);
    assert!(conflict.contains_key("改用最新版本"));
    assert!(conflict.keys().any(|text| text.contains("LOCAL DRAFT")));
    assert_eq!(fs::read_to_string(&file).unwrap(), "External revision");

    click(&mut app, &ctx, "改用最新版本");
    assert!(!app.should_hold_exit());
    click(&mut app, &ctx, "部署總覽");
    assert!(matches!(app.page, Page::Overview));
    assert!(render(&mut app, &ctx, vec![]).contains_key("本機部署版本"));
}

use super::*;
use crate::app_ui::NoteSyncApp;
use crate::config::AppConfig;
use crate::scheduler::Scheduler;
use std::collections::HashMap;
use std::fs;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[cfg(unix)]
#[test]
fn slow_version_lookup_keeps_source_and_preview_readable_and_can_be_cancelled() {
    let (tmp, mut app) = super::tests::fixture();
    let manager = tempfile::tempdir().unwrap();
    app.runtime = Some(Runtime::test_manager(
        manager.path(),
        r#"
        case "$*" in
            *"retention plan --keep 3") echo $$ > lookup.pid; sleep 6; exit 9 ;;
            *"instructions plan") cat preview.json ;;
            *) touch unexpected-write; exit 7 ;;
        esac
    "#,
    ));
    fs::write(manager.path().join("preview.json"), serde_json::json!({
        "clis":["codex"],"plan_hash":"a".repeat(64),"release_hash":"b".repeat(64),
        "changes":[{"path":"core.md","changed":true,"before":{"kind":"absent"},"after":{"kind":"file"}}],
        "warnings":[],"noop":false
    }).to_string()).unwrap();
    let ctx = egui::Context::default();
    ctx.style_mut(|style| style.animation_time = 0.0);
    app.page = Page::Versions;
    click(&mut app, &ctx, "舊版本與空間清理");
    click(&mut app, &ctx, "查詢本機版本");
    let until = Instant::now() + Duration::from_secs(4);
    while !manager.path().join("lookup.pid").exists() {
        assert!(Instant::now() < until, "lookup did not start");
        thread::sleep(Duration::from_millis(10));
    }
    click(&mut app, &ctx, "指令與技能");
    let editor = render(&mut app, &ctx, vec![]);
    assert!(editor.contains_key("取消查詢"), "{:?}", editor.keys());
    assert!(editor.keys().any(|s| s.contains("已等待")));
    app.read_doc(
        &ctx,
        Document {
            relative: "core.md".into(),
            kind: DocumentKind::Instruction,
        },
    );
    while app.job.is_some() {
        assert!(Instant::now() < until);
        app.poll();
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(app.draft.as_ref().unwrap().text, "Original");
    app.draft.as_mut().unwrap().text.push('!');
    app.save(&ctx);
    assert!(app.job.is_none());
    assert_eq!(
        fs::read_to_string(tmp.path().join("core.md")).unwrap(),
        "Original"
    );
    app.draft.as_mut().unwrap().text.pop();
    click(&mut app, &ctx, "發布變更");
    click(&mut app, &ctx, "預覽變更");
    while app.job.is_some() {
        assert!(Instant::now() < until);
        app.poll();
        thread::sleep(Duration::from_millis(10));
    }
    assert!(app.plan.as_ref().is_some_and(|plan| plan.can_apply));
    app.publish(&ctx);
    assert!(app.job.is_none() && app.plan.is_some());
    click(&mut app, &ctx, "取消查詢");
    while app.busy() {
        assert!(Instant::now() < until);
        app.poll();
        thread::sleep(Duration::from_millis(10));
    }
    assert!(app.retention.is_none());
    assert!(app.deployment_ready());
    assert!(!manager.path().join("unexpected-write").exists());
    let pid = fs::read_to_string(manager.path().join("lookup.pid")).unwrap();
    assert!(!std::process::Command::new("/bin/kill")
        .args(["-0", pid.trim()])
        .output()
        .unwrap()
        .status
        .success());
}

fn render(
    app: &mut HarnessApp,
    ctx: &egui::Context,
    events: Vec<egui::Event>,
) -> HashMap<String, egui::Pos2> {
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(740.0, 500.0));
    let input = egui::RawInput {
        screen_rect: Some(screen),
        events,
        ..Default::default()
    };
    ctx.run(input, |ctx| app.show(ctx))
        .shapes
        .into_iter()
        .filter_map(|shape| {
            if let egui::Shape::Text(text) = shape.shape {
                let center = text.visual_bounding_rect().center();
                shape
                    .clip_rect
                    .intersect(screen)
                    .contains(center)
                    .then(|| (text.galley.job.text.clone(), center))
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
fn workbench_comparison_reads_selected_source_and_displays_line_changes() {
    let (_source, mut app) = super::tests::fixture();
    let temp = tempfile::tempdir().unwrap();
    let runtime = Runtime::test_manager(temp.path(), "touch launched");
    let hash = "c".repeat(64);
    let state = temp.path().join("state");
    let release = state.join("releases").join(&hash);
    let profile = "{}";
    fs::create_dir_all(release.join("profiles")).unwrap();
    fs::write(release.join("profiles/harness.json"), profile).unwrap();
    fs::write(release.join("release.json"),serde_json::json!({"hash":hash,"files":{
        "profiles/harness.json":{"kind":"file","hash":crate::safe_files::digest(profile.as_bytes())}
    }}).to_string()).unwrap();
    fs::write(
        state.join("active.json"),
        serde_json::json!({"clis":{"codex":{"release_hash":hash}},"expected":{}}).to_string(),
    )
    .unwrap();
    app.runtime = Some(runtime);
    app.page = Page::Publish;
    let ctx = egui::Context::default();
    click(&mut app, &ctx, "逐行比較部署與來源");
    click(&mut app, &ctx, "逐行比較");
    let deadline = Instant::now() + Duration::from_secs(6);
    loop {
        let frame = render(&mut app, &ctx, vec![]);
        if frame
            .keys()
            .any(|line| line.contains("左側移除 1 行 · 右側新增 1 行"))
        {
            break;
        }
        assert!(Instant::now() < deadline, "missing diff {:?}", frame.keys());
        thread::sleep(Duration::from_millis(20));
    }
    assert!(!temp.path().join("launched").exists());
    click(&mut app, &ctx, "健康檢查");
    assert!(render(&mut app, &ctx, vec![]).contains_key("執行驗證 NOT RUN"));
    click(&mut app, &ctx, "關閉");
    assert!(app.inspector.is_none());
}

#[test]
fn settings_remain_reachable_when_notes_and_manager_are_unavailable() {
    let mut app = HarnessApp::empty(None);
    app.hub = HubWorkspace::Unavailable("測試用筆記庫無法開啟".into());
    let ctx = egui::Context::default();

    click(&mut app, &ctx, "Harness 設定");
    click(&mut app, &ctx, "發布變更");
    let recovery = render(&mut app, &ctx, vec![]);
    assert!(recovery.contains_key("選擇設定資料夾…"));
    assert!(recovery.contains_key("重新連接"));
    assert!(!recovery.contains_key("確認套用"));

    click(&mut app, &ctx, "筆記");
    click(&mut app, &ctx, "Harness 設定");
    assert!(matches!(app.page, Page::Publish));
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

    assert!(matches!(app.page, Page::Notes));
    assert!(render(&mut app, &ctx, vec![]).contains_key("Harness 設定"));
    click(&mut app, &ctx, "備份");
    assert!(matches!(app.page, Page::Backup));
    let backup = render(&mut app, &ctx, vec![]);
    assert!(backup.contains_key("自動備份") && backup.contains_key("立即備份"));
    click(&mut app, &ctx, "筆記");
    assert!(matches!(app.page, Page::Notes));
    click(&mut app, &ctx, "team-review");
    click(&mut app, &ctx, "編輯");
    render(
        &mut app,
        &ctx,
        vec![egui::Event::Text("LOCAL DRAFT".into())],
    );
    assert!(app.should_hold_exit());

    fs::write(&file, "External revision").unwrap();
    click(&mut app, &ctx, "備份");
    assert!(matches!(app.page, Page::Notes));
    click(&mut app, &ctx, "Harness 設定");
    assert!(matches!(app.page, Page::Notes));
    let conflict = render(&mut app, &ctx, vec![]);
    assert!(conflict.contains_key("比較差異"));
    assert!(conflict.contains_key("保留我的副本"));
    assert!(conflict.keys().any(|text| text.contains("LOCAL DRAFT")));
    assert_eq!(fs::read_to_string(&file).unwrap(), "External revision");

    click(&mut app, &ctx, "比較差異");
    assert!(app.should_hold_exit());
    click(&mut app, &ctx, "取消");
    assert!(app.should_hold_exit());
    click(&mut app, &ctx, "比較差異");
    render(&mut app, &ctx, vec![]);
    fs::write(&file, "Another revision").unwrap();
    click(&mut app, &ctx, "捨棄編輯並使用外部版本");
    assert!(
        app.should_hold_exit(),
        "stale confirmation must not discard the draft"
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), "Another revision");
    click(&mut app, &ctx, "比較差異");
    click(&mut app, &ctx, "捨棄編輯並使用外部版本");
    assert!(!app.should_hold_exit());
    click(&mut app, &ctx, "Harness 設定");
    assert!(matches!(app.page, Page::Overview));
    assert!(render(&mut app, &ctx, vec![]).contains_key("本機部署版本"));
    app.finish_notes();
}

#[test]
fn backup_uses_main_content_pane_hides_unrelated_note_and_restores_open_note_on_return() {
    let wide = egui::vec2(1040.0, 720.0);
    let ctx = egui::Context::default();
    crate::theme::apply_style(&ctx);

    let temp = tempfile::tempdir().unwrap();
    fs::write(
        temp.path().join("architecture.md"),
        "# 系統架構紀錄\n\n細節內容",
    )
    .unwrap();
    let config = Arc::new(Mutex::new(AppConfig {
        folders: vec![temp.path().to_path_buf()],
        ..AppConfig::default()
    }));
    let dirty = Arc::new(AtomicBool::new(false));
    let scheduler = Scheduler::start(config.clone(), dirty.clone());
    scheduler.set_paused(true);
    let mut app = HarnessApp::empty(None);
    app.hub = HubWorkspace::Local(Box::new(NoteSyncApp::embedded(config, dirty, scheduler)));

    click(&mut app, &ctx, "architecture");
    let reading = render_output(&mut app, &ctx, wide);
    assert!(visible_text_rect(&reading, wide, "系統架構紀錄").is_some());
    assert!(visible_text_rect(&reading, wide, "搜尋筆記").is_some());

    click(&mut app, &ctx, "備份");
    assert!(matches!(app.page, Page::Backup));
    let backup = render_output(&mut app, &ctx, wide);
    assert!(
        visible_text_rect(&backup, wide, "系統架構紀錄").is_none(),
        "backup view must not leave an unrelated note open on the right"
    );
    assert!(
        visible_text_rect(&backup, wide, "搜尋筆記").is_none(),
        "backup view must not cram controls into the notes sidebar"
    );
    let heading = visible_text_rect(&backup, wide, "本機備份").unwrap();
    let action = visible_text_rect(&backup, wide, "立即備份").unwrap();
    assert!(
        heading.left() > 150.0 && action.right() > 750.0,
        "backup workspace should span the centered main column: {heading:?} .. {action:?}"
    );

    let command_1 = egui::Event::Key {
        key: egui::Key::Num1,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::COMMAND,
    };
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, wide);
    let _ = ctx.run(
        egui::RawInput {
            screen_rect: Some(screen),
            events: vec![command_1],
            ..Default::default()
        },
        |ctx| app.show(ctx),
    );
    assert!(matches!(app.page, Page::Notes));
    let returned = render_output(&mut app, &ctx, wide);
    assert!(
        visible_text_rect(&returned, wide, "系統架構紀錄").is_some(),
        "returning to Notes must restore the previously open note"
    );
    app.finish_notes();
}

fn render_output(app: &mut HarnessApp, ctx: &egui::Context, size: egui::Vec2) -> egui::FullOutput {
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
    ctx.run(
        egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        },
        |ctx| app.show(ctx),
    )
}

fn visible_text_rect(
    output: &egui::FullOutput,
    size: egui::Vec2,
    target: &str,
) -> Option<egui::Rect> {
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
    output.shapes.iter().find_map(|clipped| {
        if let egui::Shape::Text(text) = &clipped.shape {
            if text.galley.job.text == target {
                let rect = text.visual_bounding_rect();
                let visible = clipped.clip_rect.intersect(screen);
                return visible.contains_rect(rect.shrink(1.0)).then_some(rect);
            }
        }
        None
    })
}

fn accent_button_count(output: &egui::FullOutput) -> usize {
    output
        .shapes
        .iter()
        .filter(|clipped| match &clipped.shape {
            egui::Shape::Rect(rect) => {
                rect.fill == crate::theme::ACCENT && rect.rect.height() >= 20.0
            }
            _ => false,
        })
        .count()
}

#[test]
fn wide_window_centers_onboarding_reading_and_settings_focal_columns() {
    let wide = egui::vec2(1040.0, 720.0);
    let ctx = egui::Context::default();
    crate::theme::apply_style(&ctx);

    let config = Arc::new(Mutex::new(AppConfig::default()));
    let dirty = Arc::new(AtomicBool::new(false));
    let scheduler = Scheduler::start(config.clone(), dirty.clone());
    scheduler.set_paused(true);
    let notes = NoteSyncApp::embedded(config, dirty, scheduler);
    let mut app = HarnessApp::empty(None);
    app.hub = HubWorkspace::Local(Box::new(notes));

    let welcome = render_output(&mut app, &ctx, wide);
    let heading = visible_text_rect(&welcome, wide, "加入筆記資料夾").unwrap();
    assert!(
        heading.left() > 220.0 && heading.top() > 90.0,
        "welcome card should be optically centered, got {heading:?}"
    );
    assert_eq!(accent_button_count(&welcome), 1);

    app.page = Page::Overview;
    app.identity = Some(Identity {
        tool: "2026.12.01".into(),
        clis: vec![("Codex".into(), "a1b2c3d4".into(), "a1b2c3d4".into())],
    });
    let settings = render_output(&mut app, &ctx, wide);
    let overview_title = visible_text_rect(&settings, wide, "本機部署版本").unwrap();
    assert!(
        overview_title.left() > 110.0 && overview_title.right() < 930.0,
        "settings column should be centered within 1040pt, got {overview_title:?}"
    );
    assert_eq!(accent_button_count(&settings), 1);
    app.finish_notes();
}

#[test]
fn minimum_window_keeps_backup_cards_publish_controls_and_single_primary_action_visible() {
    let narrow = egui::vec2(740.0, 500.0);
    let ctx = egui::Context::default();
    crate::theme::apply_style(&ctx);

    let folder_dir = tempfile::tempdir().unwrap();
    fs::write(folder_dir.path().join("plan.md"), "# 計畫\n\n內容").unwrap();
    let config = Arc::new(Mutex::new(AppConfig {
        folders: vec![folder_dir.path().to_path_buf()],
        ..AppConfig::default()
    }));
    let dirty = Arc::new(AtomicBool::new(false));
    let scheduler = Scheduler::start(config.clone(), dirty.clone());
    scheduler.set_paused(true);
    let mut app = HarnessApp::empty(None);
    app.hub = HubWorkspace::Local(Box::new(NoteSyncApp::embedded(config, dirty, scheduler)));

    click(&mut app, &ctx, "備份");
    let backup = render_output(&mut app, &ctx, narrow);
    for label in [
        "本機備份",
        "立即備份",
        "自動備份",
        "遠端備份",
        "自動推送",
        "備份資料夾",
        "移除",
        "加入資料夾…",
    ] {
        assert!(
            visible_text_rect(&backup, narrow, label).is_some(),
            "expected {label} fully visible at 740x500 without scrolling"
        );
    }
    assert_eq!(accent_button_count(&backup), 1);

    app.page = Page::Publish;
    let publish_no_source = render_output(&mut app, &ctx, narrow);
    for label in ["選擇設定資料夾…", "重新連接", "預覽變更"] {
        assert!(
            visible_text_rect(&publish_no_source, narrow, label).is_some(),
            "expected {label} visible in publish-no-source at 740x500"
        );
    }
    assert_eq!(accent_button_count(&publish_no_source), 1);
    app.page = Page::Versions;
    let versions = render_output(&mut app, &ctx, narrow);
    for label in ["發布紀錄與還原", "舊版本與空間清理"] {
        assert!(visible_text_rect(&versions, narrow, label).is_some());
    }
    app.finish_notes();
}

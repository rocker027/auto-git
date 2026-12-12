use super::*;
use std::fs;
use std::time::{Duration, Instant};
use tempfile::TempDir;

pub(super) fn fixture() -> (TempDir, HarnessApp) {
    let tmp = TempDir::new().unwrap();
    let path = tmp.path();
    assert!(
        crate::git_ops::run_git(Path::new("git"), path, &["init", "-q"])
            .unwrap()
            .status
            .success()
    );
    for dir in ["profiles", "tools", "skills/demo"] {
        fs::create_dir_all(path.join(dir)).unwrap();
    }
    for (name, contents) in [
        (
            "profiles/harness.json",
            r#"{"roles":{"coding":{"instructions":["core.md"]}}}"#,
        ),
        ("core.md", "Original"),
        (
            "skills/demo/SKILL.md",
            "---\nmetadata: {harness_roles: [coding]}\n---\n",
        ),
        ("tools/harness.py", ""),
    ] {
        fs::write(path.join(name), contents).unwrap();
    }
    let mut app = HarnessApp::empty(None);
    app.use_workspace(Workspace::open(path).unwrap());
    (tmp, app)
}

fn wait_for_result(app: &mut HarnessApp) {
    let until = Instant::now() + Duration::from_secs(5);
    while app.busy() {
        assert!(Instant::now() < until);
        app.poll();
        std::thread::yield_now();
    }
}

#[test]
fn draft_survives_source_switch_and_save_conflicts() {
    let (tmp, mut app) = fixture();
    let ctx = egui::Context::default();
    let doc = Document {
        relative: "core.md".into(),
        kind: DocumentKind::Instruction,
    };
    app.read_doc(&ctx, doc.clone());
    wait_for_result(&mut app);
    app.draft.as_mut().unwrap().text.push_str(" + local");
    assert!(app.should_hold_window());
    app.open_workspace(&ctx, false);
    app.read_doc(&ctx, doc.clone());
    app.preview(&ctx);
    app.publish(&ctx);
    assert!(!app.busy());
    fs::write(tmp.path().join("core.md"), "External").unwrap();
    app.save(&ctx);
    wait_for_result(&mut app);
    assert_eq!(
        fs::read_to_string(tmp.path().join("core.md")).unwrap(),
        "External"
    );
    assert!(app.notice.as_ref().unwrap().error);
    assert_eq!(app.draft.as_ref().unwrap().text, "Original + local");
    app.discard_draft();
    app.read_doc(&ctx, doc);
    wait_for_result(&mut app);
    assert_eq!(app.draft.as_ref().unwrap().text, "External");
    app.draft.as_mut().unwrap().text = "Saved".into();
    app.save(&ctx);
    wait_for_result(&mut app);
    assert!(!app.should_hold_window());
    assert_eq!(
        fs::read_to_string(tmp.path().join("core.md")).unwrap(),
        "Saved"
    );
    assert!(app.notice.as_ref().unwrap().text.contains("尚未套用"));
}

#[test]
fn opening_a_skill_selects_skill_publication_and_releases_no_job() {
    let (_tmp, mut app) = fixture();
    let ctx = egui::Context::default();
    app.read_doc(
        &ctx,
        Document {
            relative: "skills/demo/SKILL.md".into(),
            kind: DocumentKind::Skill,
        },
    );
    wait_for_result(&mut app);
    assert_eq!(app.scope, Scope::Skills);
    assert!(!app.should_hold_window());
    assert!(app.plan.is_none());
}

#[test]
#[cfg(target_os = "macos")]
fn saved_draft_reports_recovery_path_when_an_external_writer_keeps_the_file_open() {
    use std::io::Write;

    let (tmp, mut app) = fixture();
    let ctx = egui::Context::default();
    let path = tmp.path().join("core.md");
    app.read_doc(
        &ctx,
        Document {
            relative: "core.md".into(),
            kind: DocumentKind::Instruction,
        },
    );
    wait_for_result(&mut app);
    let mut external = fs::OpenOptions::new().append(true).open(&path).unwrap();
    app.draft.as_mut().unwrap().text = "本次儲存".into();
    app.save(&ctx);
    wait_for_result(&mut app);

    assert!(!app.dirty());
    assert_eq!(fs::read_to_string(path).unwrap(), "本次儲存");
    let retained = fs::read_dir(tmp.path())
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().is_some_and(|ext| ext == "bak"))
        .unwrap();
    assert!(app
        .notice
        .as_ref()
        .unwrap()
        .text
        .contains(retained.file_name().unwrap().to_str().unwrap()));
    external.write_all(b" from editor").unwrap();
    drop(external);
    assert_eq!(
        fs::read_to_string(retained).unwrap(),
        "Original from editor"
    );
}

#[test]
fn skill_editor_shows_only_the_active_routing_controls() {
    let (tmp, mut app) = fixture();
    let ctx = egui::Context::default();
    let doc = Document {
        relative: "skills/demo/SKILL.md".into(),
        kind: DocumentKind::Skill,
    };
    app.page = Page::Editor;
    let profile_path = tmp.path().join("profiles/harness.json");
    for (mode, expected_help, shows_role) in [
        (None, "core_skills", false),
        (Some("metadata"), "metadata.harness_roles", true),
        (Some("future"), "無法辨識", false),
    ] {
        let mut profile = serde_json::json!({"roles":{"coding":{"instructions":["core.md"]}}});
        if let Some(mode) = mode {
            profile["skill_routing"] = mode.into();
        }
        fs::write(&profile_path, profile.to_string()).unwrap();
        app.read_doc(&ctx, doc.clone());
        wait_for_result(&mut app);
        let output = ctx.run(egui::RawInput::default(), |ctx| app.show(ctx));
        let has = |label: &str| {
            output.shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Text(t) if t.galley.job.text.contains(label)))
        };
        assert!(has(expected_help));
        assert_eq!(has("開發（coding）"), shows_role);
        assert_eq!(has("設定表單"), shows_role);
    }
}

#[test]
fn ime_end_on_another_page_allows_saving_on_return() {
    let (tmp, mut app) = fixture();
    let ctx = egui::Context::default();
    app.read_doc(
        &ctx,
        Document {
            relative: "core.md".into(),
            kind: DocumentKind::Instruction,
        },
    );
    wait_for_result(&mut app);
    app.page = Page::Editor;
    app.draft.as_mut().unwrap().text = "修改".into();
    let input = |event| egui::RawInput {
        events: vec![egui::Event::Ime(event)],
        ..Default::default()
    };
    let _ = ctx.run(input(egui::ImeEvent::Preedit("注".into())), |ctx| {
        app.show(ctx)
    });
    assert!(app.composing);
    app.save(&ctx);
    assert!(!app.busy());
    app.page = Page::Overview;
    let _ = ctx.run(input(egui::ImeEvent::Disabled), |ctx| app.show(ctx));
    app.page = Page::Editor;
    app.save(&ctx);
    wait_for_result(&mut app);
    assert_eq!(
        fs::read_to_string(tmp.path().join("core.md")).unwrap(),
        "修改"
    );
}

#[test]
fn version_overview_renders_without_a_source() {
    let mut app = HarnessApp::empty(None);
    app.page = Page::Overview;
    app.identity = Some(Identity {
        tool: "tool-label".into(),
        clis: vec![(
            "Codex".into(),
            "instructions-hash".into(),
            "skills-hash".into(),
        )],
    });
    let ctx = egui::Context::default();
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(640.0, 420.0),
        )),
        ..Default::default()
    };
    let output = ctx.run(input, |ctx| app.show(ctx));
    let texts: Vec<_> = output
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) => Some(text.galley.job.text.as_str()),
            _ => None,
        })
        .collect();
    for label in ["tool-label", "Codex", "instructions-hash", "skills-hash"] {
        assert!(texts.contains(&label), "missing {label}: {texts:?}");
    }
    assert!(app.workspace.is_none());
    assert!(!app.busy());
}

#[test]
fn preview_rejects_replaced_checkout_before_and_during_planning() {
    let (first, app) = fixture();
    let (second, _) = fixture();
    let source = &app.workspace.as_ref().unwrap().source;
    let retired = TempDir::new().unwrap();
    let refused = checked_preview(source, |_| {
        fs::rename(first.path(), retired.path().join("previous"))?;
        fs::rename(second.path(), first.path())?;
        Ok(())
    });
    assert!(
        refused.is_err(),
        "preview from a replaced checkout must be discarded"
    );
    let again: Result<()> =
        checked_preview(source, |_| panic!("never preview a replacement checkout"));
    assert!(again.is_err());
}

#[test]
fn cleanup_refresh_preserves_success_and_reports_refresh_failure() {
    let (_tmp, mut app) = fixture();
    app.finish(Outcome::Pruned {
        bytes: 3_000_000,
        refreshed: Err(anyhow::anyhow!("fixture refresh failure")),
    });
    assert!(app.retention.is_none());
    let notice = app.notice.as_ref().unwrap();
    assert!(notice.text.contains("已清理 3.0 MB"));
    assert!(notice.text.contains("重新查詢"));
    let plan = serde_json::from_value(serde_json::json!({
        "keep":3,"retained":[],"candidates":[],"eligible_bytes":0,
        "unknown_references":[],"plan_hash":"a".repeat(64)
    }))
    .unwrap();
    app.finish(Outcome::Pruned {
        bytes: 1_000_000,
        refreshed: Ok(plan),
    });
    assert_eq!(app.retention.as_ref().unwrap().keep, 3);
    assert!(app.notice.as_ref().unwrap().text.contains("已清理 1.0 MB"));
}

#[test]
fn version_management_remains_a_settings_destination() {
    assert!(Page::Versions.is_settings());
    let (_tmp, mut app) = fixture();
    app.page = Page::Versions;
    let ctx = egui::Context::default();
    let _ = ctx.run(Default::default(), |ctx| app.show(ctx));
    assert_eq!(app.settings_page, Page::Versions);
}

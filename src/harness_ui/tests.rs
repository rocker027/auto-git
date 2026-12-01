use super::*;
use std::fs;
use std::time::{Duration, Instant};
use tempfile::TempDir;

fn fixture() -> (TempDir, HarnessApp) {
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
    assert!(app.notice.as_ref().unwrap().text.contains("尚未發布"));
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
fn version_overview_renders_without_a_source() {
    let mut app = HarnessApp::empty(None);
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

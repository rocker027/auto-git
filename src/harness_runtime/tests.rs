use super::*;
use serde_json::json;
use std::fs;

#[cfg(unix)]
impl Runtime {
    pub(crate) fn test_manager(dir: &Path, script: &str) -> Self {
        use std::os::unix::fs::PermissionsExt;
        let root = dir.canonicalize().unwrap();
        let python = root.join("fixture-manager");
        fs::write(&python, format!("#!/bin/sh\n{script}\n")).unwrap();
        fs::set_permissions(&python, fs::Permissions::from_mode(0o700)).unwrap();
        Self {
            python,
            home: root.clone(),
            state: root.join("state"),
            root,
        }
    }
}

#[test]
fn labels_attach_to_matching_hash_even_when_deployments_change_between_reads() {
    let old = "a".repeat(64);
    let new = "b".repeat(64);
    let actual = json!({"tool_release":old,"deployed":{"codex":{"release_hash":new,"skills_release_hash":old}}});
    let info = preview::identity(&actual, b"2026.11.25.2 (aaaaaaaaaaaa)").unwrap();
    assert_eq!(info.tool, "2026.11.25.2（aaaaaaaaaaaa）");
    assert_eq!(info.clis[1].1, "bbbbbbbbbbbb");
    assert_eq!(info.clis[1].2, info.tool);
    assert_eq!(info.clis[3].1, "未部署");
}

#[test]
fn stale_or_malformed_preview_cannot_be_treated_as_publishable() {
    let digest = "0".repeat(64);
    let mut plan = json!({"plan_hash":digest,"release_hash":digest,"noop":false,"changes":[],"warnings":[],"clis":["codex"]});
    assert!(preview::summarize(&plan).is_err());
    plan["noop"] = Value::Bool(true);
    let (preview, _) = preview::summarize(&plan).unwrap();
    assert!(preview.noop);
    assert_eq!(preview.change_count(), 0);
    assert_eq!(preview.warning_count(), 0);
    plan["blockers"] = json!(["fixture conflict"]);
    assert!(preview::summarize(&plan)
        .unwrap_err()
        .to_string()
        .contains("fixture conflict"));
}

fn write_fixture_file(root: &Path, name: &str, content: &[u8]) {
    let file = root.join(name);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, content).unwrap();
}

/// The manager and its supported policy schema come from a local harness installation.
/// Every operation, including git subprocesses, uses the isolated home and state.
#[test]
#[ignore = "requires an installed harness and Python >= 3.11"]
fn installed_manager_round_trip_in_isolated_home() -> Result<()> {
    let mut runtime = Runtime::discover()?;
    let fixture = tempfile::tempdir()?;
    let base = fixture.path().canonicalize()?;
    runtime.home = base.join("home");
    runtime.state = base.join("state");
    fs::create_dir(&runtime.home)?;
    assert!(runtime
        .identity()?
        .clis
        .iter()
        .all(|(_, instructions, skills)| instructions == "未部署" && skills == "未部署"));
    let source = base.join("source");
    let mut profile: Value =
        serde_json::from_slice(&fs::read(runtime.root.join("profiles/harness.json"))?)?;
    for cli in profile["clis"].as_object_mut().unwrap().values_mut() {
        cli.as_object_mut().unwrap().remove("links");
    }
    let mut catalog: Value =
        serde_json::from_slice(&fs::read(runtime.root.join("profiles/mcp.json"))?)?;
    for service in catalog["services"].as_object_mut().unwrap().values_mut() {
        service["global_clis"] = json!([]);
    }
    write_fixture_file(
        &source,
        "profiles/harness.json",
        &serde_json::to_vec(&profile)?,
    );
    write_fixture_file(&source, "profiles/mcp.json", &serde_json::to_vec(&catalog)?);
    for role in ["core", "coding", "research"] {
        write_fixture_file(
            &source,
            &format!("ai_guide/profiles/{role}.md"),
            role.as_bytes(),
        );
    }
    let skill = "skills/sample/SKILL.md";
    let initial = "---\nname: sample\ndescription: fixture\nmetadata: {category: fixture, harness_roles: [coding]}\n---\nfirst";
    write_fixture_file(&source, skill, initial.as_bytes());
    write_fixture_file(&source, "tools/harness.py", b"# fixture source only\n");
    write_fixture_file(&source, VERSION_PATH, b"2026.11.19.1\n");
    let hooks = base.join("no-hooks");
    fs::create_dir(&hooks)?;
    for args in [
        vec!["init", "--quiet", "-b", "main"],
        vec!["config", "user.name", "fixture"],
        vec!["config", "user.email", "fixture@example.invalid"],
        vec!["config", "core.hooksPath", hooks.to_str().unwrap()],
        vec!["add", "-A"],
        vec!["commit", "--quiet", "-m", "fixture"],
    ] {
        let status = Command::new("git")
            .arg("-C")
            .arg(&source)
            .args(args)
            .status()?;
        assert!(status.success());
    }
    let editor = crate::harness_source::Source::open(&source)?;
    let documents = editor.documents()?;
    let full = runtime.plan(&source, Scope::Configuration)?;
    assert!(full.can_apply);
    assert!(!runtime.state.exists(), "preview wrote state");
    let result = runtime.publish(&full)?;
    assert!(result.verified, "{}", result.verification);
    let first_receipt = result.receipt.unwrap();
    assert!(first_receipt.starts_with(&runtime.state));
    assert!(runtime
        .rollback(Scope::Configuration, &first_receipt)
        .is_err());

    let instructions = "ai_guide/profiles/coding.md";
    let instruction_doc = documents
        .iter()
        .find(|doc| doc.relative == Path::new(instructions))
        .unwrap();
    let original = editor.read(instruction_doc)?;
    editor.save(instruction_doc, &original, "updated")?;
    let stale = runtime.plan(&source, Scope::Instructions)?;
    write_fixture_file(&source, instructions, b"another change");
    assert!(runtime.publish(&stale).is_err(), "stale plan accepted");
    for scope in [Scope::Instructions, Scope::Skills] {
        if scope == Scope::Skills {
            let doc = documents
                .iter()
                .find(|doc| doc.relative == Path::new(skill))
                .unwrap();
            editor.save(doc, initial, &format!("{initial}\nsecond"))?;
        }
        let before = runtime.identity()?.clis;
        let plan = runtime.plan(&source, scope)?;
        assert!(plan.can_apply);
        let release = runtime.publish(&plan)?;
        assert!(release.verified, "{}", release.verification);
        assert_ne!(runtime.identity()?.clis, before);
        assert!(!runtime.plan(&source, scope)?.can_apply);
        let receipt = release.receipt.unwrap();
        if scope == Scope::Instructions {
            let deployed_file = runtime.home.join(".codex/AGENTS.md");
            let contents = fs::read(&deployed_file)?;
            fs::write(&deployed_file, b"edited after publication")?;
            assert!(runtime.rollback(scope, &receipt).is_err());
            assert_eq!(fs::read(&deployed_file)?, b"edited after publication");
            fs::write(&deployed_file, contents)?;
        }
        runtime.rollback(scope, &receipt)?;
        assert_eq!(runtime.identity()?.clis, before);
        assert!(runtime.plan(&source, scope)?.can_apply);
    }

    // The deployment already carries the source label, so publishing must bump it
    // first. Only the preview made after the bump may be applied.
    let VersionStep::Bump(bump) = next_release_version(&runtime, &editor)? else {
        panic!("deployed label was reused");
    };
    let note = bump.commit(&editor)?;
    let label = fs::read_to_string(source.join(VERSION_PATH))?
        .trim()
        .to_owned();
    assert!(note.contains(&label), "{note}");
    // The second press after the new preview reuses the unpublished label.
    assert!(matches!(
        next_release_version(&runtime, &editor)?,
        VersionStep::Unchanged(_)
    ));
    let plan = runtime.plan(&source, Scope::Instructions)?;
    assert!(runtime.publish(&plan)?.verified);
    let (_, instructions, _) = &runtime.identity()?.clis[1];
    assert!(
        instructions.starts_with(&format!("{label}（")),
        "{instructions}"
    );
    // Once published, the next change needs another label.
    assert!(matches!(
        next_release_version(&runtime, &editor)?,
        VersionStep::Bump(_)
    ));
    Ok(())
}

#[cfg(unix)]
#[test]
fn verification_failure_preserves_the_completed_transaction_receipt() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let temp = tempfile::tempdir()?;
    let root = temp.path().canonicalize()?;
    let fake = root.join("manager-fixture");
    fs::write(
        &fake,
        r#"#!/bin/sh
case "$*" in
    *--expected-plan*) echo '{"status":"applied","receipt_path":"/fixture/receipt.json"}' ;;
    *) echo '{"error":"fixture verify failed","status":"failed"}'; exit 1 ;;
esac
"#,
    )?;
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o700))?;
    let runtime = Runtime {
        python: fake,
        root: root.clone(),
        home: root.clone(),
        state: root.clone(),
    };
    let plan = Plan {
        hash: "a".repeat(64),
        release_hash: "b".repeat(64),
        clis: vec!["codex".into()],
        summary: String::new(),
        change_count: 1,
        warning_count: 0,
        can_apply: true,
        scope: Scope::Skills,
        source: root.clone(),
        manager: root.clone(),
        state: root,
    };
    let published = runtime.publish(&plan)?;
    assert!(!published.verified);
    assert!(published.verification.contains("fixture verify failed"));
    assert_eq!(
        published.receipt,
        Some(PathBuf::from("/fixture/receipt.json"))
    );
    Ok(())
}

#[test]
fn legacy_registered_cli_reports_an_unregistered_skill_version() {
    let actual = json!({"tool_release":"a".repeat(64),"deployed":{"codex":{"release_hash":"b".repeat(64),"skills_release_hash":null}}});
    let info = preview::identity(&actual, b"").unwrap();
    assert_eq!(info.clis[1].2, "版本未登記");
    assert_eq!(info.clis[0].2, "未部署");
}

#[cfg(unix)]
#[test]
fn full_publication_checks_both_registered_versions_for_every_planned_cli() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let fixture = tempfile::tempdir()?;
    let root = fixture.path().canonicalize()?;
    let fake = root.join("fixture-manager");
    fs::write(
        &fake,
        r#"#!/bin/sh
case "$*" in
  *--expected-plan*) echo '{"status":"applied","receipt":"/fixture/receipt.json"}' ;;
  *" plan") cat plan.json ;;
  *" verify") cat status.json ;;
  *) exit 1 ;;
esac
"#,
    )?;
    fs::set_permissions(&fake, fs::Permissions::from_mode(0o700))?;
    let source = root.join("source");
    write_fixture_file(&source, "profiles/harness.json", b"{}");
    let release = "a".repeat(64);
    let other = "b".repeat(64);
    fs::write(
        root.join("plan.json"),
        serde_json::to_vec(&json!({
            "clis":["claude","codex"],"plan_hash":"c".repeat(64),"release_hash":release,"noop":false,
            "changes":[
                {"path":"/full/location/example","changed":true,"before":{"kind":"absent"},"after":{"kind":"file"}},
                {"path":"/already/current","changed":false,"before":{"kind":"file"},"after":{"kind":"file"}}
            ],
            "warnings":["fixture warning"],
            "cleanup":{"/old/location":"unlink"},
            "skill_changes":{"codex":{"add":["sample"],"update":[],"remove":[],"previous_snapshot_unavailable":true}}
        }))?,
    )?;
    let runtime = Runtime {
        root: root.clone(),
        home: root.clone(),
        state: root.join("state"),
        python: fake,
    };
    let plan = runtime.plan(&source, Scope::Configuration)?;
    assert_eq!(plan.tool_names(), "Claude Code、Codex");
    assert_eq!(plan.change_count, 1);
    assert_eq!(plan.warning_count, 2);
    for detail in [
        "/full/location/example",
        "/old/location",
        "fixture warning",
        "上次的技能快照無法取得",
        "技能 codex（新增）  sample",
        &release,
        &plan.hash,
    ] {
        assert!(
            plan.summary.contains(detail),
            "missing preview detail {detail}"
        );
    }
    assert!(!plan.summary.contains("/already/current"));
    let expected = json!({"release_hash":release,"skills_release_hash":release});
    for entry in [
        json!({"release_hash":other,"skills_release_hash":release}),
        json!({"release_hash":release,"skills_release_hash":other}),
        Value::Null,
    ] {
        let status = json!({"status":"healthy","clis":{"claude":expected,"codex":entry}});
        fs::write(root.join("status.json"), serde_json::to_vec(&status)?)?;
        let result = runtime.publish(&plan)?;
        assert!(!result.verified, "another healthy deployment was accepted");
        assert!(result.verification.contains("codex"));
        assert!(result.receipt.is_some());
    }
    fs::write(
        root.join("status.json"),
        serde_json::to_vec(
            &json!({"status":"healthy","clis":{"claude":expected,"codex":expected}}),
        )?,
    )?;
    assert!(runtime.publish(&plan)?.verified);
    Ok(())
}

#[test]
#[ignore = "requires an installed harness and Python >= 3.11"]
fn retention_prunes_only_confirmed_unused_fixture_releases() -> Result<()> {
    let mut runtime = Runtime::discover()?;
    let temp = tempfile::tempdir()?;
    let base = temp.path().canonicalize()?;
    runtime.home = base.join("home");
    runtime.state = base.join("state");
    fs::create_dir(&runtime.home)?;
    let releases = runtime.state.join("releases");
    let hashes = ["a".repeat(64), "b".repeat(64)];
    for hash in &hashes {
        write_fixture_file(
            &releases.join(hash),
            "release.json",
            &serde_json::to_vec(&json!({"hash":hash,"files":{},"symlinks":{}}))?,
        );
    }
    let activate = |hash: &str| -> Result<()> {
        fs::write(
            runtime.state.join("active.json"),
            serde_json::to_vec(&json!({
                "schema": 1, "clis": {"codex": {"release": releases.join(hash)}}
            }))?,
        )?;
        Ok(())
    };
    activate(&hashes[0])?;
    for keep in [1, 3, 5] {
        let kept = runtime.retention_plan_with_keep(keep)?;
        assert_eq!(kept.keep, keep);
        assert!(kept.retained.len() >= keep.min(2) as usize);
    }
    assert!(!runtime.retention_plan_with_keep(3)?.can_prune());
    assert!(runtime.retention_plan_with_keep(2).is_err());
    let stale = runtime.retention_plan()?;
    assert_eq!(stale.candidates.len(), 1);
    assert_eq!(stale.candidates[0].hash, hashes[1]);
    activate(&hashes[1])?;
    assert!(runtime.prune(stale).is_err());
    assert!(hashes.iter().all(|hash| releases.join(hash).exists()));
    let fresh = runtime.retention_plan()?;
    let expected = fresh.eligible_bytes;
    assert!(expected > 0);
    assert_eq!(runtime.prune(fresh)?, expected);
    assert!(!releases.join(&hashes[0]).exists());
    assert!(releases.join(&hashes[1]).exists());
    assert!(!runtime.retention_plan()?.can_prune());
    Ok(())
}

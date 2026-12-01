use super::*;
use std::fs;
use std::os::unix::fs::symlink;
use tempfile::{tempdir, TempDir};

const ORIGINAL: &str = "{\n  \"roles\": {\"coding\": {\"instructions\": [\"ai_guide/profiles/core.md\"], \"workflow\": \"develop\"}},\n  \"future\": true\n}\n";

fn setup() -> TempDir {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let init = crate::git_ops::run_git(Path::new("git"), root, &["init", "-q"]).unwrap();
    assert!(init.status.success());
    for directory in ["profiles", "ai_guide/profiles", "skills/demo", "tools"] {
        fs::create_dir_all(root.join(directory)).unwrap();
    }
    for (relative, text) in [
        (PROFILE, ORIGINAL),
        ("tools/harness.py", ""),
        ("ai_guide/profiles/core.md", "共同規則\n"),
        ("ai_guide/profiles/coding.md", "開發規則\n"),
        (
            "skills/demo/SKILL.md",
            "---\nmetadata: {harness_roles: [coding]}\n---\n本文\n",
        ),
    ] {
        fs::write(root.join(relative), text).unwrap();
    }
    tmp
}

#[test]
fn lists_and_edits_only_profile_references_and_real_skills() {
    let tmp = setup();
    let root = tmp.path();
    fs::create_dir(root.join("skills/_private")).unwrap();
    fs::write(root.join("skills/_private/SKILL.md"), "private").unwrap();
    symlink(root.join("skills/demo"), root.join("skills/alias")).unwrap();
    let source = Source::open(root).unwrap();
    let docs = source.documents().unwrap();
    assert_eq!(docs.len(), 3);
    assert_eq!(docs[0].relative, Path::new(PROFILE));
    assert_eq!(docs[1].relative, Path::new("ai_guide/profiles/core.md"));
    assert_eq!(docs[2].relative, Path::new("skills/demo/SKILL.md"));
    let skill = &docs[2];
    let original = source.read(skill).unwrap();
    let updated = original.replace("[coding]", "[coding, research]");
    source.save(skill, &original, &updated).unwrap();
    assert_eq!(source.read(skill).unwrap(), updated);
    let corrupt = Document {
        relative: "tools/harness.py".into(),
        kind: DocumentKind::Instruction,
    };
    assert!(source.read(&corrupt).is_err());
    assert!(source.save(&corrupt, "", "oops").is_err());
    let traversal = Document {
        relative: "skills/demo/../../tools/harness.py".into(),
        kind: DocumentKind::Skill,
    };
    assert!(source.read(&traversal).is_err());
}

#[test]
fn existing_non_markdown_references_do_not_block_the_checkout() {
    let tmp = setup();
    let root = tmp.path();
    let profile = ORIGINAL.replace(
        "\"ai_guide/profiles/core.md\"",
        "\"ai_guide/profiles/core.mdc\", \"tools/harness.py\"",
    );
    fs::write(root.join(PROFILE), &profile).unwrap();
    fs::write(root.join("ai_guide/profiles/core.mdc"), "rule").unwrap();
    fs::write(root.join("ai_guide/profiles/next.txt"), "next").unwrap();
    let source = Source::open(root).unwrap();
    let docs = source.documents().unwrap();
    assert_eq!(docs.len(), 3);
    assert_eq!(source.read(&docs[1]).unwrap(), "rule");
    source.save(&docs[1], "rule", "updated").unwrap();
    assert!(source
        .read(&Document {
            relative: "tools/harness.py".into(),
            kind: DocumentKind::Instruction
        })
        .is_err());
    let updated = profile.replace("core.mdc\"", "core.mdc\", \"ai_guide/profiles/next.txt\"");
    source.save(&docs[0], &profile, &updated).unwrap();
    assert!(source
        .documents()
        .unwrap()
        .iter()
        .any(|doc| doc.relative.ends_with("next.txt")));
}

#[test]
fn profile_preserves_input_format_and_limits_changes_to_instruction_lists() {
    let tmp = setup();
    let source = Source::open(tmp.path()).unwrap();
    let profile = source.documents().unwrap().remove(0);
    fs::write(tmp.path().join("README.md"), "local project notes").unwrap();
    fs::write(
        tmp.path().join(".gitignore"),
        "ai_guide/profiles/private.md\n",
    )
    .unwrap();
    fs::write(tmp.path().join("ai_guide/profiles/private.md"), "local").unwrap();
    for bad in [
        "broken".to_owned(),
        ORIGINAL.replace("develop", "other"),
        ORIGINAL.replace("true", "false"),
        ORIGINAL.replace("ai_guide/profiles/core.md", "../outside.md"),
        ORIGINAL.replace("ai_guide/profiles/core.md", "ai_guide/profiles/missing.md"),
        ORIGINAL.replace("ai_guide/profiles/core.md", "README.md"),
        ORIGINAL.replace("ai_guide/profiles/core.md", "ai_guide/profiles/private.md"),
        ORIGINAL.replace("ai_guide/profiles/core.md", "ai_guide//profiles/core.md"),
        ORIGINAL.replace("ai_guide/profiles/core.md", "ai_guide/./profiles/core.md"),
        ORIGINAL.replace("ai_guide/profiles/core.md", "ai_guide/profiles/Core.md"),
    ] {
        assert!(source.save(&profile, ORIGINAL, &bad).is_err());
        assert_eq!(source.read(&profile).unwrap(), ORIGINAL);
    }
    let added = ORIGINAL.replace("core.md\"", "core.md\", \"ai_guide/profiles/coding.md\"");
    source.save(&profile, ORIGINAL, &added).unwrap();
    assert_eq!(fs::read_to_string(tmp.path().join(PROFILE)).unwrap(), added);
    let coding = Document {
        relative: "ai_guide/profiles/coding.md".into(),
        kind: DocumentKind::Instruction,
    };
    source.save(&coding, "開發規則\n", "修改\r\n").unwrap();
    assert_eq!(source.read(&coding).unwrap(), "修改\r\n");
    source.save(&profile, &added, ORIGINAL).unwrap();
    assert!(source.save(&coding, "修改\r\n", "舊選單").is_err());
}

#[test]
fn preserves_external_edits_and_serializes_application_writers() {
    let tmp = setup();
    let a = Source::open(tmp.path()).unwrap();
    let b = Source::open(tmp.path()).unwrap();
    let doc = a.documents().unwrap().remove(1);
    let initial = a.read(&doc).unwrap();
    let guard = a.checkout.lock().unwrap();
    assert!(b.save(&doc, &initial, "第二位").is_err());
    drop(guard);
    fs::write(tmp.path().join(&doc.relative), "外部變更").unwrap();
    assert!(a.save(&doc, &initial, "過期草稿").is_err());
    assert_eq!(b.read(&doc).unwrap(), "外部變更");
    b.save(&doc, "外部變更", "新草稿").unwrap();
    assert!(a.save(&doc, "外部變更", "舊草稿").is_err());
}

#[test]
fn rejects_subfolders_deployments_and_replaced_parent_or_leaf_symlinks() {
    let tmp = setup();
    let root = tmp.path();
    assert!(Source::open(&root.join("skills")).is_err());
    let source = Source::open(root).unwrap();
    let doc = source.documents().unwrap().remove(1);
    let external = tempdir().unwrap();
    let target = external.path().join("core.md");
    fs::write(&target, "外部原文").unwrap();
    let file = root.join(&doc.relative);
    fs::remove_file(&file).unwrap();
    symlink(&target, &file).unwrap();
    assert!(source.read(&doc).is_err());
    assert!(source.save(&doc, "外部原文", "變更").is_err());
    fs::remove_dir_all(root.join("ai_guide/profiles")).unwrap();
    symlink(external.path(), root.join("ai_guide/profiles")).unwrap();
    assert!(source.read(&doc).is_err());
    assert!(source.save(&doc, "外部原文", "變更").is_err());
    assert_eq!(fs::read_to_string(&target).unwrap(), "外部原文");
    fs::write(root.join("release.json"), "{}").unwrap();
    assert!(Source::open(root).is_err());
    assert!(source.documents().is_err());
    assert!(source.save(&doc, "外部原文", "變更").is_err());
}

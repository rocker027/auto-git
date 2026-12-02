use super::*;
use std::fs;
use tempfile::{tempdir, TempDir};

fn run(root: &Path, args: &[&str]) -> String {
    let output = git(root, args).unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

/// A committed source checkout with a release label and one ordinary file.
fn setup() -> (TempDir, Source) {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    run(root, &["init", "-q", "-b", "main"]);
    run(root, &["config", "user.name", "fixture"]);
    run(root, &["config", "user.email", "fixture@example.invalid"]);
    for directory in ["profiles", "tools/harness_runtime"] {
        fs::create_dir_all(root.join(directory)).unwrap();
    }
    for (relative, text) in [
        (
            "profiles/harness.json",
            "{\"roles\": {\"coding\": {\"instructions\": []}}}\n",
        ),
        ("tools/harness.py", ""),
        (VERSION_PATH, "2026.11.19.1\n"),
        ("notes.md", "v1\n"),
    ] {
        fs::write(root.join(relative), text).unwrap();
    }
    run(root, &["add", "-A"]);
    run(root, &["commit", "-q", "-m", "init"]);
    let source = Source::open(root).unwrap();
    (tmp, source)
}

#[test]
fn commit_holds_only_the_label_file() {
    let (tmp, source) = setup();
    let root = tmp.path();
    fs::write(root.join("notes.md"), "staged\n").unwrap();
    run(root, &["add", "notes.md"]);
    fs::write(root.join("extra.md"), "untracked\n").unwrap();
    let VersionState::Committed(raw) = source.release_version_state().unwrap() else {
        panic!("label should be committed");
    };
    let short = source.commit_release_version(&raw, "2026.11.20.1").unwrap();
    assert_eq!(run(root, &["rev-parse", "--short", "HEAD"]), short);
    assert_eq!(
        run(root, &["log", "-1", "--format=%s"]),
        "chore: 發行版號 2026.11.20.1"
    );
    assert_eq!(
        run(root, &["show", "--name-only", "--format=", "HEAD"]),
        VERSION_PATH
    );
    assert_eq!(
        fs::read_to_string(root.join(VERSION_PATH)).unwrap(),
        "2026.11.20.1\n"
    );
    // The operator's other changes stay exactly where they were.
    assert_eq!(
        run(root, &["status", "--porcelain"]),
        "M  notes.md\n?? extra.md"
    );
}

#[test]
fn hand_edited_detached_and_missing_labels_are_left_alone() {
    let (tmp, source) = setup();
    let root = tmp.path();
    fs::write(root.join(VERSION_PATH), "2026.12.01.1\n").unwrap();
    assert_eq!(
        source.release_version_state().unwrap(),
        VersionState::Uncommitted("2026.12.01.1\n".into())
    );
    run(root, &["checkout", "-q", "--", VERSION_PATH]);
    run(root, &["checkout", "-q", "--detach"]);
    assert_eq!(
        source.release_version_state().unwrap(),
        VersionState::Detached
    );
    run(root, &["checkout", "-q", "main"]);
    run(root, &["rm", "-q", VERSION_PATH]);
    run(root, &["commit", "-q", "-m", "drop label"]);
    assert_eq!(
        source.release_version_state().unwrap(),
        VersionState::Missing
    );
}

#[test]
fn failed_commit_restores_the_label_and_head() {
    let (tmp, source) = setup();
    let root = tmp.path();
    let hook = root.join(".git/hooks/pre-commit");
    fs::write(&hook, "#!/bin/sh\nexit 1\n").unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    let before = run(root, &["rev-parse", "HEAD"]);
    let error = source
        .commit_release_version("2026.11.19.1\n", "2026.11.20.1")
        .unwrap_err();
    assert!(error.to_string().contains("版號提交失敗"), "{error:#}");
    assert_eq!(run(root, &["rev-parse", "HEAD"]), before);
    assert_eq!(
        fs::read_to_string(root.join(VERSION_PATH)).unwrap(),
        "2026.11.19.1\n"
    );
    assert_eq!(run(root, &["status", "--porcelain"]), "");
}

#[test]
fn stale_original_is_rejected_without_a_commit() {
    let (tmp, source) = setup();
    let root = tmp.path();
    let before = run(root, &["rev-parse", "HEAD"]);
    assert!(source
        .commit_release_version("2026.11.18.1\n", "2026.11.20.1")
        .is_err());
    assert_eq!(run(root, &["rev-parse", "HEAD"]), before);
    assert_eq!(
        fs::read_to_string(root.join(VERSION_PATH)).unwrap(),
        "2026.11.19.1\n"
    );
}

#[test]
fn failed_commit_after_another_head_move_still_restores_the_label() {
    let (tmp, source) = setup();
    let root = tmp.path();
    let hook = root.join(".git/hooks/pre-commit");
    let script = "#!/bin/sh\nunset GIT_INDEX_FILE\nother=$(git commit-tree HEAD^{tree} -p HEAD -m other)\ngit update-ref HEAD \"$other\"\nexit 1\n";
    fs::write(&hook, script).unwrap();
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    let error = source
        .commit_release_version("2026.11.19.1\n", "2026.11.20.1")
        .unwrap_err();
    assert!(error.to_string().contains("已還原版號檔"), "{error:#}");
    assert_eq!(run(root, &["log", "-1", "--format=%s"]), "other");
    assert_eq!(
        fs::read_to_string(root.join(VERSION_PATH)).unwrap(),
        "2026.11.19.1\n"
    );
    assert_eq!(run(root, &["status", "--porcelain"]), "");
}

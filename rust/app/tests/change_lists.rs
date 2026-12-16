#![cfg(all(feature = "native-only", any(unix, windows)))]

use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

const FILE: &str = ".semctx/semantic/changes/change.demo.sem";
const ACTIVE: &str = ".semctx/working/active-change.sem";
const CUSTOM: &str = ".semctx/semantic/project/payment.sem";
const CHANGE: &str = "change change.demo\n  statement: Keep payment stable\n  status: active\n  preserves: invariant.one\n";

fn write(root: &Path, path: &str, body: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, body).unwrap();
}

fn run(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_semctx"))
        .current_dir(root)
        .arg("change")
        .args(args)
        .arg("--json")
        .output()
        .unwrap()
}

fn success(root: &Path, args: &[&str]) -> Value {
    let output = run(root, args);
    assert!(output.status.success(), "{args:?}: {output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

fn refused(root: &Path, args: &[&str]) {
    let output = run(root, args);
    assert!(!output.status.success(), "{args:?}: {output:?}");
    assert!(output.stdout.is_empty() && !output.stderr.is_empty());
}

#[test]
fn repeated_and_csv_lists_keep_first_seen_order_across_open_and_update() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let opened = success(
        root,
        &[
            "open",
            "demo",
            "--statement",
            "Keep payment stable",
            "--preserves",
            "invariant.one, invariant.two",
            "--preserves=invariant.three,invariant.one",
            "--serves",
            "goal.a",
            "--serves=goal.b",
            "--requires",
            "proof.a",
            "--requires=proof.b",
            "--unknown",
            "unknown.a",
            "--unknown=unknown.b",
            "--tag",
            "alpha,beta,alpha",
            "--tag=beta",
            "--link",
            "inv:first",
            "--link=inv:second,inv:first",
        ],
    );
    assert_eq!(
        opened["contract"]["preserves"],
        json!(["invariant.one", "invariant.two", "invariant.three"])
    );
    assert_eq!(opened["contract"]["tags"], json!(["alpha", "beta"]));
    assert_eq!(opened["contract"]["serves"], json!(["goal.a", "goal.b"]));
    assert_eq!(
        opened["contract"]["requiresEvidence"],
        json!(["proof.a", "proof.b"])
    );
    assert_eq!(
        opened["contract"]["openUnknowns"],
        json!(["unknown.a", "unknown.b"])
    );
    assert_eq!(
        opened["contract"]["repositoryLinks"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        fs::read(root.join(FILE)).unwrap(),
        fs::read(root.join(ACTIVE)).unwrap()
    );

    let updated = success(
        root,
        &[
            "update",
            "demo",
            "--preserves=invariant.three",
            "--preserves",
            "invariant.four,invariant.five",
            "--tag=gamma",
            "--tag",
            "delta,beta",
            "--link",
            "inv:second",
            "--link",
            "inv:third",
        ],
    );
    assert_eq!(
        updated["contract"]["tags"],
        json!(["alpha", "beta", "gamma", "delta"])
    );
    assert_eq!(
        updated["contract"]["preserves"],
        json!([
            "invariant.one",
            "invariant.two",
            "invariant.three",
            "invariant.four",
            "invariant.five"
        ])
    );
    let after = success(root, &["inspect", "demo"]);
    // The specialized writer canonically sorts persisted lists. Both
    // writers must preserve every returned value exactly once.
    for key in [
        "tags",
        "preserves",
        "serves",
        "requiresEvidence",
        "openUnknowns",
    ] {
        let mut expected = updated["contract"][key].as_array().unwrap().clone();
        if cfg!(any(
            all(windows, feature = "windows-mcp-change-update-proof"),
            all(unix, feature = "unix-change-update-proof")
        )) {
            expected.sort_by(|a, b| a.as_str().unwrap().cmp(b.as_str().unwrap()));
        }
        assert_eq!(after[key], json!(expected));
    }
    assert_eq!(after["repositoryLinks"][2]["ref"], "inv:third");
    assert_eq!(after["repositoryLinks"].as_array().unwrap().len(), 3);
    assert_eq!(
        fs::read(root.join(FILE)).unwrap(),
        fs::read(root.join(ACTIVE)).unwrap()
    );
}

#[test]
fn each_repeated_unknown_resolution_requires_its_own_proof() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(
        root,
        FILE,
        &format!("{CHANGE}  unknown: unknown.a\n  unknown: unknown.b\n"),
    );
    let before = fs::read(root.join(FILE)).unwrap();
    let args = [
        "update",
        "demo",
        "--resolve-unknown=unknown.a",
        "--resolve-unknown",
        "unknown.b",
    ];
    write(
        root,
        CUSTOM,
        "unknown unknown.b\n  statement: B\n  proved_by: proof.b\nevidence proof.b\n  statement: B test\n  status: tested\n",
    );
    let refused = run(root, &args);
    assert_eq!(refused.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("cannot resolve unknown \"unknown.a\"")
    );
    if !refused.stdout.is_empty() {
        assert_eq!(
            serde_json::from_slice::<Value>(&refused.stdout).unwrap(),
            json!({"unknownId":"unknown.a"})
        );
    }
    assert_eq!(fs::read(root.join(FILE)).unwrap(), before);
    write(
        root,
        ".semctx/semantic/extra.sem",
        "unknown unknown.a\n  statement: A\n  proved_by: proof.a\nevidence proof.a\n  statement: A test\n  status: tested\n",
    );
    success(root, &args);
    assert_eq!(
        success(root, &["inspect", "demo"])["openUnknowns"],
        json!([])
    );
}

#[test]
fn malformed_lists_and_repeated_scalars_never_write() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for args in [
        &["open", "demo", "--statement=A", "--statement=B"][..],
        &["open", "demo", "--tag", "--tag=kept"],
        &["open", "demo", "--preserves"],
        &[
            "open",
            "demo",
            "--tag=one",
            "--tag=two",
            "--statement=first\nchange change.other",
        ],
        &["open", "demo", "--tag=one", "--tag=two", "--root"],
        &["open", "demo", "--tag=one", "--tag=two", "--draft=maybe"],
        &[
            "open",
            "demo",
            "--tag=one",
            "--tag=two",
            "--provenance=invalid",
        ],
        &[
            "open",
            "demo",
            "--tag=one",
            "--tag=two",
            "--status=verified",
        ],
        &["open", "demo", "--tag=one", "--tag=two", "--unsupported"],
        &["open", "demo", "--tag=one", "--tag=two", "extra"],
        &["open", "demo", "--tag=alpha", "--tag= , "],
        &[
            "open",
            "demo",
            "--tag=alpha",
            "--tag=extra\nchange change.other",
        ],
        &["open", "demo", "--root=.", "--root=.", "--link=inv:a"],
        &["open", "demo", "--resolve-unknown=a", "--resolve-unknown=b"],
    ] {
        refused(root, args);
        assert!(!root.join(FILE).exists() && !root.join(ACTIVE).exists());
    }
    write(root, FILE, CHANGE);
    refused(
        root,
        &["update", "demo", "--status=draft", "--status=active"],
    );
    refused(root, &["close", "demo", "--superseded", "--superseded"]);
    assert_eq!(fs::read_to_string(root.join(FILE)).unwrap(), CHANGE);
}

#[test]
fn superseded_edits_only_the_original_status_and_clears_the_matching_pointer() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let source = format!("# User file\ngoal goal.a\n  statement: Before\n  status: declared\n\n{CHANGE}# Important\n\nchange change.other\n  statement: Other\n  status: active\n").replace('\n', "\r\n");
    write(root, CUSTOM, &source);
    write(root, ACTIVE, CHANGE);
    let response = success(root, &["close", "demo", "--superseded"]);
    assert_eq!(response["lifecycle"], "superseded");
    assert_eq!(
        fs::read_to_string(root.join(CUSTOM)).unwrap(),
        source.replacen("status: active", "status: superseded", 1)
    );
    assert!(!root.join(ACTIVE).exists() && !root.join(FILE).exists());
    assert_eq!(
        success(root, &["inspect", "demo"])["lifecycle"],
        "superseded"
    );
}

#[test]
fn update_then_close_keeps_neighboring_declarations_and_unrelated_pointer() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let prefix = "goal goal.a\n  statement: Before\n\n";
    let suffix =
        "\n# keep this comment\nchange change.other\n  statement: Other\n  status: active\n";
    write(root, CUSTOM, &format!("{prefix}{CHANGE}{suffix}"));
    let other = "change change.other\n  statement: Other\n  status: active\n";
    write(root, ACTIVE, other);
    success(root, &["update", "demo", "--tag=one", "--tag", "two"]);
    success(root, &["close", "demo", "--superseded"]);
    let source = fs::read_to_string(root.join(CUSTOM)).unwrap();
    assert!(source.starts_with(prefix) && source.ends_with(suffix));
    assert_eq!(source.matches("change change.demo").count(), 1);
    assert!(!root.join(FILE).exists());
    assert_eq!(fs::read_to_string(root.join(ACTIVE)).unwrap(), other);
    assert_eq!(
        success(root, &["inspect", "demo"])["tags"],
        json!(["one", "two"])
    );
}

#[test]
fn duplicate_or_divergent_change_sources_are_refused_without_writes() {
    for mode in ["same-document", "different-files", "divergent-pointer"] {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let other = CHANGE.replace("Keep payment stable", "Contradictory contract");
        write(root, FILE, CHANGE);
        match mode {
            "same-document" => write(root, FILE, &format!("{CHANGE}{other}")),
            "different-files" => write(root, CUSTOM, &other),
            _ => write(root, ACTIVE, &other),
        }
        let state = || [FILE, CUSTOM, ACTIVE].map(|p| fs::read(root.join(p)).ok());
        let before = state();
        refused(root, &["close", "demo", "--superseded"]);
        refused(root, &["update", "demo", "--tag=a", "--tag=b"]);
        refused(root, &["open", "demo", "--tag=c"]);
        assert_eq!(state(), before);
    }
}

#[test]
fn linked_change_directory_is_never_followed() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("repo");
    let foreign = tmp.path().join("foreign");
    fs::create_dir_all(root.join(".semctx")).unwrap();
    fs::create_dir_all(foreign.join("changes")).unwrap();
    let linked = root.join(".semctx").join("semantic");
    #[cfg(unix)]
    std::os::unix::fs::symlink(&foreign, &linked).unwrap();
    #[cfg(windows)]
    {
        let output = Command::new("cmd.exe")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(&linked)
            .arg(&foreign)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    }
    refused(&root, &["open", "demo", "--tag=a", "--tag=b"]);
    assert_eq!(fs::read_dir(foreign.join("changes")).unwrap().count(), 0);
    write(&foreign, "changes/change.demo.sem", CHANGE);
    refused(&root, &["update", "demo", "--tag=a", "--tag=b"]);
    refused(&root, &["close", "demo", "--superseded"]);
    assert_eq!(
        fs::read_to_string(foreign.join("changes/change.demo.sem")).unwrap(),
        CHANGE
    );
}

#[test]
fn closing_a_tracked_custom_declaration_preserves_the_git_index() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let git = |args: &[&str]| {
        let result = Command::new("git")
            .current_dir(root)
            .args([
                "-c",
                "user.name=Change Fixture",
                "-c",
                "user.email=change@example.invalid",
                "-c",
                "core.autocrlf=false",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(result.status.success(), "{args:?} {result:?}");
        String::from_utf8(result.stdout).unwrap()
    };
    git(&["init", "-q"]);
    let source = "# Keep\nchange change.demo\n  statement: Keep defaults\n  # comment\n  preserves: invariant.one";
    write(root, CUSTOM, source);
    git(&["add", "--", CUSTOM]);
    git(&["commit", "-qm", "Existing authored change"]);
    let index = git(&["ls-files", "--stage"]);
    for _ in 0..2 {
        success(root, &["close", "demo", "--superseded"]);
        assert_eq!(
            git(&["status", "--porcelain", "--untracked-files=all"]),
            format!(" M {CUSTOM}\n")
        );
        assert_eq!(git(&["ls-files", "--stage"]), index);
        assert_eq!(
            fs::read_to_string(root.join(CUSTOM)).unwrap(),
            source.replace("change.demo\n", "change.demo\n  status: superseded\n")
        );
    }
}

#[test]
fn an_unversioned_active_pointer_cannot_create_a_second_source_on_close() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write(root, ACTIVE, CHANGE);
    let output = run(root, &["close", "demo", "--superseded"]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("no versioned change contract"));
    assert_eq!(fs::read_to_string(root.join(ACTIVE)).unwrap(), CHANGE);
    assert!(!root.join(FILE).exists());
}

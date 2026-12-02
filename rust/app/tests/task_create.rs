use semctx_index_write::{IndexSnapshot, write_initial_index};
use serde_json::{Value, json};
use std::path::Path;
use std::process::{Command, Output};

fn run(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_semctx"))
        .current_dir(root)
        .args(["task", "create"])
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn matches_sql_invariant_prefixes_without_changing_task_identity() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let workspace = root.join(".semctx");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::write(workspace.join("config.json"), "{}").unwrap();
    let db = workspace.join("semctx.db");
    let data: IndexSnapshot = serde_json::from_value(json!({
        "graph": { "nodes": [
            {"id":"inv:account-unique", "kind":"invariant", "name":"account-unique", "tags":[],"evidence":[],"metadata":{}},
            {"id":"inv:account-spaced", "kind":"invariant", "name":"\u{FEFF} account-unique\u{00A0}", "tags":[],"evidence":[],"metadata":{}},
            {"id":"inv:book", "kind":"invariant", "name":"book", "tags":[],"evidence":[],"metadata":{}},
        ], "edges":[] },
        "evidence": [], "claims": [], "metadata": {}
    })).unwrap();
    write_initial_index(&db, &data).unwrap();

    let before = std::fs::read(&db).unwrap();
    let rejected = run(root, &["--json"]);
    assert_eq!(rejected.status.code(), Some(1), "{rejected:?}");
    assert!(rejected.stdout.is_empty());
    assert_eq!(std::fs::read(&db).unwrap(), before);

    let raw = "Fix notebook imports for accounts 🐙";
    let output = run(root, &["--json", "--text", raw, "--mode", "invalid"]);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let record: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(record["rawTask"], raw);
    assert_eq!(record["mode"], "bugfix");
    assert_eq!(record["hardInvariants"], json!(["account-unique"]));
    assert_eq!(record["hypotheses"], json!([]));
    assert_eq!(record["id"], "task:74981232");
    assert_eq!(output.stderr, b"WARN ignoring invalid --mode \"invalid\"\n");

    let override_mode = run(root, &["--json", "--text", raw, "--mode", "audit"]);
    assert_eq!(override_mode.status.code(), Some(0), "{override_mode:?}");
    let overridden: Value = serde_json::from_slice(&override_mode.stdout).unwrap();
    assert_eq!(overridden["id"], record["id"]);
    assert_eq!(overridden["mode"], "audit");

    let console = run(root, &["--text", raw, "--mode", "invalid"]);
    assert_eq!(console.status.code(), Some(0), "{console:?}");
    assert_eq!(
        String::from_utf8(console.stdout).unwrap(),
        "OK created task task:74981232 (mode=bugfix)\n\nResolved frame\n  capabilities   : none\n  invariants     : account-unique\n  bounded ctx    : none\n  hypotheses     : 0\n\nNext: semctx context prepare task:74981232\n"
    );
    assert_eq!(
        console.stderr,
        b"WARN ignoring invalid --mode \"invalid\"\n"
    );
}

#[test]
#[cfg(all(unix, feature = "native-only"))]
fn refuses_parent_traversal_through_a_link_before_writing() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let foreign = root.join("foreign");
    let workspace = foreign.join(".semctx");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::create_dir(foreign.join("nested")).unwrap();
    std::os::unix::fs::symlink(foreign.join("nested"), root.join("link")).unwrap();
    std::fs::write(workspace.join("config.json"), "{}").unwrap();
    let db = workspace.join("semctx.db");
    let data: IndexSnapshot = serde_json::from_value(json!({
        "graph": { "nodes": [{"id":"inv:account", "kind":"invariant", "name":"account", "tags":[],"evidence":[],"metadata":{}}], "edges":[] },
        "evidence": [], "claims": [], "metadata": {}
    })).unwrap();
    write_initial_index(&db, &data).unwrap();
    let before = std::fs::read(&db).unwrap();

    let refused = run(
        root,
        &["--json", "--root", "link/..", "--text", "Fix accounts"],
    );
    assert_eq!(refused.status.code(), Some(2), "{refused:?}");
    assert!(refused.stdout.is_empty());
    assert_eq!(std::fs::read(&db).unwrap(), before);
}

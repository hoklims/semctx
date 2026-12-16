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

// The distributed reader supports historical checkpoints with an empty
// configuration. The private compiler needs an explicit, replayable profile.
#[cfg(feature = "native-analysis-preview")]
fn assert_no_write(root: &Path, args: &[&str]) {
    let workspace = root.join(".semctx");
    let snapshot = || {
        std::fs::read_dir(&workspace)
            .unwrap()
            .map(|entry| {
                let path = entry.unwrap().path();
                (path.clone(), std::fs::read(path).unwrap())
            })
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    let before = snapshot();
    let refused = run(root, args);
    assert_eq!(refused.status.code(), Some(2), "{refused:?}");
    assert!(refused.stdout.is_empty());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("outside native preview scope"));
    assert_eq!(snapshot(), before);
}

#[cfg(feature = "native-analysis-preview")]
fn configure_preview(root: &Path) {
    std::fs::write(
        root.join(".semctx/config.json"),
        include_bytes!("../../../packages/core/src/config-defaults-v1.json"),
    )
    .unwrap();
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
    #[cfg(feature = "native-analysis-preview")]
    {
        assert_no_write(root, &["--json", "--text", raw]);
        configure_preview(root);
    }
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

    let task_path = root.join("task.md");
    let document = "\u{feff}Review accounts 🐙\r\n> Mode: Bugfix\r\n* Capability: checkout, checkout\r\nInvariant: manual\r\nRisk: charge duplication\r\nExpected: Unique, Stable\r\n";
    std::fs::write(&task_path, document).unwrap();
    let from_document = run(
        root,
        &["--json", "--from-file", "task.md", "--text", "wrong input"],
    );
    assert_eq!(from_document.status.code(), Some(0), "{from_document:?}");
    let document_frame: Value = serde_json::from_slice(&from_document.stdout).unwrap();
    assert!(
        document_frame["rawTask"]
            .as_str()
            .unwrap()
            .starts_with("Review accounts")
    );
    assert_eq!(document_frame["capabilities"], json!(["checkout"]));
    assert_eq!(
        document_frame["hardInvariants"],
        json!(["manual", "account-unique"])
    );
    assert_eq!(
        document_frame["expectedBehavior"],
        json!(["Unique", "Stable"])
    );
    assert_eq!(document_frame["mode"], "bugfix");
    assert_eq!(document_frame["hypotheses"].as_array().unwrap().len(), 2);

    std::fs::write(root.join("task.json"), r#"{"rawTask":"Review accounts","mode":"audit","softConstraints":["  preserve  ","  preserve  "],"capabilities":[" x ","x"]}"#).unwrap();
    let structured = run(
        root,
        &[
            "--json",
            "--from-file",
            "./task.json",
            "--mode",
            "performance",
        ],
    );
    assert_eq!(structured.status.code(), Some(0), "{structured:?}");
    let structured_frame: Value = serde_json::from_slice(&structured.stdout).unwrap();
    assert_eq!(structured_frame["mode"], "performance");
    assert_eq!(
        structured_frame["softConstraints"],
        json!(["  preserve  ", "  preserve  "])
    );
    assert_eq!(structured_frame["capabilities"], json!(["x"]));
    assert_eq!(
        structured_frame["hypotheses"][0]["statement"],
        "The change primarily affects the \"x\" capability."
    );

    std::fs::write(root.join("invalid.json"), "{}").unwrap();
    let before_invalid = std::fs::read(&db).unwrap();
    let invalid = run(root, &["--json", "--from-file", "invalid.json"]);
    assert_eq!(invalid.status.code(), Some(1), "{invalid:?}");
    assert_eq!(
        invalid.stderr,
        b"ERROR [INVALID_TASK_INPUT] task JSON failed schema validation\n"
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&invalid.stdout).unwrap(),
        json!({
            "issues": [{"code":"invalid_type","expected":"string","received":"undefined","path":["rawTask"],"message":"Required"}]
        })
    );
    assert_eq!(std::fs::read(&db).unwrap(), before_invalid);

    std::fs::write(root.join("truncated.json"), "{\"rawTask\":\n").unwrap();
    let truncated = run(root, &["--json", "--from-file", "truncated.json"]);
    assert_eq!(truncated.status.code(), Some(1), "{truncated:?}");
    assert_eq!(
        truncated.stderr,
        b"ERROR SyntaxError: JSON Parse error: Unexpected EOF\n"
    );
    assert!(truncated.stdout.is_empty());
    assert_eq!(std::fs::read(&db).unwrap(), before_invalid);

    let missing = run(
        root,
        &["--json", "--from-file", "unknown-directory/../absent"],
    );
    assert_eq!(missing.status.code(), Some(1), "{missing:?}");
    assert!(
        String::from_utf8_lossy(&missing.stderr)
            .starts_with("ERROR [IO_ERROR] cannot read task file ")
    );
    assert!(
        String::from_utf8_lossy(&missing.stdout)
            .contains("Error: ENOENT: no such file or directory")
    );
    assert_eq!(std::fs::read(&db).unwrap(), before_invalid);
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

#[test]
#[cfg(feature = "native-only")]
fn creates_from_checkpointed_code_graph_and_refuses_unknown_marker_graph() {
    use semctx_index_write::{capture_index_generation, replace_index_generation};

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let workspace = root.join(".semctx");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::write(workspace.join("config.json"), "{}").unwrap();
    let db = workspace.join("semctx.db");
    let mut raw = json!({
        "graph": { "nodes": [
            {"id":"inv:account-unique","kind":"invariant","name":"account-unique","tags":[],"evidence":[],"metadata":{}},
            {"id":"mod:src/service.py","kind":"module","name":"service","filePath":"src/service.py","tags":[],"evidence":[{
                "filePath":"src/service.py","sourceKind":"code","startLine":1,
            }],"metadata":{}},
            {"id":"sym:interface:src/service.ts:Account","kind":"interface","name":"Account","filePath":"src/service.ts",
                "exported":true, "tags":[],"evidence":[],"metadata":{}},
        ], "edges":[{"id":"edge:constrained_by:fixture","kind":"constrained_by",
            "from":"sym:interface:src/service.ts:Account","to":"inv:account-unique","evidence":[],"metadata":{}}] },
        "evidence":[{"id":"ev:code:src/service.py:1:0","filePath":"src/service.py","sourceKind":"code","startLine":1}],
        "claims":[{"id":"claim:contract:account","kind":"contract","statement":"Account interface",
            "subjectNodeIds":["sym:interface:src/service.ts:Account"],"evidenceIds":[],"authority":0.95,
            "freshness":0.9,"confidence":0.8,"verificationStatus":"statically_verified","tags":[]}],
        "metadata": {}
    });
    write_initial_index(&db, &serde_json::from_value(raw.clone()).unwrap()).unwrap();

    let args = ["--json", "--text", "Fix account consistency"];
    #[cfg(not(feature = "native-analysis-preview"))]
    {
        let accepted = run(root, &args);
        assert_eq!(accepted.status.code(), Some(0), "{accepted:?}");
        let frame: Value = serde_json::from_slice(&accepted.stdout).unwrap();
        assert_eq!(frame["mode"], "bugfix");
        assert_eq!(frame["hardInvariants"], json!(["account-unique"]));
        assert_eq!(frame["capabilities"], json!([]));
    }
    #[cfg(feature = "native-analysis-preview")]
    {
        // A manually inserted code graph lacks both a compiler capture and
        // a source binding. The staged CLI's positive case is in simple_v1.
        assert_no_write(root, &args);
        configure_preview(root);
        assert_no_write(root, &args);
    }

    raw["graph"]["nodes"][0]["kind"] = json!("capability");
    let generation = capture_index_generation(&db).unwrap();
    replace_index_generation(&db, &generation, &serde_json::from_value(raw).unwrap()).unwrap();
    let prior = std::fs::read(&db).unwrap();
    let refused = run(root, &["--json", "--text", "Fix account capability"]);
    assert_eq!(refused.status.code(), Some(2), "{refused:?}");
    assert!(refused.stdout.is_empty());
    assert_eq!(std::fs::read(&db).unwrap(), prior);
}

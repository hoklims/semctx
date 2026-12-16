use super::*;
use sha2::{Digest, Sha256};

const PATH: &str = "001.sql";
const BEFORE: &str = "CREATE TABLE bookings (id INTEGER, seats INTEGER);\n";
const AFTER: &str = "CREATE TABLE bookings (id INTEGER, seats INTEGER DEFAULT 0);\n";
const EDIT: &str = "edit.booking-seats";

fn command(binary: &Path, root: &Path, args: &[&str]) -> Output {
    Command::new(binary)
        .current_dir(root)
        .args(args)
        .args(["--json", "--root"])
        .arg(root)
        .output()
        .unwrap()
}

fn plan(binary: &Path, root: &Path, input: &Path) -> Value {
    let graph = command(binary, root, &["control", "graph"]);
    let evidence = format!(
        "manual-discovery:sha256:{:x}",
        Sha256::digest(&graph.stdout)
    );
    let graph = success(graph);
    let migration = graph["payload"]["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|node| node["sourceKind"] == "migration")
        .expect("the real index must expose the SQL migration");
    assert_eq!(migration["references"], json!([format!("{PATH}:1")]));
    let task = success(command(
        binary,
        root,
        &[
            "task",
            "create",
            "--text",
            "Correct the initial seat count.",
            "--mode",
            "bugfix",
        ],
    ));
    let request = json!({
        "explicitDiscoveries":[{
            "coordinateId":migration["id"], "repositoryPath":PATH,
            "evidenceId":evidence, "evidenceProvenance":"manual_discovery",
            "scope":{"kind":"file","path":PATH}
        }],
        "rollbackDescription":"Restore the committed source.",
        "semanticExpectations":[],
        "repositoryEditExpectations":[{
            "schemaVersion":1, "editId":EDIT, "kind":"modify", "required":true,
            "path":PATH, "coordinateIds":[migration["id"]],
            "expectedLiftedExpectationIds":[], "acceptanceEvidenceIds":[]
        }]
    });
    fs::write(input, serde_json::to_vec(&request).unwrap()).unwrap();
    let bundle = success(command(
        binary,
        root,
        &[
            "control",
            "plan-change",
            "change.booking-capacity",
            "--task-id",
            task["id"].as_str().unwrap(),
            "--input",
            input.to_str().unwrap(),
        ],
    ));
    assert_eq!(bundle["executionAuthority"], "none");
    assert_eq!(bundle["semanticChangeSet"]["profile"], "local_patch");
    let input_value = json!({"schemaVersion":1,"planningBundle":bundle});
    fs::write(input, serde_json::to_vec(&input_value).unwrap()).unwrap();
    input_value
}

#[track_caller]
fn reconcile(binary: &Path, root: &Path, input: &Path, expected: i32) -> Value {
    let database = root.join(".semctx/semctx.db");
    let bytes = fs::read(&database).unwrap();
    let request = fs::read(input).unwrap();
    let output = command(
        binary,
        root,
        &["control", "reconcile-diff", input.to_str().unwrap()],
    );
    let remote = if cfg!(any(
        all(windows, feature = "windows-reconcile-diff-preview"),
        all(unix, feature = "reconcile-diff-preview")
    )) {
        let value: Value = serde_json::from_slice(&request).unwrap();
        Some(mcp_call(
            binary,
            root,
            "semctx_control_reconcile_diff",
            json!({"input":value}),
        ))
    } else {
        None
    };
    assert!(
        fs::read(database).unwrap() == bytes,
        "reconciliation changed the database"
    );
    assert_eq!(fs::read(input).unwrap(), request);
    assert_eq!(
        output.status.code(),
        Some(expected),
        "SQL reconciliation: {output:?}, MCP {remote:?}"
    );
    if expected == 2 {
        assert!(output.stdout.is_empty());
        assert!(String::from_utf8_lossy(&output.stderr).contains("outside native preview scope"));
        if let Some(reply) = remote {
            assert_eq!(reply["isError"], true, "{reply}");
            let diagnostic: Value =
                serde_json::from_str(reply["content"][0]["text"].as_str().unwrap()).unwrap();
            assert_eq!(diagnostic["code"], "UNSUPPORTED");
        }
        return Value::Null;
    }
    assert!(output.stderr.is_empty(), "{output:?}");
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    if let Some(reply) = remote {
        assert_eq!(reply["structuredContent"], report, "{reply}");
        assert_eq!(
            reply["content"][0]["text"],
            String::from_utf8(output.stdout).unwrap().trim()
        );
    }
    report
}

#[test]
fn one_unstaged_sql_edit_requires_the_original_task_and_observed_hunk() {
    let (temp, _, binary) = repository();
    let root = temp.path().join("booking");
    let source = root.join(PATH);
    fs::create_dir_all(source.parent().unwrap()).unwrap();
    fs::write(&source, BEFORE).unwrap();
    initialize_git(&root);
    success(command(&binary, &root, &["init"]));
    success(command(&binary, &root, &["semantic", "init"]));
    let semantic = root.join(".semctx/semantic");
    fs::create_dir_all(semantic.join("changes")).unwrap();
    fs::write(
        semantic.join("capacity.sem"),
        concat!(
            "goal goal.booking-capacity\n  statement: Available seats must have a defined count.\n",
            "  status: declared\n  provenance: author\n  appliesAtLevel: 2\n"
        ),
    )
    .unwrap();
    fs::write(
        semantic.join("changes/change.booking-capacity.sem"),
        concat!(
            "change change.booking-capacity\n  statement: Correct the initial seat count.\n",
            "  status: draft\n  provenance: author\n"
        ),
    )
    .unwrap();
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-qm", "Initial booking schema"]);
    // Keep an LF worktree while exercising Git for Windows' conversion diagnostic.
    #[cfg(windows)]
    git(&root, &["config", "core.autocrlf", "true"]);
    assert_eq!(success(index(&binary, &root))["indexed"], true);
    assert_eq!(status(&binary, &root, false, 0)["verdict"], "FRESH");

    let input = temp.path().join("request.json");
    let request = plan(&binary, &root, &input);
    let bundle = &request["planningBundle"];
    let absent = reconcile(&binary, &root, &input, 3);
    assert_eq!(absent["terminalStatus"], "VIOLATED");
    assert_eq!(absent["reasonCodes"], json!(["MISSING_PLANNED_EDIT"]));

    fs::write(&source, AFTER).unwrap();
    let stale = status(&binary, &root, false, 3);
    assert_eq!(stale["verdict"], "STALE");
    assert_eq!(
        stale["reasons"],
        json!(["ANALYSIS_INPUT_MISMATCH", "WORKING_DIFF_MISMATCH"])
    );
    assert_eq!(stale["canRunHighRiskControl"], false);
    let patch = Command::new("git")
        .current_dir(&root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .args([
            "diff",
            "--binary",
            "--full-index",
            "--no-ext-diff",
            "--no-textconv",
            "HEAD",
            "--",
            ".",
        ])
        .output()
        .unwrap();
    assert!(patch.status.success());
    let hunks = semctx_observed_diff::observe_diff("repo:booking", &patch.stdout).unwrap();
    assert_eq!(hunks.len(), 1);
    let realized = reconcile(&binary, &root, &input, 0);
    assert_eq!(realized["terminalStatus"], "REALIZED");
    assert_eq!(
        realized["changeSetHash"],
        bundle["semanticChangeSet"]["changeSetHash"]
    );
    assert_eq!(
        realized["envelopeHash"],
        bundle["taskEnvelope"]["envelopeHash"]
    );
    assert_eq!(
        realized["baselineSealHash"],
        bundle["baseline"]["freshnessSealHash"]
    );
    assert_eq!(realized["observedCommit"], bundle["planningCommit"]);
    assert_eq!(realized["observedHunkIds"], json!([hunks[0].identity]));
    assert_eq!(
        realized["matchedPlannedEdits"],
        json!([{"editId":EDIT,"observedHunkIds":[hunks[0].identity]}])
    );
    assert_eq!(realized["observationAnalysis"]["completeness"], "complete");
    assert_eq!(fs::read_to_string(&source).unwrap(), AFTER);
    assert_eq!(
        status(&binary, &root, false, 3)["canRunHighRiskControl"],
        false
    );
    fs::write(&source, BEFORE).unwrap();
    assert_eq!(reconcile(&binary, &root, &input, 3), absent);

    fs::write(&source, AFTER).unwrap();
    #[cfg(windows)]
    {
        // A second dirty tracked file refuses reconciliation, and restoring both LF files
        // under core.autocrlf=true still proves the clean checkout against HEAD.
        let capacity = semantic.join("capacity.sem");
        let original_capacity = fs::read_to_string(&capacity).unwrap();
        fs::write(&capacity, format!("{original_capacity}\n")).unwrap();
        reconcile(&binary, &root, &input, 2);
        fs::write(&capacity, &original_capacity).unwrap();
        fs::write(&source, BEFORE).unwrap();
        assert_eq!(reconcile(&binary, &root, &input, 3), absent);
        // Converting a second file or restored SQL file to CRLF hides its diff under
        // core.autocrlf=true, so byte-level verification against HEAD must refuse.
        fs::write(&capacity, original_capacity.replace('\n', "\r\n")).unwrap();
        reconcile(&binary, &root, &input, 2);
        fs::write(&capacity, &original_capacity).unwrap();
        fs::write(&source, BEFORE.replace('\n', "\r\n")).unwrap();
        reconcile(&binary, &root, &input, 2);
        fs::write(&source, BEFORE).unwrap();
        assert_eq!(reconcile(&binary, &root, &input, 3), absent);

        // Git normalizes these bytes to the same patch. The checkout itself differs.
        fs::write(&source, AFTER.replace('\n', "\r\n")).unwrap();
        reconcile(&binary, &root, &input, 2);
        fs::write(&source, AFTER).unwrap();
        git(&root, &["add", PATH]);
        reconcile(&binary, &root, &input, 2);
        git(&root, &["restore", "--staged", "--", PATH]);
    }
    // A planning bundle cannot substitute for the stored task frame.
    let store = rusqlite::Connection::open(root.join(".semctx/semctx.db")).unwrap();
    assert_eq!(store.execute("DELETE FROM task_frames", []).unwrap(), 1);
    drop(store);
    reconcile(&binary, &root, &input, 2);
    assert_eq!(fs::read_to_string(&source).unwrap(), AFTER);
    assert!(!root.join(".semctx/verification-state.json").exists());
}

use super::*;

fn check(binary: &Path, root: &Path, exit: i32) -> Value {
    let output = Command::new(binary)
        .args(["semantic", "check", "--json", "--root"])
        .arg(root)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(exit), "{output:?}");
    assert!(output.stderr.is_empty(), "{output:?}");
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn semantic_check_reads_general_facts_without_the_typescript_indexer() {
    let (_temp, root, binary) = repository();
    success(index(&binary, &root));
    fs::remove_file(executable(
        binary.parent().unwrap(),
        "semctx-typescript-indexer",
    ))
    .unwrap();
    let database = root.join(".semctx/semctx.db");
    let before = fs::read(&database).unwrap();
    let report = check(&binary, &root, 0);
    assert_eq!(report["graphIndexed"], true);
    assert_eq!(report["ok"], true);
    assert_eq!(
        report["counts"],
        json!({"nodes":1,"changes":0,"errors":0,"warnings":0})
    );
    let isolated = Command::new(&binary)
        .args(["semantic", "check", "--json", "--root"])
        .arg(&root)
        .env("PATH", &root)
        .output()
        .unwrap();
    assert!(isolated.status.success(), "{isolated:?}");
    assert_eq!(
        serde_json::from_slice::<Value>(&isolated.stdout).unwrap(),
        report
    );
    let mcp = mcp_call(
        &binary,
        &root,
        "semctx_semantic_check",
        json!({"budgetMs":60000}),
    );
    assert_ne!(mcp["isError"], true, "{mcp}");
    assert_eq!(mcp["structuredContent"], report);
    assert_eq!(fs::read(database).unwrap(), before);
    assert!(!root.join(".semctx/verification-state.json").exists());
}

#[test]
fn semantic_check_renders_general_text_and_json_from_the_same_findings() {
    let (_temp, root, binary) = repository();
    success(index(&binary, &root));
    let run = || {
        Command::new(&binary)
            .args(["semantic", "check", "--root"])
            .arg(&root)
            .env("NO_COLOR", "1")
            .output()
            .unwrap()
    };
    let output = run();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.stdout),
        "\nsemantic check\n  nodes: 1  changes: 0  indexed: yes\n\nOK semantic model is consistent\n"
    );
    fs::write(root.join(".semctx/verification-state.json"), "{}").unwrap();
    let output = run();
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        String::from_utf8_lossy(&output.stderr),
        "ERROR semantic model has issues\n"
    );
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("error EVIDENCE_BASELINE_INVALID"), "{text}");
    assert!(text.ends_with("\n\n"), "{text}");
}

#[test]
fn semantic_check_reports_pointer_findings_without_overlaying_versioned_intent() {
    let (_temp, root, binary) = repository();
    success(index(&binary, &root));
    let versioned = root.join(".semctx/semantic/changes.sem");
    let change =
        "change change.fixture\n  statement: Keep the versioned statement\n  status: active\n";
    fs::write(&versioned, change).unwrap();
    let missing = check(&binary, &root, 0);
    assert_eq!(
        missing["lifecycleFindings"][0]["code"],
        "ACTIVE_CHANGE_POINTER_MISSING"
    );
    assert_eq!(
        missing["counts"],
        json!({"nodes":1,"changes":1,"errors":0,"warnings":1})
    );
    let working = root.join(".semctx/working");
    fs::create_dir(&working).unwrap();
    let pointer = working.join("active-change.sem");
    for (source, codes) in [
        (
            "malformed pointer\n",
            json!(["ACTIVE_CHANGE_POINTER_INVALID"]),
        ),
        (
            "change change.unknown\n  statement: Unknown\n",
            json!(["ACTIVE_CHANGE_POINTER_INVALID", "ACTIVE_CHANGE_OBSOLETE"]),
        ),
        (
            "change change.fixture\n  statement: Changed\n  status: active\n",
            json!(["ACTIVE_CHANGE_POINTER_MISMATCH"]),
        ),
    ] {
        fs::write(&pointer, source).unwrap();
        let report = check(&binary, &root, 1);
        assert_eq!(report["reasonCodes"], codes);
        assert_eq!(report["diagnostics"], json!([]));
        assert_eq!(report["counts"]["changes"], 1);
        assert_eq!(
            mcp_call(&binary, &root, "semctx_semantic_check", json!({}))["structuredContent"],
            report
        );
        assert_eq!(fs::read_to_string(&versioned).unwrap(), change);
    }
    fs::write(&pointer, change).unwrap();
    assert_eq!(check(&binary, &root, 0)["lifecycleFindings"], json!([]));
    fs::write(
        &versioned,
        change.replace("status: active", "status: verified"),
    )
    .unwrap();
    let closed = check(&binary, &root, 1);
    assert_eq!(closed["reasonCodes"], json!(["ACTIVE_CHANGE_OBSOLETE"]));
    assert_eq!(
        closed["lifecycleFindings"][0]["subjectIds"],
        json!(["change.fixture"])
    );
}

#[test]
fn semantic_check_keeps_partial_parser_results_duplicates_and_invalid_ids() {
    let (_temp, root, binary) = repository();
    success(index(&binary, &root));
    fs::write(
        root.join(".semctx/semantic/aaa.sem"),
        "goal goal.fixture.payments\n  statement: Replaced declaration\n  file: missing.ts\n",
    )
    .unwrap();
    fs::write(
        root.join(".semctx/semantic/zzz.sem"),
        concat!(
            "goal goal.fixture.payments\n  statement: Last declaration wins\n",
            "goal goal.BAD\n  statement: Invalid identifier\n",
            "nonsense\n",
        ),
    )
    .unwrap();
    let report = check(&binary, &root, 1);
    assert_eq!(
        report["reasonCodes"],
        json!([
            "SEMANTIC_DSL_INVALID",
            "DUPLICATE_SEMANTIC_ID",
            "INVALID_SEMANTIC_ID"
        ])
    );
    assert_eq!(report["duplicateIds"], json!(["goal.fixture.payments"]));
    assert_eq!(
        report["invalidIds"],
        json!([{"id":"goal.BAD","kind":"goal"}])
    );
    assert_eq!(report["staleLinks"], json!([]));
    assert_eq!(
        report["counts"],
        json!({"nodes":2,"changes":0,"errors":3,"warnings":0})
    );
    assert_eq!(report["diagnostics"][0]["file"], ".semctx/semantic/zzz.sem");
    assert_eq!(
        mcp_call(&binary, &root, "semctx_semantic_check", json!({}))["structuredContent"],
        report
    );
}

#[test]
fn semantic_check_resolves_scoped_legacy_and_ambiguous_symbols_with_bounded_candidates() {
    let (_temp, root, binary) = repository();
    let mut source = "export interface Payment { amount: number }\n".to_owned();
    for index in 0..10 {
        source.push_str(&format!(
            "export function Scope{index}() {{ function run() {{ return {index}; }} return run(); }}\n"
        ));
    }
    fs::write(root.join("src/payment.ts"), source).unwrap();
    success(index(&binary, &root));
    let database = root.join(".semctx/semctx.db");
    let before = fs::read(&database).unwrap();
    let model = root.join(".semctx/semantic/goals.sem");
    for (reference, code, candidates) in [
        ("sym:function:src/payment.ts:Scope0.run", None, 0),
        ("sym:interface:src/payment.ts:Payment:12", None, 0),
        (
            "sym:interface:src/payment.ts:Payment#1",
            Some("ambiguous"),
            1,
        ),
        (
            "sym:interface:src/payment.ts:Scope0.run",
            Some("role_removed"),
            1,
        ),
        ("sym:function:src/payment.ts:run", Some("ambiguous"), 8),
        ("sym:function:src/payment.ts:run:12", Some("ambiguous"), 8),
        (
            "sym:function:src/payment.ts:gone:12",
            Some("symbol_gone"),
            8,
        ),
        (
            "sym:function:src/other.ts:Scope0.run",
            Some("symbol_gone"),
            0,
        ),
        ("sym:malformed", Some("symbol_gone"), 0),
        ("claim:missing", Some("claim_absent"), 0),
        ("ev:missing", Some("evidence_absent"), 0),
        ("cap:missing", Some("node_absent"), 0),
    ] {
        fs::write(
            &model,
            format!("goal goal.fixture.payments\n  statement: Keep anchor\n  link: {reference}\n"),
        )
        .unwrap();
        let report = check(&binary, &root, i32::from(code.is_some()));
        let stale = report["staleLinks"].as_array().unwrap();
        if let Some(code) = code {
            assert_eq!(stale.len(), 1, "{reference}: {report}");
            assert_eq!(stale[0]["reasonCode"], code, "{reference}: {report}");
            let actual = stale[0]["candidates"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            assert_eq!(actual.len(), candidates, "{reference}: {report}");
            assert!(
                actual
                    .windows(2)
                    .all(|pair| pair[0].as_str().unwrap() < pair[1].as_str().unwrap())
            );
        } else {
            assert!(stale.is_empty(), "{reference}: {report}");
        }
        if reference.ends_with(":12") && code.is_none() {
            assert_eq!(
                report["reasonCodes"],
                json!(["DURABLE_ANCHOR_IS_TRANSIENT", "DEPRECATED_SYMBOL_ANCHOR"])
            );
            assert_eq!(report["counts"]["warnings"], 2);
            assert_eq!(
                report["anchorFindings"][1]["message"],
                format!(
                    "\"goal.fixture.payments\" resolves only through the deprecated line-bearing anchor {reference}; run 'semctx migrate anchors'"
                )
            );
        }
    }
    assert_eq!(fs::read(database).unwrap(), before);
}

#[test]
fn semantic_check_distinguishes_empty_store_and_technical_failures_without_effects() {
    let (_temp, root, binary) = repository();
    let database = root.join(".semctx/semctx.db");
    semctx_index_write::initialize_pristine_index(&database).unwrap();
    let report = check(&binary, &root, 0);
    assert_eq!(report["graphIndexed"], false);
    let pristine = fs::read(&database).unwrap();
    fs::write(&database, "private corrupt database").unwrap();
    let output = Command::new(&binary)
        .args(["semantic", "check", "--json", "--root"])
        .arg(&root)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("STORE_ERROR"));
    let result = mcp_call(&binary, &root, "semctx_semantic_check", json!({}));
    assert_eq!(result["isError"], true);
    assert!(result.get("structuredContent").is_none());
    assert_eq!(
        serde_json::from_str::<Value>(result["content"][0]["text"].as_str().unwrap()).unwrap(),
        json!({"code":"STORE_ERROR","error":"Repository state is unavailable"})
    );
    assert_eq!(fs::read(&database).unwrap(), b"private corrupt database");
    fs::write(&database, pristine).unwrap();
    fs::remove_file(root.join(".semctx/config.json")).unwrap();
    let result = mcp_call(&binary, &root, "semctx_semantic_check", json!({}));
    assert_eq!(result["isError"], true);
    assert_eq!(
        serde_json::from_str::<Value>(result["content"][0]["text"].as_str().unwrap()).unwrap()["code"],
        "CONFIG_NOT_FOUND"
    );
}

#[test]
fn semantic_check_reports_baseline_state_and_preserves_every_baseline() {
    let (_temp, root, binary) = repository();
    initialize_git(&root);
    fs::write(root.join(".gitignore"), ".semctx/\n").unwrap();
    git(&root, &["add", "src", ".gitignore"]);
    git(
        &root,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.test",
            "commit",
            "-qm",
            "Initial",
        ],
    );
    success(index(&binary, &root));
    let path = root.join(".semctx/verification-state.json");
    fs::write(&path, "{broken baseline").unwrap();
    assert_eq!(
        check(&binary, &root, 1)["reasonCodes"],
        json!(["EVIDENCE_BASELINE_INVALID"])
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), "{broken baseline");
    let mut baseline =
        semctx_verification_state_native::capture_verification_git_state(&root).unwrap();
    baseline["version"] = json!(3);
    baseline["verdict"] = json!("BLOCK");
    baseline["recordedAt"] = json!("2026-12-07T00:00:00.000Z");
    let bytes = baseline.to_string();
    fs::write(&path, &bytes).unwrap();
    assert_eq!(check(&binary, &root, 0)["lifecycleFindings"], json!([]));
    let without_git = Command::new(&binary)
        .args(["semantic", "check", "--json", "--root"])
        .arg(&root)
        .env("PATH", &root)
        .output()
        .unwrap();
    assert_eq!(without_git.status.code(), Some(1));
    let unavailable: Value = serde_json::from_slice(&without_git.stdout).unwrap();
    assert_eq!(
        unavailable["reasonCodes"],
        json!(["EVIDENCE_BASELINE_INVALID"])
    );
    fs::write(
        root.join("src/payment.ts"),
        "export interface Payment { amount: number; currency: string }\n",
    )
    .unwrap();
    let stale = check(&binary, &root, 1);
    assert_eq!(stale["reasonCodes"], json!(["EVIDENCE_BASELINE_STALE"]));
    assert_eq!(stale["counts"]["errors"], 1);
    assert_eq!(fs::read_to_string(&path).unwrap(), bytes);
    assert_eq!(
        mcp_call(&binary, &root, "semctx_semantic_check", json!({}))["structuredContent"],
        stale
    );
    for version in [1, 2] {
        let mut previous = json!({"version":version,"verdict":"WARN","recordedAt":"2026-12-07"});
        if version == 1 {
            previous["diffHash"] = json!(format!("sha256:{}", "a".repeat(64)));
        } else {
            previous["headCommit"] = baseline["headCommit"].clone();
            previous["workingStateHash"] = baseline["workingStateHash"].clone();
        }
        fs::write(&path, previous.to_string()).unwrap();
        let report = check(&binary, &root, 0);
        assert_eq!(
            report["reasonCodes"],
            json!(["EVIDENCE_BASELINE_SUPERSEDED"])
        );
        assert_eq!(report["counts"]["warnings"], 1);
        assert_eq!(fs::read_to_string(&path).unwrap(), previous.to_string());
    }
}

#[test]
fn semantic_check_aggregates_links_references_and_anchor_warnings_against_persisted_facts() {
    let (_temp, root, binary) = repository();
    success(index(&binary, &root));
    fs::remove_file(executable(
        binary.parent().unwrap(),
        "semctx-typescript-indexer",
    ))
    .unwrap();
    fs::write(
        root.join(".semctx/semantic/goals.sem"),
        concat!(
            "goal goal.fixture.payments\n  statement: Keep payment contracts\n",
            "  file: src/payment.ts\n  file: src/missing.ts\n",
            "  link: sym:interface:src/payment.ts:Payment\n  preserves: invariant.missing\n",
        ),
    )
    .unwrap();
    fs::write(
        root.join("src/payment.ts"),
        "export const changed = true;\n",
    )
    .unwrap();
    let database = root.join(".semctx/semctx.db");
    let before = fs::read(&database).unwrap();
    let report = check(&binary, &root, 1);
    assert_eq!(
        report["reasonCodes"],
        json!([
            "DANGLING_SEMANTIC_REFERENCE",
            "STALE_REPOSITORY_LINK",
            "DURABLE_ANCHOR_IS_TRANSIENT"
        ])
    );
    assert_eq!(
        report["staleLinks"],
        json!([{
            "ownerId":"goal.fixture.payments", "link":{"kind":"file","ref":"src/missing.ts"},
            "resolved":false, "reason":"no indexed file matches this path", "reasonCode":"path_absent"
        }])
    );
    assert_eq!(
        report["danglingReferences"],
        json!([{
            "ownerId":"goal.fixture.payments", "field":"preserves", "ref":"invariant.missing"
        }])
    );
    assert_eq!(
        report["counts"],
        json!({"nodes":1,"changes":0,"errors":2,"warnings":1})
    );
    assert_eq!(
        report["anchorFindings"][0]["code"],
        "DURABLE_ANCHOR_IS_TRANSIENT"
    );
    assert_eq!(
        report["anchorFindings"][0]["message"],
        "goal \"goal.fixture.payments\" anchors on a symbol coordinate (sym:interface:src/payment.ts:Payment); durable intent should anchor on inv:, cap: or contract:"
    );
    assert_eq!(
        mcp_call(&binary, &root, "semctx_semantic_check", json!({}))["structuredContent"],
        report
    );
    assert_eq!(fs::read(&database).unwrap(), before);
    fs::remove_file(database).unwrap();
    let unindexed = check(&binary, &root, 1);
    assert_eq!(unindexed["graphIndexed"], false);
    assert_eq!(unindexed["staleLinks"], json!([]));
    assert_eq!(unindexed["counts"]["errors"], 4);
}

#[test]
fn semantic_check_accepts_equivalent_numeric_baseline_versions_without_rewriting() {
    let (_temp, root, binary) = repository();
    initialize_git(&root);
    fs::write(root.join(".gitignore"), ".semctx/\n").unwrap();
    git(&root, &["add", "src", ".gitignore"]);
    git(
        &root,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.test",
            "commit",
            "-qm",
            "Initial",
        ],
    );
    let observed = semctx_verification_state_native::capture_verification_git_state(&root).unwrap();
    let path = root.join(".semctx/verification-state.json");
    for version in 1..=3 {
        let mut baseline = observed.clone();
        baseline["version"] = json!(version);
        baseline["verdict"] = json!("WARN");
        baseline["recordedAt"] = json!("2026-12-07T00:00:00.000Z");
        baseline["diffHash"] = json!(format!("sha256:{}", "a".repeat(64)));
        for representation in [
            format!("{version}"),
            format!("{version}.0"),
            format!("{version}e0"),
        ] {
            let bytes = baseline.to_string().replace(
                &format!("\"version\":{version}"),
                &format!("\"version\":{representation}"),
            );
            fs::write(&path, &bytes).unwrap();
            let report = check(&binary, &root, 0);
            assert_eq!(
                report["reasonCodes"],
                if version == 3 {
                    json!([])
                } else {
                    json!(["EVIDENCE_BASELINE_SUPERSEDED"])
                },
                "{bytes}"
            );
            assert_eq!(
                mcp_call(&binary, &root, "semctx_semantic_check", json!({}))["structuredContent"],
                report
            );
            assert_eq!(fs::read_to_string(&path).unwrap(), bytes);
        }
    }
}

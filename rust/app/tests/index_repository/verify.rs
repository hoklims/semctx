use super::{git, index, initialize_git, mcp_call, refuses, replace_index_with_edit, repository};
use serde_json::{Value, json};
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

#[path = "verify/launchers.rs"]
mod launchers;
#[cfg(feature = "native-analysis-preview")]
#[path = "verify/native_preview.rs"]
mod native_preview;

fn verify_cli(binary: &Path, root: &Path, args: &[&str]) -> Output {
    Command::new(binary)
        .current_dir(root)
        .arg("verify")
        .arg("diff")
        .arg("--root")
        .arg(root)
        .args(args)
        .output()
        .unwrap()
}

fn verify_json(binary: &Path, root: &Path, args: &[&str], expected_exit: i32) -> Value {
    let mut full_args = vec!["--json"];
    full_args.extend_from_slice(args);
    let output = verify_cli(binary, root, &full_args);
    assert_eq!(
        output.status.code(),
        Some(expected_exit),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

fn setup_git_ts_repo(
    service_ts: &str,
) -> (tempfile::TempDir, std::path::PathBuf, std::path::PathBuf) {
    let (temp, root, binary) = repository();
    fs::write(root.join(".gitignore"), ".semctx/\n").unwrap();
    fs::write(root.join("src/service.ts"), service_ts).unwrap();
    initialize_git(&root);
    git(&root, &["add", "."]);
    git(&root, &["commit", "-q", "-m", "initial"]);
    let indexed = index(&binary, &root);
    assert!(
        indexed.status.success(),
        "{}",
        String::from_utf8_lossy(&indexed.stderr)
    );
    (temp, root, binary)
}

fn git_head(root: &Path) -> String {
    let output = Command::new("git")
        .current_dir(root)
        .args(["rev-parse", "HEAD"])
        .output()
        .unwrap();
    assert!(output.status.success());
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

fn change_report(binary: &Path, root: &Path) -> (Value, i32) {
    // macOS may expose TMPDIR through /var. This fixture exercises an ordinary
    // repository, not the CLI's separate refusal of linked root components.
    let physical_root = semctx_index_publication::canonical_repository_path(root).unwrap();
    let output = Command::new(binary)
        .current_dir(&physical_root)
        .args(["change", "verify", "change.fixture", "--json", "--root"])
        .arg(&physical_root)
        .output()
        .unwrap();
    let report = serde_json::from_slice(&output.stdout)
        .unwrap_or_else(|error| panic!("{error}: {output:?}"));
    (report, output.status.code().unwrap())
}

#[test]
fn change_verify_binds_a_legacy_line_anchor_to_the_current_symbol() {
    let (_temp, root, binary) = setup_git_ts_repo("export interface Service { id: number }\n");
    fs::write(
        root.join(".semctx/semantic/check.sem"),
        "invariant invariant.service\n  statement: Keep service stable\n  tag: security\n  link: sym:interface:src/service.ts:Service:12\n\
         change change.fixture\n  statement: Update service\n  status: active\n  preserves: invariant.service\n",
    ).unwrap();
    super::success(index(&binary, &root));
    fs::write(
        root.join("src/service.ts"),
        "export interface Service { id: number; extra: string }\n",
    )
    .unwrap();
    let (report, exit) = change_report(&binary, &root);
    assert_eq!(report["underlying"]["verdict"], "WARN", "{report}");
    assert_eq!(
        report["preserved"][0]["footprint"],
        json!(["sym:interface:src/service.ts:Service"]),
        "{report}"
    );
    assert_eq!(report["preserved"][0]["state"], "unproven");
    assert_eq!(report["verdict"], "BLOCKED");
    assert_eq!(exit, 3);
}

#[test]
fn change_verify_uses_semantic_critical_tags_for_invariants_and_unknowns() {
    let (_temp, root, binary) = setup_git_ts_repo("export interface Service { id: number }\n");
    let config_file = root.join(".semctx/config.json");
    let mut config: Value = serde_json::from_slice(&fs::read(&config_file).unwrap()).unwrap();
    assert!(config.get("semantic").is_none());
    for (tags, tag, critical, warn_unproven) in [
        (None, "security", true, false),
        (None, "payments", false, true),
        (Some(json!(["payments"])), "payments", true, false),
        (Some(json!(["payments"])), "security", false, false),
        (Some(json!([])), "critical", false, false),
    ] {
        if let Some(tags) = tags {
            config["semantic"] = json!({
                "enabled": true, "criticalInvariantTags": tags, "openUnknownSeverity": "warn",
                "supersededDecisionSeverity": "warn", "requireProofForActiveChange": false,
            });
            fs::write(&config_file, config.to_string()).unwrap();
        }
        fs::write(
            root.join(".semctx/semantic/check.sem"),
            format!(
                "invariant invariant.service\n  statement: Keep service stable\n  tag: {tag}\n  link: sym:interface:src/service.ts:Service\n\
                 unknown unknown.service\n  statement: Confirm service behavior\n  tag: {tag}\n\
                 change change.fixture\n  statement: Update service\n  status: active\n  preserves: invariant.service\n  unknown: unknown.service\n"
            ),
        )
        .unwrap();
        super::success(index(&binary, &root));
        fs::write(
            root.join("src/service.ts"),
            "export interface Service { id: number; extra: string }\n",
        )
        .unwrap();
        let (report, exit) = change_report(&binary, &root);
        assert_eq!(report["underlying"]["verdict"], "WARN", "{report}");
        assert_eq!(report["preserved"][0]["state"], "unproven", "{report}");
        assert_eq!(report["preserved"][0]["critical"], critical, "{report}");
        assert_eq!(report["openUnknowns"][0]["critical"], critical, "{report}");
        let findings = report["findings"].as_array().unwrap();
        for kind in ["critical_invariant_unproven", "critical_open_unknown"] {
            assert_eq!(
                findings
                    .iter()
                    .any(|f| f["kind"] == kind && f["severity"] == "block"),
                critical,
                "{report}"
            );
        }
        assert_eq!(
            findings.iter().any(|f| f["kind"] == "invariant_unproven"),
            warn_unproven
        );
        assert_eq!(
            report["verdict"],
            if critical { "BLOCKED" } else { "PARTIAL" }
        );
        assert_eq!(exit, if critical { 3 } else { 0 });
        fs::write(
            root.join("src/service.ts"),
            "export interface Service { id: number }\n",
        )
        .unwrap();
    }
}

#[test]
fn change_verify_resolves_typed_links_only_in_the_contract_scope() {
    let (_temp, root, binary) = setup_git_ts_repo("export interface Service { id: number }\n");
    let snapshot = super::read_checkpointed_index_health_snapshot(&root).unwrap();
    let facts = super::decode_index_facts(snapshot).unwrap();
    let claim = facts["claims"][0]["id"].as_str().unwrap();
    let evidence = facts["evidence"][0]["id"].as_str().unwrap();
    for (path, stale) in [
        ("src/payment.ts", false),
        ("src/missing.ts", true),
        ("sym:interface:src/payment.ts:Payment", true),
    ] {
        fs::write(
            root.join(".semctx/semantic/check.sem"),
            format!(
                "goal goal.unrelated\n  statement: Unrelated\n  file: unrelated.ts\n\
                 goal goal.service\n  statement: Keep service stable\n  file: {path}\n\
                 change change.fixture\n  statement: Update service\n  serves: goal.service\n  link: file:src/service.ts\n  link: sym:interface:src/payment.ts:Payment:12\n  link: {claim}\n  link: {evidence}\n"
            ),
        )
        .unwrap();
        super::success(index(&binary, &root));
        let (report, exit) = change_report(&binary, &root);
        assert_eq!(report["underlying"]["verdict"], "PASS", "{report}");
        assert_eq!(
            report["verdict"],
            if stale { "STALE" } else { "VERIFIED" },
            "{report}"
        );
        assert_eq!(exit, if stale { 3 } else { 0 });
        assert_eq!(
            report["stale"].as_array().unwrap().len(),
            usize::from(stale)
        );
        if stale {
            assert_eq!(report["stale"][0]["refs"], json!(["goal.service", path]));
            assert!(
                report["stale"][0]["message"]
                    .as_str()
                    .unwrap()
                    .contains("no indexed file matches this path")
            );
        }
    }
}

#[test]
fn change_verify_expands_linked_invariants_only_along_incoming_constraints() {
    let (_temp, root, binary) = setup_git_ts_repo(concat!(
        "/**\n * @capability services\n * @invariant valid-id: Keep ids positive\n */\n",
        "export function service(): number { return 1; }\n",
    ));
    fs::write(
        root.join(".semctx/semantic/check.sem"),
        concat!(
            "invariant invariant.capability\n  statement: Keep services\n  link: cap:services\n",
            "invariant invariant.id\n  statement: Keep valid ids\n  link: inv:valid-id\n",
            "invariant invariant.symbol\n  statement: Keep service\n  link: sym:function:src/service.ts:service\n",
            "change change.fixture\n  statement: Update service\n  preserves: invariant.capability\n  preserves: invariant.id\n  preserves: invariant.symbol\n",
        ),
    )
    .unwrap();
    super::success(index(&binary, &root));
    let (report, exit) = change_report(&binary, &root);
    assert_eq!(report["verdict"], "VERIFIED", "{report}");
    assert_eq!(exit, 0);
    let symbol = "sym:function:src/service.ts:service";
    let preserved = &report["preserved"];
    assert_eq!(preserved[0]["footprint"], json!(["cap:services"]));
    assert_eq!(preserved[1]["footprint"], json!(["inv:valid-id", symbol]));
    assert_eq!(preserved[2]["footprint"], json!([symbol]));
}

#[test]
fn verify_diff_working_tree_and_staged_use_general_index_on_all_formats() {
    let base_src = "// original comment\nexport interface ServiceContract {\n  value: number;\n}\n";
    let (_temp, root, binary) = setup_git_ts_repo(base_src);
    let head = git_head(&root);

    fs::write(
        root.join("src/service.ts"),
        "// updated comment\nexport interface ServiceContract {\n  value: number;\n}\n",
    )
    .unwrap();
    let pass_report = verify_json(&binary, &root, &[], 0);
    assert_eq!(pass_report["verdict"], "PASS");
    assert_eq!(pass_report["head"], "HEAD");
    let _ = head;
    assert!(pass_report["base"].is_null());
    assert!(pass_report["mergeBase"].is_null());
    assert!(pass_report["range"].is_null());
    assert_eq!(pass_report["changedFiles"], json!(["src/service.ts"]));

    fs::write(
        root.join("src/service.ts"),
        "// updated comment\nexport interface ServiceContract {\n  value: number;\n  extra: string;\n}\n",
    )
    .unwrap();
    let warn_report = verify_json(&binary, &root, &[], 0);
    assert_eq!(warn_report["verdict"], "WARN");
    assert!(
        warn_report["findings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["rule"] == "contract_changed_without_test"
                && item["severity"] == "warn")
    );
    let strict_report = verify_json(&binary, &root, &["--strict"], 3);
    assert_eq!(strict_report["verdict"], "WARN");

    fs::write(
        root.join("src/other.ts"),
        "export function other(): number {\n  return 10;\n}\n",
    )
    .unwrap();
    git(&root, &["add", "src/service.ts"]);
    let staged_report = verify_json(&binary, &root, &["--staged"], 0);
    assert_eq!(staged_report["changedFiles"], json!(["src/service.ts"]));
    assert_eq!(staged_report["head"], "HEAD");
    let staged_text = verify_cli(&binary, &root, &["--staged"]);
    assert!(staged_text.status.success());
    let text_out = String::from_utf8_lossy(&staged_text.stdout);
    assert!(text_out.contains("staged changes"), "{text_out}");
    let github_out = verify_cli(&binary, &root, &["--staged", "--format", "github"]);
    assert!(github_out.status.success());
    assert!(String::from_utf8_lossy(&github_out.stdout).contains("::warning "));
}

#[test]
fn verify_diff_range_uses_new_coordinates_and_recovers_lost_security_guards() {
    let v1_src = concat!(
        "/** @tag security */\n",
        "export function verifyToken(token: string): boolean {\n",
        "  return token.length > 0;\n",
        "}\n",
        "\n",
        "export interface HelperContract {\n",
        "  flag: boolean;\n",
        "}\n",
    );
    let (_temp, root, binary) = setup_git_ts_repo(v1_src);
    let base_sha = git_head(&root);

    let v2_src = concat!(
        "// header line 1\n",
        "// header line 2\n",
        "// header line 3\n",
        "// header line 4\n",
        "export interface HelperContract {\n",
        "  flag: boolean;\n",
        "  updated: string;\n",
        "}\n",
    );
    fs::write(root.join("src/service.ts"), v2_src).unwrap();
    git(&root, &["add", "src/service.ts"]);
    git(
        &root,
        &["commit", "-q", "-m", "shift helper and drop guard"],
    );
    let reindexed = index(&binary, &root);
    assert!(reindexed.status.success());
    let head_sha = git_head(&root);

    let report = verify_json(&binary, &root, &["--base", &base_sha, "--head", "HEAD"], 3);
    assert_eq!(report["base"], base_sha);
    assert_eq!(report["head"], "HEAD");
    assert_eq!(report["mergeBase"], base_sha);
    assert_eq!(
        report["range"],
        format!("{}..{}", &base_sha[..12], &head_sha[..12])
    );
    assert_eq!(report["verdict"], "BLOCK");
    let findings = report["findings"].as_array().unwrap();
    assert!(
        findings
            .iter()
            .any(|item| item["rule"] == "contract_changed_without_test"),
        "expected New-coordinate contract finding for shifted helper: {report}"
    );
    assert!(
        findings.iter().any(
            |item| item["rule"] == "security_surface_without_verification"
                && item["severity"] == "block"
        ),
        "expected lost security guard from v1 verifyToken: {report}"
    );

    let missing_base = verify_cli(
        &binary,
        &root,
        &["--base", "refs/heads/does-not-exist", "--json"],
    );
    refuses(missing_base, "GIT_BASE_UNAVAILABLE");
}

#[test]
fn verify_diff_from_file_discloses_provenance_and_refuses_binary_patches() {
    let base_src = "export function service(): number {\n  return 1;\n}\n";
    let (_temp, root, binary) = setup_git_ts_repo(base_src);
    let patch_path = root.join("change.patch");
    fs::write(
        &patch_path,
        "--- a/src/service.ts\n+++ b/src/service.ts\n@@ -2 +2 @@\n-  return 1;\n+  return 2;\n",
    )
    .unwrap();

    let absent = verify_json(
        &binary,
        &root,
        &["--from-file", patch_path.to_str().unwrap()],
        3,
    );
    assert_eq!(absent["head"], "(from-file)");
    assert_eq!(absent["verdict"], "BLOCK");
    assert!(absent["findings"].as_array().unwrap().iter().any(|item| {
        item["rule"] == "index_binding_stale"
            && item["message"]
                .as_str()
                .unwrap()
                .contains("SOURCE_IDENTITY_ABSENT")
    }));

    let unproven = verify_json(
        &binary,
        &root,
        &[
            "--from-file",
            patch_path.to_str().unwrap(),
            "--head",
            "HEAD",
        ],
        3,
    );
    assert_eq!(unproven["head"], "HEAD");
    assert!(unproven["findings"].as_array().unwrap().iter().any(|item| {
        item["rule"] == "index_binding_stale"
            && item["message"]
                .as_str()
                .unwrap()
                .contains("SOURCE_IDENTITY_UNPROVEN")
    }));

    let binary_patch = root.join("binary.patch");
    fs::write(
        &binary_patch,
        "diff --git a/assets/icon.png b/assets/icon.png\nBinary files a/assets/icon.png and b/assets/icon.png differ\n",
    )
    .unwrap();
    refuses(
        verify_cli(
            &binary,
            &root,
            &["--from-file", binary_patch.to_str().unwrap(), "--json"],
        ),
        "INVALID_TASK_INPUT",
    );

    let rename_patch = root.join("rename.patch");
    fs::write(
        &rename_patch,
        "diff --git a/src/service.ts b/src/renamed.ts\nsimilarity index 100%\nrename from src/service.ts\nrename to src/renamed.ts\n",
    )
    .unwrap();
    let renamed = verify_json(
        &binary,
        &root,
        &["--from-file", rename_patch.to_str().unwrap()],
        3,
    );
    assert!(
        renamed["unknowns"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item.as_str().unwrap().contains("src/renamed.ts"))
    );
}

#[test]
fn verify_diff_binding_gate_distinguishes_admissible_dirty_and_stale_evidence_from_breaking_drift()
{
    let base_src = "export function service(): number {\n  return 1;\n}\n";
    let (_temp, root, binary) = setup_git_ts_repo(base_src);
    fs::write(
        root.join("src/service.ts"),
        "export function service(): number {\n  // dirty at index time\n  return 1;\n}\n",
    )
    .unwrap();
    let dirty_index = index(&binary, &root);
    assert!(dirty_index.status.success());

    let matched_dirty = verify_json(&binary, &root, &[], 0);
    assert_eq!(matched_dirty["verdict"], "PASS");

    fs::write(
        root.join("src/service.ts"),
        "export function service(): number {\n  // drifted after dirty index\n  return 1;\n}\n",
    )
    .unwrap();
    let report_dirty = verify_json(&binary, &root, &[], 0);
    assert_eq!(report_dirty["verdict"], "PASS");
    assert!(
        !report_dirty["findings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["rule"] == "index_binding_stale")
    );
    assert!(
        report_dirty["unknowns"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item
                .as_str()
                .unwrap()
                .contains("Could not confirm index binding"))
    );

    git(&root, &["add", "src/service.ts"]);
    git(&root, &["commit", "-q", "-m", "move head past index"]);
    fs::write(
        root.join("src/service.ts"),
        "export function service(): number {\n  // edit after head moved\n  return 1;\n}\n",
    )
    .unwrap();
    let report_stale = verify_json(&binary, &root, &[], 3);
    assert_eq!(report_stale["verdict"], "BLOCK");
    assert!(
        report_stale["findings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| {
                item["rule"] == "index_binding_stale"
                    && item["severity"] == "block"
                    && item["message"].as_str().unwrap().contains("HEAD_MISMATCH")
            })
    );
}

#[test]
fn verify_diff_discloses_unresolved_references_and_v2_health_preflight_and_writes_output() {
    let base_src = "export function service(): number {\n  return 1;\n}\n";
    let (_temp, root, binary) = setup_git_ts_repo(base_src);

    replace_index_with_edit(&root, |snapshot| {
        snapshot["metadata"]["plane_a_unresolved_reference_index_v1"] = json!(
            json!({
                "schemaVersion": 1,
                "references": [{
                    "from": "docs/arch.md#dec:missing",
                    "kind": "implements",
                    "missing": "target:absent"
                }]
            })
            .to_string()
        );
    });

    let report = verify_json(&binary, &root, &[], 3);
    assert_eq!(report["verdict"], "BLOCK");
    assert!(report["findings"].as_array().unwrap().iter().any(|item| {
        item["rule"] == "index_binding_stale"
            && item["message"]
                .as_str()
                .unwrap()
                .contains("UNRESOLVED_REFERENCE_")
    }));

    let mut cfg: Value =
        serde_json::from_str(&fs::read_to_string(root.join(".semctx/config.json")).unwrap())
            .unwrap();
    cfg["version"] = json!(2);
    cfg["selectionMode"] = json!("globs-v1");
    cfg["languages"] = json!({"typescript": "on", "python": "on", "markdown": "on", "sql": "off"});
    cfg["include"] = json!(["src/**/*.{ts,py}", "docs/**/*.md"]);
    cfg["docsDirs"] = json!(["docs"]);
    fs::write(
        root.join(".semctx/config.json"),
        serde_json::to_string_pretty(&cfg).unwrap(),
    )
    .unwrap();
    fs::create_dir_all(root.join("docs")).unwrap();
    fs::write(
        root.join("docs/arch.md"),
        "---\ntype: adr\nstatus: deprecated\ncontradicts: [docs/missing.md#sec]\n---\n# Architecture\n",
    )
    .unwrap();
    fs::write(root.join("src/job.py"), "def job():\n    return 1\n").unwrap();
    git(&root, &["add", "src/job.py", "docs/arch.md"]);
    git(&root, &["commit", "-q", "-m", "add python file"]);
    let reindexed = index(&binary, &root);
    assert!(reindexed.status.success());
    let unresolved_ok = verify_json(&binary, &root, &[], 0);
    assert!(
        unresolved_ok["unknowns"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| {
                item.as_str()
                    .is_some_and(|text| {
                        text.contains(
                            "Authored references name targets this repository does not contain: doc:docs/arch.md -(contradicts)-> doc:docs/missing.md#sec.",
                        )
                    })
            }),
        "expected unresolved references disclosure in unknowns: {unresolved_ok}"
    );

    fs::write(root.join("src/job.py"), "def job():\n    return 2\n").unwrap();
    let py_stale_block = verify_json(&binary, &root, &[], 3);
    assert!(
        py_stale_block["findings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["rule"] == "analysis_scope_incomplete" && item["severity"] == "block"),
        "expected v2 analysis_scope_incomplete block when unindexed edit drifts: {py_stale_block}"
    );
    let dirty_reindexed = index(&binary, &root);
    assert!(dirty_reindexed.status.success());
    let py_report = verify_json(&binary, &root, &[], 0);
    assert_eq!(py_report["verdict"], "WARN");
    assert!(
        py_report["findings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["rule"] == "analysis_scope_incomplete" && item["severity"] == "warn"),
        "expected v2 analysis_scope_incomplete warn for Python partial coverage: {py_report}"
    );

    let out_file = root.join(".semctx/reports/verify.json");
    let output = verify_cli(
        &binary,
        &root,
        &[
            "--format",
            "json",
            "--output",
            ".semctx/reports/verify.json",
        ],
    );
    assert!(output.status.success());
    let written: Value = serde_json::from_slice(&fs::read(&out_file).unwrap()).unwrap();
    assert_eq!(written["changedFiles"], json!(["src/job.py"]));

    refuses(
        verify_cli(&binary, &root, &["--output", ".git/config", "--json"]),
        "INVALID_TASK_INPUT",
    );

    replace_index_with_edit(&root, |snapshot| {
        snapshot["metadata"]
            .as_object_mut()
            .unwrap()
            .remove("control_index_snapshot_v1");
    });
    let unsealed = verify_json(&binary, &root, &[], 3);
    assert!(unsealed["findings"].as_array().unwrap().iter().any(|item| {
        item["rule"] == "index_binding_stale"
            && item["message"]
                .as_str()
                .unwrap()
                .contains("INDEX_SNAPSHOT_MISSING")
    }));
}

#[test]
fn mcp_semctx_verify_change_supports_working_tree_and_git_diff_and_readiness_errors() {
    let base_src = "export interface ServiceContract {\n  x: number;\n}\n";
    let (_temp, root, binary) = setup_git_ts_repo(base_src);

    fs::write(
        root.join("src/service.ts"),
        "export interface ServiceContract {\n  x: number;\n  y: number;\n}\n",
    )
    .unwrap();
    let wt_res = mcp_call(&binary, &root, "semctx_verify_change", json!({}));
    assert_ne!(wt_res["isError"], true, "{wt_res}");
    let wt_body: Value =
        serde_json::from_str(wt_res["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(wt_body["verdict"], "WARN");
    assert_eq!(wt_body["changedFiles"], json!(["src/service.ts"]));

    let diff_res = mcp_call(
        &binary,
        &root,
        "semctx_verify_change",
        json!({
            "gitDiff": "--- a/src/service.ts\n+++ b/src/service.ts\n@@ -2 +2 @@\n-  return x;\n+  return x + 1;\n"
        }),
    );
    assert_ne!(diff_res["isError"], true, "{diff_res}");
    let diff_body: Value =
        serde_json::from_str(diff_res["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(diff_body["verdict"], "BLOCK");
    assert_eq!(diff_body["head"], "(provided)");
    assert!(
        diff_body["findings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| {
                item["rule"] == "index_binding_stale"
                    && item["message"]
                        .as_str()
                        .unwrap()
                        .contains("SOURCE_IDENTITY_ABSENT")
            })
    );

    let bad_diff = mcp_call(
        &binary,
        &root,
        "semctx_verify_change",
        json!({
            "gitDiff": "diff --git a/bin.dat b/bin.dat\nBinary files a/bin.dat and b/bin.dat differ\n"
        }),
    );
    assert_eq!(bad_diff["isError"], true);
    let bad_err: Value =
        serde_json::from_str(bad_diff["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(bad_err["code"], "INVALID_TASK_INPUT");

    fs::remove_file(root.join(".semctx/semctx.db")).unwrap();
    let missing_db = mcp_call(&binary, &root, "semctx_verify_change", json!({}));
    assert_eq!(missing_db["isError"], true);
    let db_err: Value =
        serde_json::from_str(missing_db["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(db_err["code"], "REPO_NOT_INDEXED");
}

#[test]
fn verify_diff_record_publishes_v3_baseline_and_refuses_untracked_inputs() {
    let base_src = "// comment\nexport interface Contract {\n  id: number;\n}\n";
    let (_temp, root, binary) = setup_git_ts_repo(base_src);

    let baseline_path = root.join(".semctx/verification-state.json");
    assert!(!baseline_path.exists());

    fs::write(
        root.join("src/service.ts"),
        "// updated comment\nexport interface Contract {\n  id: number;\n}\n",
    )
    .unwrap();
    let recorded = verify_json(&binary, &root, &["--record"], 0);
    assert_eq!(recorded["verdict"], "PASS");
    assert!(baseline_path.exists());
    let prior_bytes = fs::read(&baseline_path).unwrap();
    let state: Value = serde_json::from_slice(&prior_bytes).unwrap();
    assert_eq!(state["version"], 3);
    assert_eq!(state["verdict"], "PASS");
    assert_eq!(state["headCommit"], git_head(&root));

    fs::write(root.join("src/untracked.ts"), "export const extra = 1;\n").unwrap();
    refuses(
        verify_cli(&binary, &root, &["--record", "--json"]),
        "INVALID_TASK_INPUT",
    );
    assert_eq!(fs::read(&baseline_path).unwrap(), prior_bytes);

    git(&root, &["add", "-N", "src/untracked.ts"]);
    refuses(
        verify_cli(&binary, &root, &["--record", "--json"]),
        "INVALID_TASK_INPUT",
    );
    assert_eq!(fs::read(&baseline_path).unwrap(), prior_bytes);

    git(&root, &["reset", "HEAD", "--", "src/untracked.ts"]);
    fs::remove_file(root.join("src/untracked.ts")).unwrap();
    git(
        &root,
        &["update-index", "--skip-worktree", "src/service.ts"],
    );
    refuses(
        verify_cli(&binary, &root, &["--record", "--json"]),
        "INVALID_TASK_INPUT",
    );
    assert_eq!(fs::read(&baseline_path).unwrap(), prior_bytes);
    git(
        &root,
        &["update-index", "--no-skip-worktree", "src/service.ts"],
    );
}

#[test]
fn verify_diff_qualified_static_v1_produces_strict_analysis_admission() {
    let base_src = "export interface QualifiedContract {\n  amount: number;\n}\n";
    let (_temp, root, binary) = setup_git_ts_repo(base_src);
    let base_sha = git_head(&root);

    let mut cfg: Value =
        serde_json::from_str(&fs::read_to_string(root.join(".semctx/config.json")).unwrap())
            .unwrap();
    cfg["version"] = json!(2);
    cfg["selectionMode"] = json!("qualified-static-v1");
    cfg["analysisProfile"] = json!("public-monorepo-static-v1");
    cfg["include"] = json!(["src/**/*"]);
    cfg["languages"] = json!({"typescript": "on", "javascript": "on"});
    fs::write(
        root.join(".semctx/config.json"),
        serde_json::to_string_pretty(&cfg).unwrap(),
    )
    .unwrap();

    fs::write(
        root.join("src/service.ts"),
        "export interface QualifiedContract {\n  amount: number;\n  currency: string;\n}\n",
    )
    .unwrap();
    git(&root, &["add", "."]);
    git(&root, &["commit", "-q", "-m", "qualified contract update"]);
    let reindexed = index(&binary, &root);
    assert!(reindexed.status.success());

    let report = verify_json(&binary, &root, &["--base", &base_sha, "--head", "HEAD"], 0);
    assert_eq!(report["verdict"], "WARN");
    assert_eq!(report["analysisAdmission"]["schemaVersion"], 1);
    assert_eq!(
        report["analysisAdmission"]["profile"],
        "public-monorepo-static-v1"
    );
    assert_eq!(report["analysisAdmission"]["status"], "admitted");
    assert_eq!(
        report["analysisAdmission"]["changeCoverage"]["analyzed"],
        json!(["src/service.ts"])
    );
    assert_eq!(
        report["analysisAdmission"]["proofObligations"]
            .as_array()
            .unwrap()
            .len(),
        4
    );

    let patch_path = root.join("qual.patch");
    fs::write(
        &patch_path,
        "--- a/src/service.ts\n+++ b/src/service.ts\n@@ -2 +2 @@\n-  amount: number;\n+  amount: string;\n",
    )
    .unwrap();
    let rejected = verify_json(
        &binary,
        &root,
        &["--from-file", patch_path.to_str().unwrap()],
        3,
    );
    assert_eq!(rejected["verdict"], "BLOCK");
    assert_eq!(rejected["analysisAdmission"]["status"], "rejected");
}

#[test]
fn verify_diff_range_uses_current_test_coverage_per_guarded_symbol() {
    let source = "/** @tag security */\nexport function amount() { return 1; }\n";
    let (_temp, root, binary) = setup_git_ts_repo(source);
    fs::write(root.join("src/other.ts"), source.replace("amount", "other")).unwrap();
    git(&root, &["add", "src"]);
    git(&root, &["commit", "-qm", "two security markers"]);
    let base = git_head(&root);
    for name in ["service", "other"] {
        let function = if name == "service" { "amount" } else { "other" };
        fs::write(
            root.join(format!("src/{name}.ts")),
            format!("export function {function}() {{ return 2; }}\n"),
        )
        .unwrap();
    }
    fs::create_dir(root.join("test")).unwrap();
    for (name, symbol, expected) in [("service", "amount", 3), ("other", "other", 0)] {
        let test = format!(
            "import {{ {symbol} }} from '../src/{name}';\nif ({symbol}() !== 2) throw Error();\n"
        );
        fs::write(root.join(format!("test/{name}.test.ts")), test).unwrap();
        git(&root, &["add", "src", "test"]);
        git(&root, &["commit", "-qm", "cover one more symbol"]);
        assert!(index(&binary, &root).status.success());
        let report = verify_json(
            &binary,
            &root,
            &["--base", &base, "--head", "HEAD"],
            expected,
        );
        if expected == 3 {
            let findings = report["findings"].as_array().unwrap();
            assert_eq!(findings.len(), 1, "{report}");
            let finding = &findings[0];
            assert_eq!(finding["rule"], "security_surface_without_verification");
            assert_eq!(
                finding["nodeIds"],
                json!(["sym:function:src/other.ts:other"]),
                "{report}"
            );
            assert_eq!(finding["locations"].as_array().unwrap().len(), 1);
            assert_eq!(finding["locations"][0]["file"], "src/other.ts");
            assert!(!finding["message"].as_str().unwrap().contains("amount"));
        } else {
            assert_eq!(report["verdict"], "PASS", "{report}");
            assert_eq!(report["findings"], json!([]));
        }
    }
}

#[test]
fn verify_diff_range_does_not_duplicate_a_retained_guard_after_git_mv() {
    let source = "/** @tag security */\nexport function amount(n: number) {\n  const floor = 0;\n  return Math.max(n, floor);\n}\n";
    let (_temp, root, binary) = setup_git_ts_repo(source);
    git(&root, &["mv", "src/service.ts", "src/moved.ts"]);
    fs::write(
        root.join("src/moved.ts"),
        source.replace("floor = 0", "floor = 1"),
    )
    .unwrap();
    git(&root, &["commit", "-qam", "move and edit"]);
    assert!(index(&binary, &root).status.success());
    let report = verify_json(&binary, &root, &["--base", "HEAD^", "--head", "HEAD"], 3);
    assert_eq!(report["findings"].as_array().unwrap().len(), 1, "{report}");
    assert_eq!(
        report["findings"][0]["nodeIds"],
        json!(["sym:function:src/moved.ts:amount"])
    );
    assert_eq!(report["changedSymbols"].as_array().unwrap().len(), 1);
}

fn configure_ts_globs(root: &Path) {
    let config_file = root.join(".semctx/config.json");
    let mut config: Value = serde_json::from_slice(&fs::read(&config_file).unwrap()).unwrap();
    config["version"] = json!(2);
    config["selectionMode"] = json!("globs-v1");
    config["languages"] = json!({"typescript": "on"});
    config["include"] = json!(["**/*.ts"]);
    config["exclude"] = json!([]);
    fs::write(config_file, config.to_string()).unwrap();
}

#[test]
fn verify_diff_large_archive_refuses_unavailable_compiler_inputs() {
    let (_temp, root, binary) = setup_git_ts_repo("export const amount = 1;\n");
    configure_ts_globs(&root);
    let large = format!("{{}}{}", " ".repeat(20 * 1024));
    fs::write(root.join("runtime.json"), large).unwrap();
    fs::File::create(root.join("archive.zip"))
        .unwrap()
        .set_len(16 * 1024 * 1024 + 1)
        .unwrap();
    git(&root, &["add", "-f", "archive.zip", "runtime.json"]);
    for (tsconfig, source) in [
        (
            "{\"extends\":\"./runtime.json\"}",
            "export const amount = 2;\n",
        ),
        (
            "{}",
            "/// <reference path=\"../runtime.json\" />\nexport const amount = 3;\n",
        ),
    ] {
        fs::write(root.join("tsconfig.json"), tsconfig).unwrap();
        fs::write(root.join("src/service.ts"), source).unwrap();
        git(&root, &["add", "tsconfig.json", "src/service.ts"]);
        git(
            &root,
            &["commit", "-qm", "reference an excluded asset from the base"],
        );
        let base = git_head(&root);
        fs::write(root.join("src/service.ts"), "export const amount = 4;\n").unwrap();
        git(&root, &["commit", "-qam", "edit service"]);
        super::success(index(&binary, &root));
        let output = verify_cli(
            &binary,
            &root,
            &["--base", &base, "--head", "HEAD", "--json"],
        );
        let error = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert!(
            error.contains("GIT_ERROR") && error.contains("runtime.json"),
            "{error}"
        );
    }
}

#[test]
fn verify_diff_large_archive_refuses_json_module_reads_outside_selection() {
    let (_temp, root, binary) = setup_git_ts_repo("export const amount = 1;\n");
    configure_ts_globs(&root);
    fs::write(
        root.join("runtime.json"),
        format!("{{\"amount\":1}}{}", " ".repeat(20 * 1024)),
    )
    .unwrap();
    fs::File::create(root.join("archive.zip"))
        .unwrap()
        .set_len(16 * 1024 * 1024 + 1)
        .unwrap();
    git(&root, &["add", "-f", "archive.zip", "runtime.json"]);
    for (source, dependency, config) in [
        (
            "import data from '../runtime.json'; export const amount = data.amount;\n",
            "",
            "{}",
        ),
        (
            "import {data} from './dependency.js'; export const amount = data.amount;\n",
            "export {default as data} from /* retained but outside selection */ '../runtime.json';\n",
            "{}",
        ),
        (
            "import data from '@runtime'; export const amount = data.amount;\n",
            "",
            r#"{"compilerOptions":{"paths":{"@runtime":["./runtime.json"]}}}"#,
        ),
        (
            "import data from '@data/time.json'; export const amount = data.amount;\n",
            "",
            r#"{"compilerOptions":{"paths":{"@data/*":["./run*"]}}}"#,
        ),
    ] {
        fs::write(root.join("src/service.ts"), source).unwrap();
        fs::write(root.join("src/dependency.js"), dependency).unwrap();
        fs::write(root.join("tsconfig.json"), config).unwrap();
        git(
            &root,
            &[
                "add",
                "src/service.ts",
                "src/dependency.js",
                "tsconfig.json",
            ],
        );
        git(&root, &["commit", "-qm", "import the excluded JSON module"]);
        let base = git_head(&root);
        fs::write(root.join("src/service.ts"), "export const amount = 4;\n").unwrap();
        git(&root, &["commit", "-qam", "edit service"]);
        super::success(index(&binary, &root));
        let output = verify_cli(
            &binary,
            &root,
            &["--base", &base, "--head", "HEAD", "--json"],
        );
        let error = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(1), "{source}: {output:?}");
        assert!(
            error.contains("GIT_ERROR") && error.contains("runtime.json"),
            "{error}"
        );
    }
}

#[test]
fn verify_diff_large_archive_preserves_a_removed_invariant() {
    let body = "export function amount(n: number) { return Math.max(n, 0); }\n";
    let (_temp, root, binary) = setup_git_ts_repo(&format!(
        "/** @invariant limit: keep amounts positive */\n{body}"
    ));
    configure_ts_globs(&root);
    // Four tracked copies of one compressible blob exhaust the complete
    // stream budget without any individual blob exceeding its own limit.
    for n in 0..4 {
        let name = format!("archive-{n}.zip");
        fs::File::create(root.join(&name))
            .unwrap()
            .set_len(16 * 1024 * 1024)
            .unwrap();
        git(&root, &["add", "-f", &name]);
    }
    git(&root, &["commit", "-qm", "add release archive"]);
    let base = git_head(&root);
    fs::write(root.join("src/service.ts"), body).unwrap();
    git(&root, &["commit", "-qam", "remove the invariant"]);
    super::success(index(&binary, &root));
    let report = verify_json(&binary, &root, &["--base", &base, "--head", "HEAD"], 3);
    assert_eq!(report["verdict"], "BLOCK", "{report}");
    assert!(
        report["findings"]
            .as_array()
            .unwrap()
            .iter()
            .any(
                |finding| finding["rule"] == "invariant_touched_without_test"
                    && finding["message"]
                        .as_str()
                        .unwrap()
                        .contains("base guard removed")
            ),
        "{report}"
    );
}

#[test]
fn verify_diff_range_recovers_a_removed_marker_without_body_changes() {
    let source = "/** @invariant limit: keep amounts positive */\nexport function amount(n: number) { return Math.max(n, 0); }\n";
    let (_temp, root, binary) = setup_git_ts_repo(source);
    let base = git_head(&root);
    for (marker, exit) in [
        ("/** @invariant limit: use a floor */\n", 0),
        ("/** @invariant replacement: use a floor */\n", 3),
        ("", 3),
    ] {
        let body = source.split_once('\n').unwrap().1;
        fs::write(root.join("src/service.ts"), format!("{marker}{body}")).unwrap();
        git(&root, &["commit", "-qam", "change only the marker"]);
        assert!(index(&binary, &root).status.success());
        let report = verify_json(&binary, &root, &["--base", &base, "--head", "HEAD"], exit);
        if exit == 0 {
            assert_eq!(report["verdict"], "PASS", "{report}");
        } else {
            assert_eq!(report["verdict"], "BLOCK", "{report}");
            assert_eq!(
                report["findings"][0]["rule"],
                "invariant_touched_without_test"
            );
            assert_eq!(report["changedSymbols"][0]["name"], "amount");
            let unknowns = report["unknowns"].to_string();
            assert!(unknowns.contains("[limit]"), "{report}");
            assert!(!unknowns.contains("[replacement]"), "{report}");
        }
    }
}

#[test]
fn verify_diff_range_recovers_contracts_on_a_pure_rename() {
    let (_temp, root, binary) = setup_git_ts_repo("export interface Order { amount: number }\n");
    git(&root, &["mv", "src/service.ts", "src/moved.ts"]);
    git(&root, &["commit", "-qm", "rename the public module"]);
    assert!(index(&binary, &root).status.success());
    let report = verify_json(&binary, &root, &["--base", "HEAD^", "--head", "HEAD"], 0);
    assert_eq!(report["verdict"], "WARN", "{report}");
    assert_eq!(
        report["findings"][0]["nodeIds"],
        json!(["sym:interface:src/service.ts:Order"])
    );
}

#[test]
fn verify_diff_range_uses_only_base_file_locations_for_deleted_guards() {
    let source = "/** @invariant limit: keep amounts positive */\nexport function amount(n: number) { return Math.max(n, 0); }\n";
    let (_temp, root, binary) = setup_git_ts_repo(source);
    git(&root, &["rm", "-q", "src/service.ts"]);
    git(&root, &["commit", "-qm", "remove guarded file"]);
    assert!(index(&binary, &root).status.success());
    let report = verify_json(&binary, &root, &["--base", "HEAD^", "--head", "HEAD"], 3);
    let lost = &report["findings"][0];
    assert_eq!(
        lost["locations"],
        json!([{"file":"src/service.ts"}]),
        "{report}"
    );
    assert!(lost["message"].as_str().unwrap().contains("base"));
    assert_eq!(report["changedSymbols"], json!([]));
    assert!(
        report["unknowns"]
            .as_array()
            .unwrap()
            .iter()
            .any(|message| message.as_str().unwrap().contains("[limit]")),
        "{report}"
    );
}

#[test]
fn verify_diff_range_separates_a_moved_contract_from_a_retained_invariant() {
    let source = "/** @invariant limit: keep amounts positive */\nexport interface Order { amount: number }\n";
    let (_temp, root, binary) = setup_git_ts_repo(source);
    git(&root, &["mv", "src/service.ts", "src/moved.ts"]);
    git(&root, &["commit", "-qm", "move and keep the invariant"]);
    assert!(index(&binary, &root).status.success());
    let report = verify_json(
        &binary,
        &root,
        &["--base", "HEAD^", "--head", "HEAD", "--fail-on", "none"],
        0,
    );
    assert_eq!(report["verdict"], "WARN", "{report}");
    assert_eq!(report["findings"].as_array().unwrap().len(), 1);
    assert_eq!(
        report["findings"][0]["rule"],
        "contract_changed_without_test"
    );
}

#[test]
fn verify_diff_range_detects_a_detached_invariant_after_documentation_insertion() {
    let source = "/** @invariant limit: keep amounts positive */\nexport function amount(n: number) { return Math.max(n, 0); }\n";
    let (_temp, root, binary) = setup_git_ts_repo(source);
    fs::write(
        root.join("src/service.ts"),
        source.replace(
            "export function",
            "/** new documentation */\nexport function",
        ),
    )
    .unwrap();
    git(&root, &["commit", "-qam", "insert documentation"]);
    assert!(index(&binary, &root).status.success());
    let report = verify_json(
        &binary,
        &root,
        &["--base", "HEAD^", "--head", "HEAD", "--fail-on", "none"],
        0,
    );
    assert_eq!(report["verdict"], "BLOCK", "{report}");
    assert_eq!(
        report["findings"][0]["rule"],
        "invariant_touched_without_test"
    );
}

fn configure_v2_multilang_globs(root: &Path, python: &str) {
    let config_file = root.join(".semctx/config.json");
    let mut config: Value = serde_json::from_slice(&fs::read(&config_file).unwrap()).unwrap();
    config["version"] = json!(2);
    config["selectionMode"] = json!("globs-v1");
    config["languages"] = json!({
        "typescript": "on",
        "javascript": "on",
        "python": python,
        "markdown": "on",
        "sql": "on"
    });
    config["include"] = json!(["src/**/*.{ts,js,py}", "docs/**/*.md", "migrations/**/*.sql"]);
    config["exclude"] = json!(["discard/**"]);
    config["docsDirs"] = json!(["docs"]);
    fs::write(config_file, serde_json::to_string_pretty(&config).unwrap()).unwrap();
}

#[test]
fn verify_diff_v2_deleted_unguarded_file_after_reindex_does_not_block() {
    let (_temp, root, binary) = setup_git_ts_repo("export function keep(): number { return 1; }\n");
    configure_v2_multilang_globs(&root, "on");
    fs::write(
        root.join("src/helper.ts"),
        "export function helper(): number { return 2; }\n",
    )
    .unwrap();
    git(&root, &["add", "."]);
    git(&root, &["commit", "-qm", "v2 base with unguarded helper"]);
    super::success(index(&binary, &root));
    let base = git_head(&root);

    // Working-tree deletion + reindex must warn (partial negative), never block.
    git(&root, &["rm", "-q", "src/helper.ts"]);
    super::success(index(&binary, &root));
    let wt_report = verify_json(&binary, &root, &[], 0);
    assert_ne!(wt_report["verdict"], "BLOCK", "{wt_report}");
    assert_eq!(wt_report["verdict"], "WARN", "{wt_report}");
    assert!(
        !wt_report["findings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["severity"] == "block"),
        "{wt_report}"
    );

    // Committed range deletion + reindex must also warn (partial negative), never block.
    git(&root, &["commit", "-qm", "delete unguarded helper"]);
    super::success(index(&binary, &root));
    let range_report = verify_json(&binary, &root, &["--base", &base, "--head", "HEAD"], 0);
    assert_ne!(range_report["verdict"], "BLOCK", "{range_report}");
    assert_eq!(range_report["verdict"], "WARN", "{range_report}");
    assert!(
        range_report["unknowns"]
            .as_array()
            .unwrap()
            .iter()
            .any(|u| u.as_str().is_some_and(|s| s.contains("src/helper.ts"))),
        "{range_report}"
    );
}

#[test]
fn verify_diff_v2_deleted_invariant_file_after_reindex_blocks_on_invariant_not_scope() {
    let (_temp, root, binary) = setup_git_ts_repo("export function keep(): number { return 1; }\n");
    configure_v2_multilang_globs(&root, "on");
    fs::write(
        root.join("src/money.ts"),
        "/** @invariant money-nonneg: amount stays >= 0 */\nexport function clamp(x: number): number { return x < 0 ? 0 : x; }\n",
    )
    .unwrap();
    git(&root, &["add", "."]);
    git(&root, &["commit", "-qm", "v2 base with invariant"]);
    super::success(index(&binary, &root));
    let base = git_head(&root);

    git(&root, &["rm", "-q", "src/money.ts"]);
    git(&root, &["commit", "-qm", "delete invariant file"]);
    super::success(index(&binary, &root));

    let report = verify_json(&binary, &root, &["--base", &base, "--head", "HEAD"], 3);
    assert_eq!(report["verdict"], "BLOCK", "{report}");
    let findings = report["findings"].as_array().unwrap();
    assert!(
        findings
            .iter()
            .any(|f| f["rule"] == "invariant_touched_without_test" && f["severity"] == "block"),
        "expected invariant_touched_without_test block: {report}"
    );
    assert!(
        !findings
            .iter()
            .any(|f| f["rule"] == "analysis_scope_incomplete" && f["severity"] == "block"),
        "must not emit false blocking analysis_scope_incomplete: {report}"
    );
}

#[test]
fn verify_diff_v2_git_mv_across_ts_python_markdown_and_sql_after_reindex() {
    let (_temp, root, binary) = setup_git_ts_repo("export interface Cart { total: number }\n");
    configure_v2_multilang_globs(&root, "on");
    fs::create_dir_all(root.join("docs")).unwrap();
    fs::create_dir_all(root.join("migrations")).unwrap();
    fs::write(root.join("src/job.py"), "def run_job():\n    return 1\n").unwrap();
    fs::write(root.join("docs/guide.md"), "---\ntype: doc\n---\n# Guide\n").unwrap();
    fs::write(
        root.join("migrations/001_init.sql"),
        "CREATE TABLE orders (id INTEGER PRIMARY KEY);\n",
    )
    .unwrap();
    git(&root, &["add", "."]);
    git(&root, &["commit", "-qm", "v2 multilang base"]);
    super::success(index(&binary, &root));
    let base = git_head(&root);

    git(&root, &["mv", "src/service.ts", "src/service_moved.ts"]);
    git(&root, &["mv", "src/job.py", "src/job_moved.py"]);
    git(&root, &["mv", "docs/guide.md", "docs/guide_moved.md"]);
    git(
        &root,
        &["mv", "migrations/001_init.sql", "migrations/002_init.sql"],
    );
    git(&root, &["commit", "-qm", "rename across all languages"]);
    super::success(index(&binary, &root));

    let report = verify_json(&binary, &root, &["--base", &base, "--head", "HEAD"], 0);
    assert_ne!(report["verdict"], "BLOCK", "{report}");
    assert_eq!(report["verdict"], "WARN", "{report}");
    let changed = report["changedFiles"].as_array().unwrap();
    for path in [
        "src/service.ts",
        "src/service_moved.ts",
        "src/job.py",
        "src/job_moved.py",
        "docs/guide.md",
        "docs/guide_moved.md",
        "migrations/001_init.sql",
        "migrations/002_init.sql",
    ] {
        assert!(
            changed.iter().any(|item| item == path),
            "missing renamed path {path} in changedFiles: {report}"
        );
    }
    assert!(
        report["findings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["rule"] == "contract_changed_without_test"),
        "expected recovered contract warning on moved TS interface: {report}"
    );
    assert!(
        !report["findings"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["severity"] == "block"),
        "{report}"
    );
}

#[test]
fn verify_diff_v2_deleted_excluded_file_after_reindex_passes() {
    let (_temp, root, binary) = setup_git_ts_repo("export function keep(): number { return 1; }\n");
    configure_v2_multilang_globs(&root, "on");
    fs::write(root.join("README.txt"), "plain excluded readme\n").unwrap();
    git(&root, &["add", "."]);
    git(
        &root,
        &["commit", "-qm", "v2 base with excluded README.txt"],
    );
    super::success(index(&binary, &root));
    let base = git_head(&root);

    git(&root, &["rm", "-q", "README.txt"]);
    git(&root, &["commit", "-qm", "delete excluded README.txt"]);
    super::success(index(&binary, &root));

    let report = verify_json(&binary, &root, &["--base", &base, "--head", "HEAD"], 0);
    assert_eq!(report["verdict"], "PASS", "{report}");
    assert_eq!(report["findings"], json!([]), "{report}");
}

#[test]
fn verify_diff_v2_removed_paths_negative_witnesses_fail_closed() {
    // 1) Deleting a file whose language is disabled (`python: "off"`) must BLOCK.
    {
        let (_temp, root, binary) =
            setup_git_ts_repo("export function keep(): number { return 1; }\n");
        configure_v2_multilang_globs(&root, "off");
        fs::write(root.join("src/disabled.py"), "def run():\n    return 1\n").unwrap();
        git(&root, &["add", "."]);
        git(&root, &["commit", "-qm", "v2 base with disabled python"]);
        super::success(index(&binary, &root));
        let base = git_head(&root);

        git(&root, &["rm", "-q", "src/disabled.py"]);
        git(&root, &["commit", "-qm", "delete disabled python"]);
        super::success(index(&binary, &root));

        let report = verify_json(&binary, &root, &["--base", &base, "--head", "HEAD"], 3);
        assert_eq!(report["verdict"], "BLOCK", "{report}");
        assert!(
            report["findings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f["rule"] == "analysis_scope_incomplete" && f["severity"] == "block"),
            "{report}"
        );
    }

    // 2) Renaming a selected TS file into an excluded directory must BLOCK.
    {
        let (_temp, root, binary) =
            setup_git_ts_repo("export function keep(): number { return 1; }\n");
        configure_v2_multilang_globs(&root, "on");
        fs::write(
            root.join("src/helper.ts"),
            "export function helper(): number { return 2; }\n",
        )
        .unwrap();
        git(&root, &["add", "."]);
        git(&root, &["commit", "-qm", "v2 base"]);
        super::success(index(&binary, &root));
        let base = git_head(&root);

        fs::create_dir_all(root.join("discard")).unwrap();
        git(&root, &["mv", "src/helper.ts", "discard/helper.ts"]);
        git(&root, &["commit", "-qm", "move selected into excluded"]);
        super::success(index(&binary, &root));

        let report = verify_json(&binary, &root, &["--base", &base, "--head", "HEAD"], 3);
        assert_eq!(report["verdict"], "BLOCK", "{report}");
        assert!(
            report["findings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f["rule"] == "analysis_scope_incomplete" && f["severity"] == "block"),
            "{report}"
        );
    }

    // 3) Patch --from-file deleting a file must BLOCK (unproven provenance).
    {
        let (_temp, root, binary) =
            setup_git_ts_repo("export function keep(): number { return 1; }\n");
        configure_v2_multilang_globs(&root, "on");
        fs::write(
            root.join("src/helper.ts"),
            "export function helper(): number { return 2; }\n",
        )
        .unwrap();
        git(&root, &["add", "."]);
        git(&root, &["commit", "-qm", "v2 base"]);
        git(&root, &["rm", "-q", "src/helper.ts"]);
        git(&root, &["commit", "-qm", "delete helper"]);
        super::success(index(&binary, &root));

        let patch_path = root.join("delete.patch");
        fs::write(
            &patch_path,
            concat!(
                "diff --git a/src/helper.ts b/src/helper.ts\n",
                "deleted file mode 100644\n",
                "index 1111111..0000000\n",
                "--- a/src/helper.ts\n",
                "+++ /dev/null\n",
                "@@ -1 +0,0 @@\n",
                "-export function helper(): number { return 2; }\n",
            ),
        )
        .unwrap();
        let report = verify_json(
            &binary,
            &root,
            &[
                "--from-file",
                patch_path.to_str().unwrap(),
                "--head",
                "HEAD",
            ],
            3,
        );
        assert_eq!(report["verdict"], "BLOCK", "{report}");
        assert!(
            report["findings"]
                .as_array()
                .unwrap()
                .iter()
                .any(|f| f["rule"] == "index_binding_stale" && f["severity"] == "block"),
            "{report}"
        );
    }
}

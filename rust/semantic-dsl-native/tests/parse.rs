use semantic_dsl_native::parse_semantic_source;
use serde_json::{Value, json};

#[test]
fn parses_authored_fields_without_losing_source_or_legacy_uncertainty() {
    let source = "goal goal.payment\n  statement: [Pay, reliably]\n  status: tested\n  provenance: agent\n  appliesAtLevel: 3\n  link: [sym:checkout, file:src/payment.ts, sym:checkout]\n  tag:\n    - critical\n    - critical\n  preserves: [invariant.amount, invariant.amount]\n  meta: owner=payments\nchange change.payment\n  rule: Preserve payments\n  status: active\n  serves: goal.payment\n  preserves: invariant.amount\n  requires: proof.payment\n  unknown: unknown.currency\n  appliesAtLevel: 2\n  target payment.v1 3 sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n";
    assert_eq!(
        parse_semantic_source(source, ".semctx/semantic/payments.sem"),
        json!({
            "model":{
                "nodes":[{
                    "id":"goal.payment","kind":"goal","statement":"[Pay, reliably]","status":"tested","provenance":"agent",
                    "sourceRefs":[{"file":".semctx/semantic/payments.sem","line":1}],
                    "repositoryLinks":[{"kind":"symbol","ref":"sym:checkout"},{"kind":"file","ref":"src/payment.ts"}],
                    "relations":[{"kind":"preserves","to":"invariant.amount"}],"tags":["critical"],"appliesAtLevel":3,
                    "metadata":{"owner":"payments"}
                }],
                "changes":[{
                    "id":"change.payment","statement":"Preserve payments","lifecycle":"active","provenance":"author",
                    "sourceRefs":[{"file":".semctx/semantic/payments.sem","line":12}],
                    "serves":["goal.payment"],"preserves":["invariant.amount"],"requiresEvidence":["proof.payment"],"openUnknowns":["unknown.currency"],
                    "repositoryLinks":[],"tags":[],"appliesAtLevel":2,
                    "targetBinding":{"schemaVersion":1,"targetId":"payment.v1","revision":3,"artifactHash":"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}
                }],"refinementRelations":[]
            },"diagnostics":[],
            "compatibility":[
                {"schemaVersion":1,"source":"legacy_semantic_dsl_v1","subjectId":"goal.payment","uncertainties":["refinementEvidence"]},
                {"schemaVersion":1,"source":"legacy_semantic_dsl_v1","subjectId":"change.payment","uncertainties":["refinementEvidence"]}
            ]
        })
    );
}

#[test]
fn parses_canonical_refinements_and_resumes_declarations_at_the_original_line() {
    let source = "relation relation.payment realizes source observed_hunk sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\ntarget semantic goal.payment\nepistemicStatus statically_observed\nprovenance derived\nevidenceRef document_span \"docs/payment rules.md\" sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb\nend\ngoal goal.payment\n  statement: Payments\n  appliesAtLevel: 1\n";
    let parsed = parse_semantic_source(source, "payments.sem");
    assert_eq!(parsed["diagnostics"], json!([]));
    assert_eq!(parsed["compatibility"], json!([]));
    assert_eq!(
        parsed["model"]["nodes"][0]["sourceRefs"],
        json!([{"file":"payments.sem","line":7}])
    );
    assert_eq!(
        parsed["model"]["refinementRelations"],
        json!([{
            "schemaVersion":1,"id":"relation.payment","kind":"realizes",
            "source":{"plane":"A","kind":"observed_diff_hunk","coordinateDigest":"sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"},
            "target":{"plane":"B","kind":"semantic_node","nodeId":"goal.payment"},
            "epistemicStatus":"statically_observed","provenance":"derived",
            "evidenceRefs":[{"schemaVersion":1,"kind":"document_span","locator":"docs/payment rules.md","digest":{"algorithm":"sha256","value":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"}}]
        }])
    );
}

fn relation(id: &str, kind: &str, status: &str, provenance: &str, evidence: &str) -> String {
    format!(
        "relation {id} {kind} source semantic goal.parent\ntarget semantic goal.child\nepistemicStatus {status}\nprovenance {provenance}\nevidenceRef {evidence} proof.txt sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\nend"
    )
}

fn codes(parsed: &Value) -> Vec<&str> {
    parsed["diagnostics"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| item["code"].as_str())
        .collect()
}

#[test]
fn preserves_non_blocking_warnings_and_last_scalar_values() {
    let parsed = parse_semantic_source(
        "goal goal.payment\n\tstatement: First\n  rule: Last\n  provenance: agent\n  provenance: unknown\n  appliesAtLevel: 3\n  appliesAtLevel: 0\n  unknown: unknown.payment\n  typo: ignored\n  meta: invalid\n  meta: owner=first\n  meta: owner=last\n  status: impossible\n",
        "warnings.sem",
    );
    let node = &parsed["model"]["nodes"][0];
    assert_eq!(node["statement"], "Last");
    assert_eq!(node["provenance"], "agent");
    assert_eq!(node["appliesAtLevel"], 3);
    assert_eq!(node["status"], "declared");
    assert_eq!(node["metadata"], json!({"owner":"last"}));
    assert_eq!(
        parsed["diagnostics"],
        json!([
            {"file":"warnings.sem","line":2,"column":1,"severity":"warning","message":"tabs are not recommended for indentation; use spaces"},
            {"file":"warnings.sem","line":5,"column":3,"severity":"warning","message":"unknown provenance \"unknown\" (using \"author\")"},
            {"file":"warnings.sem","line":7,"column":3,"severity":"error","code":"SEMANTIC_LEVEL_DUPLICATE","message":"duplicate appliesAtLevel field"},
            {"file":"warnings.sem","line":7,"column":3,"severity":"error","code":"SEMANTIC_LEVEL_INVALID","message":"invalid appliesAtLevel \"0\" (expected authored level 1..6; L0 is observed_hunk only)"},
            {"file":"warnings.sem","line":9,"column":3,"severity":"warning","message":"unknown field \"typo\" (ignored)"},
            {"file":"warnings.sem","line":10,"column":3,"severity":"warning","message":"meta expects \"key=value\", got \"invalid\""},
            {"file":"warnings.sem","line":13,"column":3,"severity":"error","message":"unknown status \"impossible\" for goal"},
            {"file":"warnings.sem","line":8,"column":3,"severity":"warning","message":"\"unknown:\" is only meaningful on a change block (ignored on goal)"}
        ])
    );
}

#[test]
fn retains_duplicate_declarations_for_the_model_loader_to_diagnose() {
    let parsed = parse_semantic_source(
        "evidence proof.payment\n  statement: First\nevidence proof.payment\n  statement: Second\n",
        "proof.sem",
    );
    assert_eq!(parsed["diagnostics"], json!([]));
    assert_eq!(parsed["model"]["nodes"].as_array().map(Vec::len), Some(2));
    assert_eq!(parsed["model"]["nodes"][0]["status"], "proposed");
    assert_eq!(parsed["model"]["nodes"][1]["statement"], "Second");
    assert_eq!(
        parsed["compatibility"][0]["uncertainties"],
        json!(["appliesAtLevel"])
    );
}

#[test]
fn validates_empty_repository_links_before_returning_entities() {
    let parsed = parse_semantic_source(
        "goal goal.payment\n  statement: Pay\n  link: file:\nchange change.payment\n  statement: Pay\n  file: file:\n",
        "invalid.sem",
    );
    assert_eq!(parsed["model"]["nodes"], json!([]));
    assert_eq!(
        parsed["model"]["changes"][0]["repositoryLinks"],
        json!([{"kind":"file","ref":"file:"}])
    );
    assert_eq!(
        parsed["diagnostics"],
        json!([
            {"file":"invalid.sem","line":3,"column":3,"severity":"error","code":"SEMANTIC_SCHEMA_INVALID","message":"nodes.0.repositoryLinks.0.ref: String must contain at least 1 character(s)"}
        ])
    );
}

#[test]
fn target_failures_do_not_fall_back_to_a_later_binding() {
    let source = "change change.payment\n  statement: Pay\n  status: impossible\n  target payment 0 sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n  target payment 1 sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n  implements: goal.payment\n";
    let parsed = parse_semantic_source(source, "change.sem");
    assert_eq!(parsed["model"]["changes"][0]["lifecycle"], "draft");
    assert!(parsed["model"]["changes"][0].get("targetBinding").is_none());
    assert_eq!(
        codes(&parsed),
        ["CHANGE_TARGET_REVISION_INVALID", "CHANGE_TARGET_DUPLICATE"]
    );
    assert_eq!(parsed["diagnostics"][0]["severity"], "error");
    assert_eq!(parsed["diagnostics"][3]["severity"], "warning");
}

#[test]
fn accepts_all_declared_refinement_vocabularies() {
    for (kind, status, provenance, evidence) in [
        ("decomposes_to", "human_declared", "author", "semantic_node"),
        (
            "realizes",
            "statically_observed",
            "agent",
            "observed_diff_hunk",
        ),
        (
            "implements",
            "dynamically_observed",
            "derived",
            "document_span",
        ),
        ("constrained_by", "test_observed", "author", "test_result"),
        ("proved_by", "historically_observed", "agent", "commit"),
        ("realizes", "llm_inferred", "derived", "document_span"),
        ("realizes", "hypothetical", "author", "document_span"),
    ] {
        let parsed = parse_semantic_source(
            &relation("relation.payment", kind, status, provenance, evidence),
            "relation.sem",
        );
        assert_eq!(
            parsed["diagnostics"],
            json!([]),
            "{kind} {status} {provenance} {evidence}"
        );
        assert_eq!(parsed["model"]["refinementRelations"][0]["kind"], kind);
        assert_eq!(
            parsed["model"]["refinementRelations"][0]["epistemicStatus"],
            status
        );
        assert_eq!(
            parsed["model"]["refinementRelations"][0]["evidenceRefs"][0]["kind"],
            evidence
        );
    }
}

#[test]
fn refuses_duplicate_relation_ids_and_recovers_the_following_node() {
    let one = relation(
        "relation.payment",
        "realizes",
        "human_declared",
        "author",
        "document_span",
    );
    let parsed = parse_semantic_source(
        &format!("{one}\n{one}\ngoal goal.payment\n  statement: Pay\n"),
        "duplicates.sem",
    );
    assert_eq!(parsed["model"]["refinementRelations"], json!([]));
    assert_eq!(parsed["model"]["nodes"][0]["id"], "goal.payment");
    assert_eq!(
        parsed["diagnostics"],
        json!([
            {"file":"duplicates.sem","line":7,"column":10,"severity":"error","code":"RELATION_DUPLICATE_ID","message":"duplicate relation id \"relation.payment\""}
        ])
    );
}

#[test]
fn refuses_malformed_refinements_with_named_diagnostics() {
    let valid = relation(
        "relation.payment",
        "realizes",
        "human_declared",
        "author",
        "document_span",
    );
    for (source, expected) in [
        (
            valid.replace("realizes", "unknown"),
            "RELATION_UNKNOWN_KIND",
        ),
        (
            valid.replace("source semantic", "source unknown"),
            "RELATION_INVALID_ENDPOINT",
        ),
        (
            valid.replace("target semantic goal.child", "target observed_hunk invalid"),
            "RELATION_MALFORMED_DIGEST",
        ),
        (
            valid.replace("human_declared", "unknown"),
            "RELATION_UNKNOWN_EPISTEMIC_STATUS",
        ),
        (
            valid.replace("provenance author", "provenance unknown"),
            "RELATION_UNKNOWN_PROVENANCE",
        ),
        (
            valid.replace("document_span", "unknown"),
            "RELATION_UNKNOWN_EVIDENCE_KIND",
        ),
        (
            valid.replace("proof.txt sha256:", "proof.txt SHA256:"),
            "RELATION_MALFORMED_DIGEST",
        ),
        (
            valid.replace(
                "target semantic goal.child",
                "provenance author\ntarget semantic goal.child",
            ),
            "RELATION_FIELD_OUT_OF_ORDER",
        ),
        (
            valid.replace("\nend", "\nignored value\nend"),
            "RELATION_UNKNOWN_FIELD",
        ),
        (valid.replace("\nend", ""), "RELATION_MISSING_END"),
        (
            valid.replace("relation.payment", "relation.paiement-é"),
            "RELATION_NON_ASCII",
        ),
        (
            valid.replace("proof.txt", "\"proof\\n.txt\""),
            "RELATION_MALFORMED_TOKEN",
        ),
        (
            valid.replace("proof.txt", "\"\""),
            "RELATION_SCHEMA_INVALID",
        ),
        (
            valid.replace("relation.payment", "\"relation.payment\""),
            "RELATION_NON_CANONICAL_ENCODING",
        ),
        (
            valid.replace("relation.payment", "relation.payment\0"),
            "RELATION_NON_CANONICAL_ENCODING",
        ),
    ] {
        let parsed = parse_semantic_source(&source, "invalid.sem");
        assert_eq!(
            parsed["model"]["refinementRelations"],
            json!([]),
            "{expected}"
        );
        assert!(codes(&parsed).contains(&expected), "{expected}: {parsed}");
    }
}

#[test]
fn does_not_treat_a_standalone_final_carriage_return_as_crlf() {
    let source = relation(
        "relation.payment",
        "realizes",
        "human_declared",
        "author",
        "document_span",
    );
    let invalid = parse_semantic_source(&format!("{source}\r"), "cr.sem");
    assert_eq!(invalid["model"]["refinementRelations"], json!([]));
    assert!(codes(&invalid).contains(&"RELATION_UNKNOWN_FIELD"));
    let valid = parse_semantic_source(&format!("{source}\n").replace('\n', "\r\n"), "crlf.sem");
    assert_eq!(valid["diagnostics"], json!([]));
}

#[test]
fn refinement_evidence_order_and_uniqueness_are_required() {
    let one = relation(
        "relation.payment",
        "realizes",
        "human_declared",
        "author",
        "document_span",
    );
    let evidence = "evidenceRef document_span proof.txt sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let duplicate = parse_semantic_source(
        &one.replace("\nend", &format!("\n{evidence}\nend")),
        "evidence.sem",
    );
    assert_eq!(duplicate["model"]["refinementRelations"], json!([]));
    assert_eq!(codes(&duplicate), ["RELATION_DUPLICATE_EVIDENCE"]);
    let second = "evidenceRef document_span z-proof.txt sha256:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    let ordered = parse_semantic_source(
        &one.replace("\nend", &format!("\n{second}\nend")),
        "evidence.sem",
    );
    assert_eq!(ordered["diagnostics"], json!([]));
    assert_eq!(
        ordered["model"]["refinementRelations"][0]["evidenceRefs"]
            .as_array()
            .map(Vec::len),
        Some(2)
    );
    let reversed = parse_semantic_source(
        &one.replace(evidence, &format!("{second}\n{evidence}")),
        "evidence.sem",
    );
    assert_eq!(reversed["model"]["refinementRelations"], json!([]));
    assert_eq!(codes(&reversed), ["RELATION_EVIDENCE_OUT_OF_ORDER"]);
}

#[test]
fn blank_sources_and_missing_statements_remain_valid_models() {
    assert_eq!(
        parse_semantic_source("# Guidance only\n\n", "empty.sem"),
        json!({
            "model":{"nodes":[],"changes":[],"refinementRelations":[]},"diagnostics":[],"compatibility":[]
        })
    );
    for (kind, status) in [
        ("goal", "declared"),
        ("invariant", "declared"),
        ("decision", "declared"),
        ("assumption", "assumed"),
        ("unknown", "declared"),
        ("evidence", "proposed"),
    ] {
        let parsed = parse_semantic_source(&format!("{kind} {kind}.payment\n"), "statement.sem");
        assert_eq!(parsed["model"]["nodes"][0]["statement"], "");
        assert_eq!(parsed["model"]["nodes"][0]["status"], status);
        assert_eq!(parsed["diagnostics"][0]["severity"], "warning");
    }
}

#[test]
fn missing_relation_end_preserves_the_next_authored_block() {
    let source = relation(
        "relation.payment",
        "realizes",
        "human_declared",
        "author",
        "document_span",
    )
    .replace("\nend", "\ngoal goal.payment\n  statement: Pay");
    let parsed = parse_semantic_source(&source, "recovery.sem");
    assert_eq!(parsed["model"]["refinementRelations"], json!([]));
    assert_eq!(
        parsed["model"]["nodes"][0]["sourceRefs"],
        json!([{"file":"recovery.sem","line":6}])
    );
    assert_eq!(codes(&parsed), ["RELATION_MISSING_END"]);
}

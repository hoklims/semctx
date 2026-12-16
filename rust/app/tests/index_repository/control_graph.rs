use super::*;

fn graph(binary: &Path, root: &Path) -> Value {
    success(
        Command::new(binary)
            .current_dir(root)
            .args(["control", "graph", "--json"])
            .output()
            .unwrap(),
    )
}

fn trace(binary: &Path, root: &Path, source: &str, level: &str) -> Output {
    Command::new(binary)
        .current_dir(root)
        .args(["control", "trace", source, "--to", level, "--json"])
        .output()
        .unwrap()
}

fn fixture(source: &str) -> (tempfile::TempDir, PathBuf, PathBuf) {
    let (temp, root, binary) = repository();
    fs::write(root.join(".gitignore"), ".semctx/\n").unwrap();
    fs::write(root.join(".semctx/semantic/goals.sem"), source).unwrap();
    initialize_git(&root);
    git(&root, &["add", "."]);
    git(&root, &["commit", "-qm", "Payment contract"]);
    success(index(&binary, &root));
    (temp, root, binary)
}

#[test]
fn ordinary_control_graph_projects_only_sealed_declarations_and_typed_links() {
    let source = concat!(
        "goal goal.pay\n  statement: Collect payments\n  appliesAtLevel: 6\n",
        "  preserves: invariant.amount\n  file: src/payment.ts\n  meta: owner=payments\n",
        "invariant invariant.amount\n  rule: Preserve amount\n  appliesAtLevel: 4\n",
        "  link: sym:interface:src/payment.ts:Payment:12\n  requires: proof.missing\n",
        "invariant invariant.currency\n  rule: Preserve currency\n  appliesAtLevel: 4\n",
        "decision decision.currency\n  statement: Use euros\n  appliesAtLevel: 4\n  provenance: agent\n",
        "evidence evidence.amount\n  statement: Amount tested\n  status: tested\n  file: absent.ts\n",
        "change change.pay\n  statement: Change payments\n  serves: goal.pay\n  unknown: unknown.missing\n  link: claim:missing\n"
    );
    let (_temp, root, binary) = fixture(source);
    let report = graph(&binary, &root);
    assert_eq!(report["freshness"]["verdict"], "FRESH", "{report}");
    assert_eq!(report["terminalStatus"], "success");
    let payload = &report["payload"];
    let nodes = payload["nodes"].as_array().unwrap();
    let semantic: Vec<_> = nodes.iter().filter(|n| n["plane"] == "semantic").collect();
    assert_eq!(semantic.len(), 5, "{report}");
    assert_eq!(semantic[0]["epistemicStatus"], "llm_inferred");
    assert_eq!(semantic[1]["epistemicStatus"], "test_observed");
    assert!(semantic[1]["appliesAtLevel"].is_null() && semantic[1]["category"].is_null());
    assert_eq!(semantic[2]["category"], "strategy");
    assert_eq!(semantic[2]["metadata"]["owner"], "payments");
    assert_eq!(semantic[3]["sourceKind"], "invariant");
    assert_eq!(semantic[3]["epistemicStatus"], "human_declared");
    assert_eq!(
        payload["coverage"][4],
        json!({
            "level":4, "categories":["decision","invariant"],
            "coordinateIds":["semantic:decision.currency","semantic:invariant.amount","semantic:invariant.currency"]
        })
    );
    let edges: Vec<_> = payload["structuralEdges"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|edge| edge["to"].as_str().unwrap().starts_with("semantic:"))
        .collect();
    assert_eq!(edges.len(), 4, "{edges:?}");
    for (from, to, relation, line) in [
        (
            "repo:mod:src/payment.ts",
            "semantic:goal.pay",
            "repository_link:file",
            1,
        ),
        (
            "repo:sym:interface:src/payment.ts:Payment",
            "semantic:goal.pay",
            "repository_link:file",
            1,
        ),
        (
            "repo:sym:interface:src/payment.ts:Payment",
            "semantic:invariant.amount",
            "repository_link:symbol",
            7,
        ),
        (
            "semantic:goal.pay",
            "semantic:invariant.amount",
            "preserves",
            1,
        ),
    ] {
        assert!(
            edges.contains(&&json!({
                "from":from,"to":to,"relation":relation,"sourceRelation":relation,
                "evidenceRefs":[format!(".semctx/semantic/goals.sem:{line}")]
            })),
            "{edges:?}"
        );
    }
    assert_eq!(
        payload["unsupported"],
        json!([{
            "plane":"semantic","sourceId":"change.pay","sourceKind":"change","reason":"control_support_artifact"
        }])
    );
    assert_eq!(payload["staleLinks"][0]["reasonCode"], "claim_absent");
    assert_eq!(payload["staleLinks"][1]["reasonCode"], "path_absent");
    assert_eq!(payload["unmapped"].as_array().unwrap().len(), 4);
    assert_eq!(
        payload["danglingReferences"],
        json!([
            {"ownerId":"change.pay","field":"unknown","ref":"unknown.missing"},
            {"ownerId":"invariant.amount","field":"requires_evidence","ref":"proof.missing"}
        ])
    );
    assert_eq!(payload["verifiedEvidenceDigests"], json!([]));
    assert_eq!(payload["refinementRelations"], json!([]));
    let mcp = mcp_call(&binary, &root, "semctx_control_graph", json!({}));
    assert_eq!(mcp["structuredContent"], report);

    fs::write(
        root.join(".semctx/semantic/goals.sem"),
        source.replace("Collect", "Update"),
    )
    .unwrap();
    let stale = graph(&binary, &root);
    assert_eq!(stale["terminalStatus"], "refused");
    assert_eq!(stale["reasonCodes"], json!(["INDEX_STALE"]));
    assert_eq!(
        stale["freshness"]["reasons"],
        json!(["SEMANTIC_MODEL_MISMATCH"])
    );
    assert!(stale["payload"].is_null());
}

#[test]
fn ordinary_control_graph_binds_attestations_without_turning_facts_into_coordinates() {
    let (_temp, root, binary) = fixture("goal goal.pay\n  statement: Collect payments\n");
    let set_hash = semctx_canonical::digest_canonical(&json!([])).unwrap();
    replace_index_with_edit(&root, |snapshot| {
        snapshot["metadata"]["control_attestation_index_v1"] =
            json!({"schemaVersion":1,"entries":[],"attestationSetHash":set_hash})
                .to_string()
                .into();
    });
    let facts =
        decode_index_facts(read_checkpointed_index_health_snapshot(&root).unwrap()).unwrap();
    let claim = facts["claims"][0]["id"].as_str().unwrap();
    let evidence = facts["evidence"][0]["id"].as_str().unwrap();
    fs::write(
        root.join(".semctx/semantic/goals.sem"),
        format!("goal goal.pay\n  statement: Collect payments\n  link: {claim}\n  link: {evidence}\n  link: sym:interface:src/payment.ts:Payment#1\n"),
    ).unwrap();
    fs::write(
        root.join("src/payment.ts"),
        "export interface Payment { amount: number }\n\n",
    )
    .unwrap();
    success(index(&binary, &root));
    let report = graph(&binary, &root);
    assert_eq!(report["freshness"]["verdict"], "DIRTY_KNOWN", "{report}");
    assert_eq!(report["freshness"]["seal"]["attestationSetHash"], set_hash);
    assert_eq!(report["terminalStatus"], "success");
    let payload = &report["payload"];
    assert_eq!(
        payload["unsupported"],
        json!([
            {"plane":"repo","sourceId":claim,"sourceKind":"repository_link:claim","reason":"resolved_non_coordinate_fact_for:goal.pay"},
            {"plane":"repo","sourceId":evidence,"sourceKind":"repository_link:evidence","reason":"resolved_non_coordinate_fact_for:goal.pay"}
        ])
    );
    assert_eq!(payload["staleLinks"].as_array().unwrap().len(), 1);
    assert_eq!(payload["staleLinks"][0]["reasonCode"], "ambiguous");
    assert!(
        !payload["structuralEdges"]
            .as_array()
            .unwrap()
            .iter()
            .any(|edge| edge["to"] == "semantic:goal.pay")
    );
    assert_eq!(payload["verifiedEvidenceDigests"], json!([]));
}

#[test]
fn ordinary_control_graph_binds_a_tracked_document_to_the_indexed_head() {
    use sha2::{Digest, Sha256};

    let (_temp, root, binary) = repository();
    let proof = "Payment policy: collect payments.\n";
    let digest = format!("{:x}", Sha256::digest(proof.as_bytes()));
    let declaration = format!(
        "goal goal.parent\n  statement: Payment policy\n  appliesAtLevel: 6\n\
         goal goal.child\n  statement: Collect payments\n  appliesAtLevel: 5\n\
         relation relation.payment decomposes_to source semantic goal.parent\ntarget semantic goal.child\n\
         epistemicStatus human_declared\nprovenance author\n\
         evidenceRef document_span proof.txt sha256:{digest}\nend\n"
    );
    fs::write(root.join(".gitignore"), ".semctx/\n").unwrap();
    fs::write(root.join(".semctx/semantic/goals.sem"), &declaration).unwrap();
    fs::write(root.join("proof.txt"), proof).unwrap();
    initialize_git(&root);
    git(&root, &["add", "."]);
    git(&root, &["add", "-f", ".semctx/semantic/goals.sem"]);
    git(
        &root,
        &["commit", "-qm", "Payment contract and its evidence"],
    );
    success(index(&binary, &root));

    let report = graph(&binary, &root);
    let mcp = mcp_call(&binary, &root, "semctx_control_graph", json!({}));
    assert_eq!(mcp["structuredContent"], report);
    assert_eq!(report["freshness"]["verdict"], "FRESH", "{report}");
    assert_eq!(report["terminalStatus"], "success", "{report}");
    let payload = &report["payload"];
    assert_eq!(
        payload["verifiedEvidenceDigests"],
        json!([format!("sha256:{digest}")])
    );
    assert_eq!(
        payload["refinementRelations"],
        json!([{
            "schemaVersion":1,"id":"relation.payment","kind":"decomposes_to",
            "source":{"plane":"B","kind":"semantic_node","nodeId":"goal.parent"},
            "target":{"plane":"B","kind":"semantic_node","nodeId":"goal.child"},
            "epistemicStatus":"human_declared","provenance":"author",
            "evidenceRefs":[{"schemaVersion":1,"kind":"document_span","locator":"proof.txt",
                "digest":{"algorithm":"sha256","value":digest}}],
        }])
    );
}

#[test]
fn ordinary_control_graph_refuses_unverified_refinements() {
    let (_temp, root, binary) = fixture(concat!(
        "goal goal.parent\n  statement: Payment policy\n  appliesAtLevel: 6\n",
        "goal goal.child\n  statement: Collect payments\n  appliesAtLevel: 5\n",
        "relation relation.payment realizes source semantic goal.parent\ntarget semantic goal.child\n",
        "epistemicStatus human_declared\nprovenance author\n",
        "evidenceRef document_span proof.txt sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\nend\n",
    ));
    let report = graph(&binary, &root);
    assert_eq!(report["freshness"]["verdict"], "FRESH", "{report}");
    assert_eq!(report["terminalStatus"], "refused", "{report}");
    assert_eq!(report["reasonCodes"], json!(["ATTESTATION_UNBOUND"]));
    assert!(report["payload"].is_null());
    let response = trace(&binary, &root, "semantic:goal.parent", "6");
    assert!(!response.status.success());
    assert!(response.stdout.is_empty());
}

#[test]
fn ordinary_trace_uses_the_same_freshness_as_the_general_graph() {
    let (_temp, root, binary) = fixture(concat!(
        "goal goal.pay\n  statement: Collect payments\n  appliesAtLevel: 5\n",
        "  file: src/payment.ts\n",
    ));
    let source = "semantic:goal.pay";
    let symbol = "repo:sym:interface:src/payment.ts:Payment";
    let snapshot = root.join(".semctx/semctx.db");
    let saved = fs::read(&snapshot).unwrap();
    let fresh = graph(&binary, &root);
    assert_eq!(fresh["freshness"]["verdict"], "FRESH");
    let same = success(trace(&binary, &root, source, "5"));
    assert_eq!(same["freshnessSeal"], fresh["freshness"]["seal"]);
    assert_eq!(same["terminalStatus"], "success");
    assert_eq!(same["paths"], json!([{"coordinates":[source],"steps":[]}]));
    let reply = mcp_call(
        &binary,
        &root,
        "semctx_control_trace",
        json!({"sourceId":source,"targetLevel":5}),
    );
    assert_eq!(reply["structuredContent"], same);
    for (id, level, reason, consumed) in [
        (symbol, "5", "MAPPING_MISSING", 0),
        ("semantic:unknown", "5", "COORDINATE_UNKNOWN", 0),
        (source, "4", "REFINEMENT_DISCONNECTED", 0),
        (source, "6", "REFINEMENT_DISCONNECTED", 1),
    ] {
        let report = success(trace(&binary, &root, id, level));
        assert_eq!(report["freshnessSeal"], same["freshnessSeal"]);
        assert_eq!(report["terminalStatus"], "empty");
        assert_eq!(report["reasonCode"], reason);
        assert_eq!(report["budget"]["consumed"], consumed);
        assert_eq!(report["paths"], json!([]));
        assert_eq!(report["proofs"], json!([]));
        assert_eq!(report["governingConstraints"], json!([]));
    }

    fs::write(
        root.join("src/payment.ts"),
        "export interface Payment { amount: bigint }\n",
    )
    .unwrap();
    let stale = status(&binary, &root, false, 3);
    assert_eq!(stale["verdict"], "STALE");
    let refused = trace(&binary, &root, symbol, "5");
    assert_eq!(refused.status.code(), Some(3));
    assert!(String::from_utf8_lossy(&refused.stderr).contains("CONTROL_INPUTS_UNSAFE"));
    let details: Value = serde_json::from_slice(&refused.stdout).unwrap();
    assert_eq!(
        details,
        json!({"verdict":stale["verdict"],"reasons":stale["reasons"]})
    );
    assert_eq!(fs::read(&snapshot).unwrap(), saved);
    success(index(&binary, &root));
    let dirty = graph(&binary, &root);
    assert_eq!(dirty["freshness"]["verdict"], "DIRTY_KNOWN");
    let updated = success(trace(&binary, &root, symbol, "5"));
    assert_eq!(updated["freshnessSeal"], dirty["freshness"]["seal"]);
    assert_ne!(updated["freshnessSeal"], same["freshnessSeal"]);
}

#[test]
fn ordinary_control_graph_refuses_unbound_refinement_evidence_and_preserves_impact_refusal() {
    use sha2::{Digest, Sha256};

    let graph_with_parity = |binary: &Path, root: &Path| -> Value {
        let db = root.join(".semctx/semctx.db");
        let before = fs::read(&db).unwrap();
        let cli = graph(binary, root);
        let mcp = mcp_call(binary, root, "semctx_control_graph", json!({}));
        assert_eq!(mcp["structuredContent"], cli, "{mcp}");
        assert_eq!(fs::read(&db).unwrap(), before, "control graph mutated db");
        cli
    };
    let impact_with_parity = |binary: &Path, root: &Path| -> Value {
        let db = root.join(".semctx/semctx.db");
        let before = fs::read(&db).unwrap();
        let cli = success(
            Command::new(binary)
                .current_dir(root)
                .args(["control", "impact", "semantic:goal.parent", "--json"])
                .output()
                .unwrap(),
        );
        let mcp = mcp_call(
            binary,
            root,
            "semctx_control_impact",
            json!({"sourceIds": ["semantic:goal.parent"]}),
        );
        assert_eq!(mcp["structuredContent"], cli, "{mcp}");
        assert_eq!(fs::read(&db).unwrap(), before, "control impact mutated db");
        cli
    };
    let declaration_for = |kind: &str, digest: &str| {
        format!(
            "goal goal.parent\n  statement: Payment policy\n  appliesAtLevel: 6\n\
             goal goal.child\n  statement: Collect payments\n  appliesAtLevel: 5\n\
             relation relation.payment {kind} source semantic goal.parent\ntarget semantic goal.child\n\
             epistemicStatus human_declared\nprovenance author\n\
             evidenceRef document_span proof.txt sha256:{digest}\nend\n"
        )
    };

    let proof = "Payment policy: collect payments.\n";
    let altered = "Payment policy: collect payment!.\n";
    assert_eq!(proof.len(), altered.len());
    let digest = format!("{:x}", Sha256::digest(proof.as_bytes()));

    // 1. Valid committed proof succeeds on control graph (CLI + MCP) while impact still refuses.
    let (_temp, root, binary) = repository();
    fs::write(root.join(".gitignore"), ".semctx/\n").unwrap();
    fs::write(
        root.join(".semctx/semantic/goals.sem"),
        declaration_for("decomposes_to", &digest),
    )
    .unwrap();
    fs::write(root.join("proof.txt"), proof).unwrap();
    initialize_git(&root);
    git(&root, &["add", "."]);
    git(&root, &["add", "-f", ".semctx/semantic/goals.sem"]);
    git(&root, &["commit", "-qm", "Bound refinement"]);
    success(index(&binary, &root));

    let ok = graph_with_parity(&binary, &root);
    assert_eq!(ok["terminalStatus"], "success", "{ok}");
    let impact = impact_with_parity(&binary, &root);
    assert_eq!(impact["freshness"]["verdict"], "FRESH", "{impact}");
    assert_eq!(impact["terminalStatus"], "refused", "{impact}");
    assert_eq!(impact["reasonCodes"], json!(["ATTESTATION_UNBOUND"]));
    assert!(impact["payload"].is_null());

    // 2. Stale working-tree edit of proof (same size) -> INDEX_STALE on CLI and MCP.
    fs::write(root.join("proof.txt"), altered).unwrap();
    let stale = graph_with_parity(&binary, &root);
    assert_eq!(stale["freshness"]["verdict"], "STALE", "{stale}");
    assert_eq!(stale["terminalStatus"], "refused", "{stale}");
    assert_eq!(stale["reasonCodes"], json!(["INDEX_STALE"]));
    assert!(stale["payload"].is_null());

    // 3. Altered proof with identical byte length, committed and re-indexed -> ATTESTATION_UNBOUND.
    git(&root, &["add", "proof.txt"]);
    git(&root, &["commit", "-qm", "Alter proof same length"]);
    success(index(&binary, &root));
    let mismatch = graph_with_parity(&binary, &root);
    assert_eq!(mismatch["freshness"]["verdict"], "FRESH", "{mismatch}");
    assert_eq!(mismatch["terminalStatus"], "refused", "{mismatch}");
    assert_eq!(mismatch["reasonCodes"], json!(["ATTESTATION_UNBOUND"]));
    assert!(mismatch["payload"].is_null());

    // 4. Absent proof (removed, committed, re-indexed) -> ATTESTATION_UNBOUND.
    fs::remove_file(root.join("proof.txt")).unwrap();
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-qm", "Remove proof"]);
    success(index(&binary, &root));
    let missing = graph_with_parity(&binary, &root);
    assert_eq!(missing["freshness"]["verdict"], "FRESH", "{missing}");
    assert_eq!(missing["terminalStatus"], "refused", "{missing}");
    assert_eq!(missing["reasonCodes"], json!(["ATTESTATION_UNBOUND"]));
    assert!(missing["payload"].is_null());

    // 5. Untracked proof (exact bytes on disk, ignored by .gitignore so FRESH) -> ATTESTATION_UNBOUND.
    fs::write(root.join(".gitignore"), ".semctx/\nproof.txt\n").unwrap();
    git(&root, &["add", ".gitignore"]);
    git(&root, &["commit", "-qm", "Ignore proof"]);
    fs::write(root.join("proof.txt"), proof).unwrap();
    success(index(&binary, &root));
    let untracked_proof = graph_with_parity(&binary, &root);
    assert_eq!(
        untracked_proof["freshness"]["verdict"], "FRESH",
        "{untracked_proof}"
    );
    assert_eq!(
        untracked_proof["terminalStatus"], "refused",
        "{untracked_proof}"
    );
    assert_eq!(
        untracked_proof["reasonCodes"],
        json!(["ATTESTATION_UNBOUND"])
    );
    assert!(untracked_proof["payload"].is_null());

    // 6. Untracked declaration (goals.sem untracked while proof.txt is tracked, FRESH) -> ATTESTATION_UNBOUND.
    let (_temp2, root2, binary2) = repository();
    fs::write(root2.join(".gitignore"), ".semctx/\n").unwrap();
    fs::write(
        root2.join(".semctx/semantic/goals.sem"),
        declaration_for("decomposes_to", &digest),
    )
    .unwrap();
    fs::write(root2.join("proof.txt"), proof).unwrap();
    initialize_git(&root2);
    git(&root2, &["add", "."]);
    git(&root2, &["commit", "-qm", "Track proof without goals.sem"]);
    success(index(&binary2, &root2));
    let untracked_decl = graph_with_parity(&binary2, &root2);
    assert_eq!(
        untracked_decl["freshness"]["verdict"], "FRESH",
        "{untracked_decl}"
    );
    assert_eq!(
        untracked_decl["terminalStatus"], "refused",
        "{untracked_decl}"
    );
    assert_eq!(
        untracked_decl["reasonCodes"],
        json!(["ATTESTATION_UNBOUND"])
    );
    assert!(untracked_decl["payload"].is_null());

    // 7. Unsupported relation kind (realizes) even with tracked declaration and exact proof -> ATTESTATION_UNBOUND.
    let (_temp3, root3, binary3) = repository();
    fs::write(root3.join(".gitignore"), ".semctx/\n").unwrap();
    fs::write(
        root3.join(".semctx/semantic/goals.sem"),
        declaration_for("realizes", &digest),
    )
    .unwrap();
    fs::write(root3.join("proof.txt"), proof).unwrap();
    initialize_git(&root3);
    git(&root3, &["add", "."]);
    git(&root3, &["add", "-f", ".semctx/semantic/goals.sem"]);
    git(&root3, &["commit", "-qm", "Unsupported relation kind"]);
    success(index(&binary3, &root3));
    let unsupported_kind = graph_with_parity(&binary3, &root3);
    assert_eq!(
        unsupported_kind["freshness"]["verdict"], "FRESH",
        "{unsupported_kind}"
    );
    assert_eq!(
        unsupported_kind["terminalStatus"], "refused",
        "{unsupported_kind}"
    );
    assert_eq!(
        unsupported_kind["reasonCodes"],
        json!(["ATTESTATION_UNBOUND"])
    );
    assert!(unsupported_kind["payload"].is_null());

    // 8. Subdirectory of a Git repository cannot borrow committed files from the parent root.
    let (_temp4, parent, binary4) = repository();
    let sub = parent.join("sub");
    fs::create_dir_all(sub.join("src")).unwrap();
    fs::create_dir_all(sub.join(".semctx/semantic")).unwrap();
    fs::write(
        parent.join(".gitignore"),
        ".semctx/\nsub/.semctx/\nsub/proof.txt\n",
    )
    .unwrap();
    fs::write(
        parent.join(".semctx/semantic/goals.sem"),
        declaration_for("decomposes_to", &digest),
    )
    .unwrap();
    fs::write(parent.join("proof.txt"), proof).unwrap();
    fs::write(
        sub.join("src/payment.ts"),
        fs::read(parent.join("src/payment.ts")).unwrap(),
    )
    .unwrap();
    fs::write(
        sub.join(".semctx/config.json"),
        fs::read(parent.join(".semctx/config.json")).unwrap(),
    )
    .unwrap();
    initialize_git(&parent);
    git(&parent, &["add", "."]);
    git(&parent, &["add", "-f", ".semctx/semantic/goals.sem"]);
    git(
        &parent,
        &["commit", "-qm", "Parent commits proof and declaration"],
    );
    // Untracked/ignored copies inside sub/ with identical bytes to parent/
    fs::write(
        sub.join(".semctx/semantic/goals.sem"),
        declaration_for("decomposes_to", &digest),
    )
    .unwrap();
    fs::write(sub.join("proof.txt"), proof).unwrap();
    success(index(&binary4, &sub));
    let sub_refused = graph_with_parity(&binary4, &sub);
    assert_eq!(
        sub_refused["freshness"]["verdict"], "FRESH",
        "{sub_refused}"
    );
    assert_eq!(sub_refused["terminalStatus"], "refused", "{sub_refused}");
    assert_eq!(sub_refused["reasonCodes"], json!(["ATTESTATION_UNBOUND"]));
    assert!(sub_refused["payload"].is_null());
}

use std::collections::BTreeSet;

use semctx_canonical::{canonical_json, digest_canonical};
use serde_json::{Value, json};

pub(crate) fn compare_utf16(left: &str, right: &str) -> std::cmp::Ordering {
    left.encode_utf16().cmp(right.encode_utf16())
}

pub(crate) fn sorted_unique(values: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut items: Vec<String> = values.into_iter().collect();
    items.sort_by(|left, right| compare_utf16(left, right));
    items.dedup();
    items
}

fn profile_rank(profile: &str) -> Option<u8> {
    match profile {
        "local_patch" => Some(0),
        "refactor" => Some(1),
        "feature" => Some(2),
        "redesign" => Some(3),
        "migration" => Some(4),
        _ => None,
    }
}

fn risk_rank(risk: &str) -> Option<u8> {
    match risk {
        "R0" => Some(0),
        "R1" => Some(1),
        "R2" => Some(2),
        "R3" => Some(3),
        _ => None,
    }
}

fn profile_altitude(profile: &str) -> Option<u64> {
    match profile {
        "local_patch" => Some(1),
        "refactor" => Some(2),
        "feature" => Some(3),
        "redesign" => Some(5),
        "migration" => Some(6),
        _ => None,
    }
}

fn profile_risk(profile: &str) -> Option<&'static str> {
    match profile {
        "local_patch" => Some("R1"),
        "refactor" | "feature" => Some("R2"),
        "redesign" | "migration" => Some("R3"),
        _ => None,
    }
}

fn profile_for_mode(mode: &str) -> Option<&'static str> {
    match mode {
        "migration" => Some("migration"),
        "feature" => Some("feature"),
        "refactor" | "performance" => Some("refactor"),
        "bugfix" | "security" => Some("local_patch"),
        _ => None,
    }
}

fn infer_risk(mode: &str, signals: &[String]) -> &'static str {
    let contains_any = |needles: &[&str]| {
        signals.iter().any(|signal| {
            let lower = signal.to_lowercase();
            needles.iter().any(|needle| lower.contains(needle))
        })
    };
    if matches!(mode, "migration" | "security")
        || contains_any(&["critical", "security", "cutover", "delete"])
    {
        "R3"
    } else if matches!(mode, "feature" | "refactor" | "performance")
        || contains_any(&["cross-package", "architecture", "data"])
    {
        "R2"
    } else if signals.is_empty() {
        "R0"
    } else {
        "R1"
    }
}

fn profile_for_risk(risk: &str, mode: &str) -> &'static str {
    if mode == "migration" {
        "migration"
    } else if risk == "R3" {
        "redesign"
    } else if risk == "R2" {
        if mode == "feature" {
            "feature"
        } else {
            "refactor"
        }
    } else {
        "local_patch"
    }
}

fn profile_for_altitude(altitude: u64, mode: &str) -> &'static str {
    if mode == "migration" {
        "migration"
    } else if altitude >= 5 {
        "redesign"
    } else if altitude >= 3 {
        "feature"
    } else if altitude == 2 {
        "refactor"
    } else {
        "local_patch"
    }
}

fn candidate_allowed(candidate: &str, mode: &str, has_authored_target: bool) -> bool {
    match candidate {
        "migration" => mode == "migration" && has_authored_target,
        "redesign" => has_authored_target,
        "feature" => mode == "feature",
        "refactor" => matches!(mode, "refactor" | "performance"),
        "local_patch" => mode != "migration",
        _ => false,
    }
}

pub(crate) fn select_profile(
    mode: &str,
    risk_signals: &[String],
    profile_candidate: Option<&str>,
    altitude_candidate: Option<u64>,
    has_authored_target: bool,
) -> Option<(&'static str, &'static str, u64, Vec<String>)> {
    let mode_floor = profile_for_mode(mode)?;
    let signal_risk = infer_risk(mode, risk_signals);
    let risk_floor = profile_for_risk(signal_risk, mode);
    let altitude_value = altitude_candidate.unwrap_or(0);
    if altitude_value > 6 {
        return None;
    }
    let altitude_floor = profile_for_altitude(altitude_value, mode);
    let minimum = [mode_floor, risk_floor, altitude_floor]
        .into_iter()
        .max_by_key(|profile| profile_rank(profile))?;
    let mut profile = minimum;
    let mut notes = vec![
        format!("profile_floor:mode:{mode_floor}"),
        format!("profile_floor:risk:{risk_floor}"),
        format!("profile_floor:altitude:{altitude_floor}"),
    ];
    if let Some(candidate) = profile_candidate {
        let accepted = candidate_allowed(candidate, mode, has_authored_target)
            && profile_rank(candidate)? >= profile_rank(minimum)?;
        if accepted {
            profile = match candidate {
                "local_patch" => "local_patch",
                "refactor" => "refactor",
                "feature" => "feature",
                "redesign" => "redesign",
                "migration" => "migration",
                _ => return None,
            };
            notes.push(format!("profile_candidate_accepted:{candidate}"));
        } else {
            notes.push(format!(
                "profile_candidate_overridden:{candidate}->{minimum}"
            ));
        }
    }
    let base_risk = profile_risk(profile)?;
    let risk = if risk_rank(signal_risk)? >= risk_rank(base_risk)? {
        signal_risk
    } else {
        base_risk
    };
    let required_altitude = profile_altitude(profile)?.max(altitude_value);
    if matches!(profile, "redesign" | "migration") && !has_authored_target {
        notes.push(format!("target_binding_missing:{profile}:diagnostic_only"));
    }
    Some((profile, risk, required_altitude, sorted_unique(notes)))
}

fn profile_phases(profile: &str) -> Option<&'static [&'static str]> {
    match profile {
        "local_patch" => Some(&["localize", "bind_repository", "verify"]),
        "refactor" => Some(&["characterize", "preserve", "bind_repository", "verify"]),
        "feature" => Some(&[
            "define_capability",
            "refine_contract",
            "bind_repository",
            "verify",
        ]),
        "redesign" => Some(&[
            "capture_baseline",
            "define_target",
            "refine_architecture",
            "bind_repository",
            "verify",
        ]),
        _ => None,
    }
}

pub(crate) fn concrete_edit_required(profile: &str) -> Option<bool> {
    match profile {
        "local_patch" | "refactor" | "migration" => Some(true),
        "feature" | "redesign" => Some(false),
        _ => None,
    }
}

pub(crate) fn default_expectation(envelope: &Value, profile: &str) -> Option<Value> {
    let (kind, level) = match profile {
        "local_patch" => ("contract", 2),
        "refactor" => ("invariant", 4),
        "feature" => ("capability", 3),
        "redesign" => ("target_element", 5),
        "migration" => ("target_element", 6),
        _ => return None,
    };
    let change_id = envelope["changeId"].as_str()?;
    let statement = envelope["expectedBehaviorDelta"]
        .as_array()
        .and_then(|items| items.first())
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| format!("Realize authored change {change_id}"));
    Some(json!({
        "schemaVersion": 1,
        "expectationId": format!("expectation:{change_id}:{profile}"),
        "kind": kind,
        "level": level,
        "required": true,
        "subjectId": change_id,
        "statement": statement,
        "acceptanceEvidenceIds": [],
    }))
}

pub(crate) fn template_refinement_steps(
    profile: &str,
    expectations: &[Value],
    edits: &[Value],
) -> Option<Vec<Value>> {
    let phases = profile_phases(profile)?;
    let high = sorted_unique(expectations.iter().filter_map(|item| {
        (item["level"].as_u64()? >= 4)
            .then(|| item["expectationId"].as_str().map(ToOwned::to_owned))?
    }));
    let low = sorted_unique(expectations.iter().filter_map(|item| {
        (item["level"].as_u64()? < 4)
            .then(|| item["expectationId"].as_str().map(ToOwned::to_owned))?
    }));
    let combined = sorted_unique(high.iter().cloned().chain(low.iter().cloned()));
    let edit_ids = sorted_unique(
        edits
            .iter()
            .filter_map(|edit| edit["editId"].as_str().map(ToOwned::to_owned)),
    );
    Some(
        phases
            .iter()
            .enumerate()
            .map(|(index, phase)| {
                let from_ids = if index == 0 {
                    high.clone()
                } else {
                    combined.clone()
                };
                let to_ids = if index + 1 == phases.len() {
                    combined.clone()
                } else {
                    low.clone()
                };
                let repo_edits = if matches!(
                    *phase,
                    "bind_repository" | "introduce_parallel" | "cutover_replacement"
                ) {
                    edit_ids.clone()
                } else {
                    Vec::new()
                };
                json!({
                    "schemaVersion": 1,
                    "stepId": format!("refinement:{profile}:{:02}:{phase}", index + 1),
                    "order": index,
                    "fromExpectationIds": from_ids,
                    "toExpectationIds": to_ids,
                    "repositoryEditIds": repo_edits,
                    "completionEvidenceRequirementIds": [],
                })
            })
            .collect(),
    )
}

pub(crate) fn snapshot_architecture(
    graph: &Value,
    id: &str,
    commit: &str,
    captured_at: &str,
) -> Option<Value> {
    let mut elements = Vec::new();
    for node in graph["nodes"].as_array()? {
        if node["appliesAtLevel"].is_null() || node["category"].is_null() {
            continue;
        }
        let node_id = node["id"].as_str()?;
        if node_id.starts_with("sha256:") {
            continue;
        }
        let fingerprint = canonical_json(&json!({
            "category": node["category"],
            "epistemicStatus": node["epistemicStatus"],
            "label": node["label"],
            "level": node["appliesAtLevel"],
            "metadata": node.get("metadata").cloned().unwrap_or_else(|| json!({})),
            "sourceKind": node["sourceKind"],
        }))
        .ok()?;
        elements.push(json!({
            "id": node_id,
            "level": node["appliesAtLevel"],
            "category": node["category"],
            "fingerprint": fingerprint,
        }));
    }
    elements.sort_by(|left, right| {
        compare_utf16(
            left["id"].as_str().unwrap_or_default(),
            right["id"].as_str().unwrap_or_default(),
        )
    });
    if !graph["refinementRelations"].as_array()?.is_empty() {
        return None;
    }
    let mut relations = Vec::new();
    for edge in graph["structuralEdges"].as_array()? {
        let mut evidence_refs = edge["evidenceRefs"]
            .as_array()?
            .iter()
            .map(|value| value.as_str().map(ToOwned::to_owned))
            .collect::<Option<Vec<_>>>()?;
        evidence_refs.sort_by(|left, right| compare_utf16(left, right));
        let fingerprint = canonical_json(&json!({
            "evidenceRefs": evidence_refs,
            "sourceRelation": edge.get("sourceRelation").and_then(Value::as_str).unwrap_or(""),
        }))
        .ok()?;
        relations.push(json!({
            "from": edge["from"],
            "to": edge["to"],
            "relation": edge["relation"],
            "fingerprint": fingerprint,
        }));
    }
    relations.sort_by(|left, right| {
        let key = |value: &Value| {
            format!(
                "{}\0{}\0{}",
                value["from"].as_str().unwrap_or_default(),
                value["relation"].as_str().unwrap_or_default(),
                value["to"].as_str().unwrap_or_default()
            )
        };
        compare_utf16(&key(left), &key(right))
    });
    Some(json!({
        "id": id,
        "commit": commit,
        "capturedAt": captured_at,
        "elements": elements,
        "relations": relations,
    }))
}

pub(crate) fn clean_observation_bundle(
    observed: &Value,
    bundle: &Value,
) -> Option<(Value, Value, String)> {
    let indexed: Value =
        serde_json::from_str(observed["indexMetadata"]["control_index_snapshot_v1"].as_str()?)
            .ok()?;
    let baseline = &bundle["baseline"];
    let graph = &observed["graph"];
    let diff = digest_canonical(&json!({
        "domain": "SEMCTX_CANDIDATE_DIFF_V1",
        "changes": [],
        "observedHunkIds": [],
    }))
    .ok()?;
    let commit = bundle["planningCommit"].as_str()?;
    let captured_at = indexed["capturedAt"].as_str()?;
    let graph_seal = observed["coordinateGraphSeal"].as_str()?;
    let baseline_id = format!("baseline:{graph_seal}");
    let candidate_id = format!("observation:{diff}");
    let baseline_arch =
        snapshot_architecture(graph, &baseline_id, &format!("git:{commit}"), captured_at)?;
    let candidate_arch = snapshot_architecture(graph, &candidate_id, commit, captured_at)?;
    let baseline_arch_hash = digest_canonical(&baseline_arch).ok()?;
    let candidate_arch_hash = digest_canonical(&candidate_arch).ok()?;
    let mut observation = json!({
        "schemaVersion": 1,
        "kind": "observation_analysis",
        "baselineSealHash": baseline["freshnessSealHash"],
        "candidateDiffHash": diff,
        "analyzerConfigHash": baseline["analyzerConfigHash"],
        "toolVersion": baseline["toolVersion"],
        "changes": [],
        "candidateGraphHash": graph_seal,
        "candidateArchitectureHash": candidate_arch_hash,
        "completeness": "complete",
        "incompleteReasons": [],
    });
    observation["analysisHash"] = json!(domain_hash(
        "SEMCTX_OBSERVATION_ANALYSIS_V1\0",
        &observation
    )?);
    let delta = json!({
        "currentSnapshotId": baseline_id,
        "targetSnapshotId": candidate_id,
        "added": [],
        "removed": [],
        "changed": [],
        "addedRelations": [],
        "removedRelations": [],
        "changedRelations": [],
        "changedInvariantIds": [],
    });
    let mut analysis = json!({
        "schemaVersion": 1,
        "kind": "reconciliation_analysis",
        "executionAuthority": "none",
        "planningBundleHash": bundle["bundleHash"],
        "planningCommit": commit,
        "observedDiffHash": diff,
        "observationAnalysis": observation,
        "candidateGraphHash": graph_seal,
        "baselineArchitectureHash": baseline_arch_hash,
        "candidateArchitectureHash": candidate_arch_hash,
        "architectureDeltaHash": domain_hash("SEMCTX_RECONCILIATION_ARCHITECTURE_DELTA_V1\0", &delta)?,
        "architectureDelta": delta,
        "observedHunks": [],
        "hunkBindings": [],
        "liftedImpacts": [],
        "evidenceInputs": [],
        "evidenceEvaluations": [],
        "roundTripCoverages": [],
        "traversalBudgetExhausted": false,
        "advisoryDiagnostics": [],
    });
    analysis["analysisHash"] = json!(domain_hash(
        "SEMCTX_RECONCILIATION_ANALYSIS_V1\0",
        &analysis
    )?);
    let report = clean_missing_edit_reconcile(bundle, &analysis["observationAnalysis"], &diff)?;
    Some((analysis, report, diff))
}

pub(crate) fn clean_missing_edit_reconcile(
    bundle: &Value,
    observation: &Value,
    observed_diff: &str,
) -> Option<Value> {
    let envelope = &bundle["taskEnvelope"];
    let change_set = &bundle["semanticChangeSet"];
    let baseline = &bundle["baseline"];
    let commit = bundle["planningCommit"].as_str()?;
    let edits = change_set["repositoryEditExpectations"].as_array()?;
    let [edit] = edits.as_slice() else {
        return None;
    };
    if edit["required"] != true {
        return None;
    }
    let edit_id = edit["editId"].as_str()?;
    let linked: BTreeSet<&str> = edits
        .iter()
        .filter(|item| item["required"] == true)
        .filter_map(|item| item["expectedLiftedExpectationIds"].as_array())
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let required_round_trips: Vec<String> = change_set["semanticExpectations"]
        .as_array()?
        .iter()
        .filter_map(|expectation| {
            let id = expectation["expectationId"].as_str()?;
            (expectation["required"] == true && linked.contains(id)).then(|| id.to_owned())
        })
        .collect();
    let mut advisories = Vec::new();
    let mut secondary_insufficiencies = Vec::new();
    if !required_round_trips.is_empty() {
        secondary_insufficiencies.push("ROUND_TRIP_UNPROVEN");
        for expectation_id in &required_round_trips {
            let mut subject_ids = vec![expectation_id.clone()];
            for candidate in edits {
                if candidate["required"] == true
                    && candidate["expectedLiftedExpectationIds"]
                        .as_array()
                        .is_some_and(|ids| ids.iter().any(|id| id == expectation_id.as_str()))
                    && let Some(id) = candidate["editId"].as_str()
                {
                    subject_ids.push(id.to_owned());
                }
            }
            subject_ids.sort_by(|left, right| compare_utf16(left, right));
            subject_ids.dedup();
            advisories.push(json!({
                "code": "ROUND_TRIP_ADVISORY_ONLY",
                "message": "Round-trip does not connect the exact semantic expectation to its matched edit.",
                "subjectIds": subject_ids,
            }));
        }
    }
    let mut report = json!({
        "schemaVersion": 1,
        "kind": "reconcile_diff",
        "changeSetId": change_set["changeSetId"],
        "changeSetHash": change_set["changeSetHash"],
        "envelopeId": envelope["envelopeId"],
        "envelopeHash": envelope["envelopeHash"],
        "planningCommit": commit,
        "observedCommit": commit,
        "baselineSealHash": baseline["freshnessSealHash"],
        "observedWorkingDiffHash": observed_diff,
        "terminalStatus": "VIOLATED",
        "primaryReason": "MISSING_PLANNED_EDIT",
        "reasonCodes": ["MISSING_PLANNED_EDIT"],
        "requiredPlannedEditIds": [edit_id],
        "matchedPlannedEdits": [],
        "missingPlannedEditIds": [edit_id],
        "observedHunkIds": [],
        "unplannedCoordinateIds": [],
        "scopeEscapes": [],
        "invariantDriftIds": [],
        "undeclaredLiftedExpectationIds": [],
        "requiredTargetElementIds": [],
        "targetRealizationFindings": [],
        "requiredEvidenceRequirementIds": [],
        "evidenceEvaluations": [],
        "certifiedRoundTrips": [],
        "requiredRoundTripExpectationIds": required_round_trips,
        "observationAnalysis": {
            "analysisHash": observation["analysisHash"],
            "completeness": "complete"
        },
        "advisoryDiagnostics": advisories,
        "secondaryInsufficiencies": secondary_insufficiencies,
    });
    report["reportHash"] = json!(domain_hash("SEMCTX_RECONCILE_DIFF_REPORT_V1\0", &report)?);
    Some(report)
}

fn domain_hash(domain: &str, value: &Value) -> Option<String> {
    digest_canonical(&json!({"domain": domain, "value": value})).ok()
}

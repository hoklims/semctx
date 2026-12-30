use std::path::Path;

use semctx_canonical::{canonical_json, digest_canonical};
use serde_json::{Map, Value, json};

#[cfg(all(
    unix,
    feature = "handoff-explain-preview",
    feature = "control-handoff-capture-cli-preview"
))]
use super::reconcile_dirty_inputs::reconstruct_capture_facts;
use super::reconcile_dirty_inputs::reconstruct_cli_facts;

const MAX_HUNK_WIRE_BYTES: usize = 1024 * 1024;

fn bound_dirty_hunk(bundle: &Value, observed: &Value) -> Option<Value> {
    let scope = &bundle["semanticChangeSet"]["declaredReconciliationScope"];
    let envelope = &bundle["taskEnvelope"];
    let [binding] = envelope["resolvedBindings"].as_array()?.as_slice() else {
        return None;
    };
    let [edit] = bundle["semanticChangeSet"]["repositoryEditExpectations"]
        .as_array()?
        .as_slice()
    else {
        return None;
    };
    if observed["planningBaseline"] != bundle["baseline"]
        || observed["indexSeal"] != envelope["indexSeal"]
        || observed["graphSeal"] != envelope["coordinateGraphSeal"]
        || observed["current"]["headCommit"] != bundle["planningCommit"]
        || observed["changeId"] != envelope["changeId"]
        || observed["changedPath"] != edit["path"]
        || binding["repositoryPath"] != edit["path"]
        || scope["kind"] != "file"
        || scope["path"] != edit["path"]
        || scope["bindingId"] != binding["bindingId"]
        || scope != &envelope["declaredReconciliationScope"]
        || edit["kind"] != "modify"
        || edit["required"] != true
        || edit["expectedLiftedExpectationIds"] != json!([])
        || edit["acceptanceEvidenceIds"] != json!([])
        || bundle["semanticChangeSet"]["semanticExpectations"] != json!([])
    {
        return None;
    }
    let path = observed["changedPath"].as_str()?;
    let identity = observed["current"]["repositoryIdentity"].as_str()?;
    let mut hunk = observed.get("singleHunk")?.as_object()?.clone();
    let raw = hunk.remove("rawHunkBytes")?;
    let raw = raw.as_array()?;
    let wire_size = raw
        .iter()
        .enumerate()
        .try_fold(2usize, |size, (index, byte)| {
            let digits = (index as u32).checked_ilog10().unwrap_or(0) as usize + 1;
            let byte_digits = byte.as_u64()?.checked_ilog10().unwrap_or(0) as usize + 1;
            size.checked_add(digits + byte_digits + 4)
        })?;
    if wire_size > MAX_HUNK_WIRE_BYTES {
        return None;
    }
    let raw_bytes: Map<_, _> = raw
        .iter()
        .enumerate()
        .map(|(index, byte)| (index.to_string(), byte.clone()))
        .collect();
    hunk.insert("rawHunkBytes".into(), Value::Object(raw_bytes));
    let hunk_id = hunk.get("identity")?.as_str()?;
    let changes = &observed["changes"];
    let diff = observed["current"]["workingDiffHash"].as_str()?;
    let initial = &observed["sourceCapture"];
    let [source] = initial["files"].as_array()?.as_slice() else {
        return None;
    };
    if source["relPath"] != path {
        return None;
    }

    let baseline = &observed["graph"];
    let graph_nodes = baseline["nodes"].as_array()?;
    let repo_coordinates = graph_nodes
        .iter()
        .filter(|node| {
            node["plane"] == "repo"
                && node["references"].as_array().is_some_and(|references| {
                    references
                        .iter()
                        .filter_map(Value::as_str)
                        .any(|reference| {
                            reference == path
                                || reference.rsplit_once(':').is_some_and(|(file, line)| {
                                    file == path
                                        && !line.is_empty()
                                        && line.bytes().all(|byte| byte.is_ascii_digit())
                                })
                        })
                })
        })
        .map(|node| node["id"].clone())
        .collect::<Vec<_>>();
    if repo_coordinates.as_slice() != [binding["coordinateId"].clone()]
        || edit["coordinateIds"] != json!(repo_coordinates)
        || baseline["refinementRelations"] != json!([])
        || baseline["coverage"][0]["coordinateIds"] != json!([])
    {
        return None;
    }
    let post_image = if path.ends_with(".sql") {
        let composed = semctx_sql_index::sql_composition_fragment(initial).ok()?;
        crate::mcp_dispatch::control_graph::project(&composed["rows"], None)?
    } else if path.ends_with(".rs") {
        let post_rows = observed.get("postImageRows").filter(|value| !value.is_null())?;
        crate::mcp_dispatch::control_graph::project(post_rows, None)?
    } else {
        return None;
    };
    let mut candidate = baseline.clone();
    let nodes = candidate["nodes"].as_array_mut()?;
    nodes.retain(|node| node["plane"] != "repo");
    nodes.extend(post_image["nodes"].as_array()?.iter().cloned());
    let l0 = json!({
        "id":hunk_id, "plane":"observed", "sourceId":hunk_id, "sourceKind":"observed_diff_hunk",
        "appliesAtLevel":0,"category":"syntax","label":format!("{path}:{}", hunk["newRange"]["start"].as_u64()?),
        "epistemicStatus":"statically_observed","references":[hunk_id],
        "metadata":{"normalizedPath":path,"repositoryIdentity":identity},
    });
    nodes.push(l0.clone());
    nodes.sort_by(|left, right| {
        left["id"]
            .as_str()
            .unwrap_or_default()
            .encode_utf16()
            .cmp(right["id"].as_str().unwrap_or_default().encode_utf16())
    });
    candidate["structuralEdges"] = post_image["structuralEdges"].clone();
    candidate["coverage"][0] = json!({"level":0,"categories":["syntax"],"coordinateIds":[hunk_id]});
    let graph_hash = digest_canonical(&candidate).ok()?;
    Some(json!({
        "workingDiffHash":diff,"changes":changes,"candidateGraphHash":graph_hash,"candidateGraph":candidate,
        "baselineGraph":baseline,"stateCapture":observed["stateCapture"],
        "repositoryIdentity":identity,
        "observedNode":l0,"observedHunks":[hunk],
        "hunkBindings":[{"hunkId":hunk_id,"coordinateIds":repo_coordinates,"editIds":[edit["editId"]]}],
        "matchedPlannedEdits":[{"editId":edit["editId"],"observedHunkIds":[hunk_id]}],
    }))
}

fn single_architecture_element(graph: &Value) -> Option<Value> {
    let nodes = graph["nodes"].as_array()?;
    let mut mapped_nodes = nodes.iter().filter(|node| {
        !node["appliesAtLevel"].is_null()
            && !node["category"].is_null()
            && !node["id"]
                .as_str()
                .is_some_and(|id| id.starts_with("sha256:"))
    });
    let goal = mapped_nodes.next()?;
    if mapped_nodes.next().is_some()
        || goal["sourceKind"] != "goal"
        || graph["refinementRelations"] != json!([])
        || graph["structuralEdges"]
            .as_array()?
            .iter()
            .any(|edge| edge["from"] == goal["id"] && edge["to"] == goal["id"])
    {
        return None;
    }
    let fingerprint = canonical_json(&json!({
        "category":goal["category"],"epistemicStatus":goal["epistemicStatus"],
        "label":goal["label"],"level":goal["appliesAtLevel"],
        "metadata":goal.get("metadata").cloned().unwrap_or_else(||json!({})),
        "sourceKind":goal["sourceKind"],
    }))
    .ok()?;
    Some(json!({
        "id":goal["id"],"level":goal["appliesAtLevel"],"category":goal["category"],
        "fingerprint":fingerprint,
    }))
}

fn domain_hash(domain: &str, value: &Value) -> Option<String> {
    digest_canonical(&json!({"domain":domain,"value":value})).ok()
}

#[cfg(all(
    unix,
    feature = "handoff-explain-preview",
    feature = "control-handoff-capture-cli-preview"
))]
pub(in crate::semantic_slice) fn sealed_dirty_observation(
    root: &Path,
    bundle: &Value,
) -> Option<Value> {
    let facts = reconstruct_capture_facts(root)?;
    sealed_observation(bundle, &facts)
}

fn sealed_observation(bundle: &Value, observed: &Value) -> Option<Value> {
    let change_set = &bundle["semanticChangeSet"];
    let envelope = &bundle["taskEnvelope"];
    if bundle.get("acceptedTargetBinding").is_some()
        || change_set["proofObligationIds"] != json!([])
        || change_set["acceptanceEvidenceIds"] != json!([])
        || envelope["proofObligationIds"] != json!([])
        || change_set["profile"] != "local_patch"
    {
        return None;
    }
    let observation = bound_dirty_hunk(bundle, observed)?;
    let capture = &observation["stateCapture"];
    let current_element = single_architecture_element(&observation["baselineGraph"])?;
    if single_architecture_element(&observation["candidateGraph"]).as_ref()
        != Some(&current_element)
    {
        return None;
    }
    let diff = observation["workingDiffHash"].as_str()?;
    let graph_seal = capture["graphSeal"].as_str()?;
    let commit = bundle["planningCommit"].as_str()?;
    let captured_at = capture["indexedSnapshot"]["capturedAt"].as_str()?;
    let baseline_id = format!("baseline:{graph_seal}");
    let candidate_id = format!("observation:{diff}");
    let architecture = |id: &str, commit: &str| {
        digest_canonical(&json!({
            "id":id,"commit":commit,"capturedAt":captured_at,"relations":[],"elements":[current_element],
        })).ok()
    };
    let baseline_architecture = architecture(&baseline_id, &format!("git:{commit}"))?;
    let candidate_architecture = architecture(&candidate_id, commit)?;
    let delta = json!({
        "currentSnapshotId":baseline_id,"targetSnapshotId":candidate_id,
        "added":[],"removed":[],"changed":[],"addedRelations":[],"removedRelations":[],
        "changedRelations":[],"changedInvariantIds":[],
    });
    let baseline = &bundle["baseline"];
    let mut analyzed_observation = json!({
        "schemaVersion":1,"kind":"observation_analysis","baselineSealHash":baseline["freshnessSealHash"],
        "candidateDiffHash":diff,"analyzerConfigHash":baseline["analyzerConfigHash"],"toolVersion":baseline["toolVersion"],
        "changes":observation["changes"],"candidateGraphHash":observation["candidateGraphHash"],
        "candidateArchitectureHash":candidate_architecture,"completeness":"complete","incompleteReasons":[],
    });
    analyzed_observation["analysisHash"] = json!(domain_hash(
        "SEMCTX_OBSERVATION_ANALYSIS_V1\0",
        &analyzed_observation
    )?);
    let mut analysis = json!({
        "schemaVersion":1,"kind":"reconciliation_analysis","executionAuthority":"none",
        "planningBundleHash":bundle["bundleHash"],"planningCommit":commit,"observedDiffHash":diff,
        "observationAnalysis":analyzed_observation,"candidateGraphHash":observation["candidateGraphHash"],
        "baselineArchitectureHash":baseline_architecture,"candidateArchitectureHash":candidate_architecture,
        "architectureDeltaHash":domain_hash("SEMCTX_RECONCILIATION_ARCHITECTURE_DELTA_V1\0",&delta)?,
        "architectureDelta":delta,"observedHunks":observation["observedHunks"],
        "hunkBindings":observation["hunkBindings"],
        "liftedImpacts":[{"hunkId":observation["observedNode"]["id"],"expectationIds":[],"semanticSubjectIds":[]}],
        "evidenceInputs":[],"evidenceEvaluations":[],"roundTripCoverages":[],
        "traversalBudgetExhausted":false,"advisoryDiagnostics":[],
    });
    analysis["analysisHash"] = json!(domain_hash(
        "SEMCTX_RECONCILIATION_ANALYSIS_V1\0",
        &analysis
    )?);
    let state_token = state_token(capture)?;
    Some(json!({
        "sealedAnalysis":analysis,"stateToken":state_token,"candidateGraph":observation["candidateGraph"],
        "repositoryIdentity":observation["repositoryIdentity"],"matchedPlannedEdits":observation["matchedPlannedEdits"],
    }))
}

pub(in crate::semantic_slice) fn report_for_single_bound_edit(
    bundle: &Value,
    snapshot: &Value,
) -> Option<Value> {
    let analysis = &snapshot["sealedAnalysis"];
    let change_set = &bundle["semanticChangeSet"];
    let envelope = &bundle["taskEnvelope"];
    let [edit] = change_set["repositoryEditExpectations"]
        .as_array()?
        .as_slice()
    else {
        return None;
    };
    let [matched] = snapshot["matchedPlannedEdits"].as_array()?.as_slice() else {
        return None;
    };
    let [hunk] = analysis["observedHunks"].as_array()?.as_slice() else {
        return None;
    };
    let [binding] = analysis["hunkBindings"].as_array()?.as_slice() else {
        return None;
    };
    if edit["required"] != true
        || matched["editId"] != edit["editId"]
        || matched["observedHunkIds"] != json!([hunk["identity"]])
        || binding["editIds"] != json!([edit["editId"]])
        || binding["coordinateIds"] != edit["coordinateIds"]
        || binding["hunkId"] != hunk["identity"]
        || analysis["observationAnalysis"]["completeness"] != "complete"
    {
        return None;
    }
    let mut report = json!({
        "schemaVersion":1,"kind":"reconcile_diff",
        "changeSetId":change_set["changeSetId"],"changeSetHash":change_set["changeSetHash"],
        "envelopeId":envelope["envelopeId"],"envelopeHash":envelope["envelopeHash"],
        "planningCommit":bundle["planningCommit"],"observedCommit":analysis["planningCommit"],
        "baselineSealHash":bundle["baseline"]["freshnessSealHash"],"observedWorkingDiffHash":analysis["observedDiffHash"],
        "terminalStatus":"REALIZED","primaryReason":null,"reasonCodes":[],
        "requiredPlannedEditIds":[edit["editId"]],"matchedPlannedEdits":snapshot["matchedPlannedEdits"],"missingPlannedEditIds":[],
        "observedHunkIds":[hunk["identity"]],"unplannedCoordinateIds":[],"scopeEscapes":[],"invariantDriftIds":[],
        "undeclaredLiftedExpectationIds":[],"requiredTargetElementIds":[],"targetRealizationFindings":[],
        "requiredEvidenceRequirementIds":[],"evidenceEvaluations":[],"certifiedRoundTrips":[],
        "requiredRoundTripExpectationIds":[],
        "observationAnalysis":{"analysisHash":analysis["observationAnalysis"]["analysisHash"],"completeness":"complete"},
        "advisoryDiagnostics":[],"secondaryInsufficiencies":[],
    });
    report["reportHash"] = json!(domain_hash("SEMCTX_RECONCILE_DIFF_REPORT_V1\0", &report)?);
    Some(report)
}

fn state_token(capture: &Value) -> Option<String> {
    digest_canonical(&json!({"domain":"SEMCTX_RECONCILIATION_STATE_V1","capture":capture})).ok()
}

fn rust_change_paths(change: &Value) -> Vec<String> {
    let mut paths = Vec::new();
    for key in ["path", "oldPath", "newPath"] {
        if let Some(path) = change[key].as_str() {
            paths.push(path.to_owned());
        }
    }
    paths.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    paths.dedup();
    paths
}

fn rust_edit_matches_change(edit: &Value, change: &Value) -> bool {
    let Some(kind) = edit["kind"].as_str() else {
        return false;
    };
    if change["kind"] != kind {
        return false;
    }
    match kind {
        "modify" => edit["path"] == change["path"],
        "add" => edit["newPath"] == change["newPath"],
        "delete" => edit["oldPath"] == change["oldPath"],
        "rename" => edit["oldPath"] == change["oldPath"] && edit["newPath"] == change["newPath"],
        _ => false,
    }
}

fn rust_coordinate_signature(rows: &Value, coordinate_id: &str) -> Option<String> {
    let nodes = rows["graph"]["nodes"].as_array()?;
    let node = nodes.iter().find(|node| node["id"] == coordinate_id)?;
    digest_canonical(node).ok()
}

pub(crate) fn rust_reconciliation_report(bundle: &Value, observed: &Value) -> Option<Value> {
    let change_set = &bundle["semanticChangeSet"];
    let envelope = &bundle["taskEnvelope"];
    let scope = &change_set["declaredReconciliationScope"];
    let edits = change_set["repositoryEditExpectations"].as_array()?;
    let changes = observed["changes"].as_array()?;
    let hunks = observed["hunks"].as_array()?;
    let unavailable = observed["observationUnavailable"] == true
        || observed["postImageRows"].is_null();

    let scope_path = scope["path"].as_str();
    let mut scope_escapes = Vec::new();
    for change in changes {
        for path in rust_change_paths(change) {
            let in_scope = match scope["kind"].as_str() {
                Some("file") => scope_path == Some(path.as_str()),
                Some("directory" | "prefix") => scope_path
                    .is_some_and(|prefix| path == prefix || path.starts_with(&format!("{prefix}/"))),
                _ => false,
            };
            if !in_scope {
                scope_escapes.push(path);
            }
        }
    }
    scope_escapes.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    scope_escapes.dedup();

    let mut required_edit_ids = Vec::new();
    let mut matched_planned_edits = Vec::new();
    let mut missing_planned_edit_ids = Vec::new();
    for edit in edits {
        let edit_id = edit["editId"].as_str()?;
        let required = edit["required"] == true;
        if required {
            required_edit_ids.push(edit_id.to_owned());
        }
        let matched_hunk_ids: Vec<String> = changes
            .iter()
            .filter(|change| rust_edit_matches_change(edit, change))
            .flat_map(|change| {
                let paths = rust_change_paths(change);
                hunks
                    .iter()
                    .filter(move |hunk| {
                        hunk["normalizedPath"]
                            .as_str()
                            .is_some_and(|p| paths.iter().any(|cp| cp == p))
                    })
                    .filter_map(|hunk| hunk["identity"].as_str().map(str::to_owned))
            })
            .collect();
        let edit_matched = changes
            .iter()
            .any(|change| rust_edit_matches_change(edit, change));
        if edit_matched {
            let mut ids = matched_hunk_ids;
            ids.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
            ids.dedup();
            matched_planned_edits.push(json!({
                "editId": edit_id,
                "observedHunkIds": ids,
            }));
        } else if required {
            missing_planned_edit_ids.push(edit_id.to_owned());
        }
    }
    required_edit_ids.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    missing_planned_edit_ids.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));

    let mut invariant_drift_ids = Vec::new();
    if !unavailable {
        let baseline_rows = &observed["baselineRows"];
        let post_rows = &observed["postImageRows"];
        if let Some(invariants) = observed["authoredInvariants"].as_array() {
            for inv in invariants {
                let Some(inv_id) = inv["id"].as_str() else {
                    continue;
                };
                let Some(links) = inv["repositoryLinks"].as_array() else {
                    continue;
                };
                let drifted = links.iter().any(|link| {
                    let Some(target) = link["ref"].as_str() else {
                        return false;
                    };
                    let before = rust_coordinate_signature(baseline_rows, target);
                    let after = rust_coordinate_signature(post_rows, target);
                    before.is_some() && before != after
                });
                if drifted {
                    invariant_drift_ids.push(inv_id.to_owned());
                }
            }
        }
    }
    invariant_drift_ids.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    invariant_drift_ids.dedup();

    let mut observed_hunk_ids: Vec<String> = hunks
        .iter()
        .filter_map(|hunk| hunk["identity"].as_str().map(str::to_owned))
        .collect();
    observed_hunk_ids.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    observed_hunk_ids.dedup();

    let has_open_unknowns = observed["authoredUnknowns"]
        .as_array()
        .is_some_and(|items| !items.is_empty());
    let mut incomplete_reasons = Vec::new();
    let mut reason_codes = Vec::new();
    let mut secondary_insufficiencies = Vec::new();
    if unavailable {
        incomplete_reasons.push("OBSERVATION_ANALYSIS_UNAVAILABLE");
        reason_codes.push("OBSERVATION_ANALYSIS_UNAVAILABLE");
    }
    if !scope_escapes.is_empty() {
        reason_codes.push("SCOPE_ESCAPE");
    }
    if !invariant_drift_ids.is_empty() {
        reason_codes.push("INVARIANT_DRIFT");
    }
    if !missing_planned_edit_ids.is_empty() {
        reason_codes.push("MISSING_PLANNED_EDIT");
    }
    if has_open_unknowns {
        secondary_insufficiencies.push("OPEN_UNKNOWNS_PRESENT");
    }
    let has_unsatisfied_expectations = change_set["semanticExpectations"]
        .as_array()
        .is_some_and(|items| !items.is_empty())
        || change_set["proofObligationIds"]
            .as_array()
            .is_some_and(|items| !items.is_empty());
    if has_unsatisfied_expectations {
        secondary_insufficiencies.push("REQUIRED_EVIDENCE_UNSATISFIED");
    }
    let terminal_status = if unavailable {
        "INSUFFICIENT_EVIDENCE"
    } else if !scope_escapes.is_empty()
        || !invariant_drift_ids.is_empty()
        || !missing_planned_edit_ids.is_empty()
    {
        "VIOLATED"
    } else if has_unsatisfied_expectations {
        reason_codes.push("REQUIRED_EVIDENCE_UNSATISFIED");
        "INSUFFICIENT_EVIDENCE"
    } else {
        "REALIZED"
    };
    reason_codes.sort_unstable();
    reason_codes.dedup();
    let primary_reason = reason_codes.first().copied();
    let completeness = if unavailable { "incomplete" } else { "complete" };
    let analysis_hash = domain_hash(
        "SEMCTX_OBSERVATION_ANALYSIS_V1\0",
        &json!({
            "baselineSealHash": bundle["baseline"]["freshnessSealHash"],
            "candidateDiffHash": observed["current"]["workingDiffHash"],
            "completeness": completeness,
            "incompleteReasons": incomplete_reasons,
            "executionAuthority": "none",
        }),
    )?;
    let mut report = json!({
        "schemaVersion": 1,
        "kind": "reconcile_diff",
        "executionAuthority": "none",
        "changeSetId": change_set["changeSetId"],
        "changeSetHash": change_set["changeSetHash"],
        "envelopeId": envelope["envelopeId"],
        "envelopeHash": envelope["envelopeHash"],
        "planningCommit": bundle["planningCommit"],
        "observedCommit": observed["current"]["headCommit"],
        "baselineSealHash": bundle["baseline"]["freshnessSealHash"],
        "observedWorkingDiffHash": observed["current"]["workingDiffHash"],
        "terminalStatus": terminal_status,
        "primaryReason": primary_reason,
        "reasonCodes": reason_codes,
        "requiredPlannedEditIds": required_edit_ids,
        "matchedPlannedEdits": matched_planned_edits,
        "missingPlannedEditIds": missing_planned_edit_ids,
        "observedHunkIds": observed_hunk_ids,
        "unplannedCoordinateIds": [],
        "scopeEscapes": scope_escapes,
        "invariantDriftIds": invariant_drift_ids,
        "undeclaredLiftedExpectationIds": [],
        "requiredTargetElementIds": [],
        "targetRealizationFindings": [],
        "requiredEvidenceRequirementIds": [],
        "evidenceEvaluations": [],
        "certifiedRoundTrips": [],
        "requiredRoundTripExpectationIds": [],
        "observationAnalysis": {
            "analysisHash": analysis_hash,
            "completeness": completeness,
        },
        "advisoryDiagnostics": [],
        "secondaryInsufficiencies": secondary_insufficiencies,
    });
    report["reportHash"] = json!(domain_hash("SEMCTX_RECONCILE_DIFF_REPORT_V1\0", &report)?);
    Some(report)
}

pub(crate) fn capture_rust_dirty_diff(root: &Path, head: &str) -> Option<Value> {
    super::reconcile_dirty_inputs::capture_rust_dirty_diff(root, head)
}

pub(crate) fn report(root: &Path, bundle: &Value) -> Option<Value> {
    if super::reconcile_clean::is_rust_bundle(bundle)
        || super::reconcile_dirty_inputs::is_rust_v2_repo(root)
    {
        let facts = super::reconcile_dirty_inputs::reconstruct_rust_facts(root, None)?;
        return rust_reconciliation_report(bundle, &facts);
    }
    let command = super::reconcile_clean::planning_command(bundle)?;
    let task_id = command["taskFrameId"].as_str()?;
    let facts = reconstruct_cli_facts(root, task_id)?;
    let observe = |requested: &str| {
        let frame = &facts["taskFrame"];
        if requested != task_id || frame["id"] != requested {
            return None;
        }
        let observation = json!({
            "baseline":facts["planningBaseline"],
            "coordinateGraphSeal":facts["graphSeal"],
            "indexSeal":facts["indexSeal"],
            "graph":facts["graph"],
            "change":facts["change"],
        });
        Some((observation, frame.clone()))
    };
    use super::plan_change::{PlanningOutcome, outcome_with_binding};
    let PlanningOutcome::Bundle(expected) = outcome_with_binding(&command, |binding| {
        super::bind_scope::report_with_inputs(binding, observe)
    })?
    else {
        return None;
    };
    if expected != *bundle {
        return None;
    }
    let snapshot = sealed_observation(bundle, &facts)?;
    report_for_single_bound_edit(bundle, &snapshot)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_rust_bundle(scope_path: &str, edit: Value) -> Value {
        json!({
            "baseline": {"freshnessSealHash": "sha256:base"},
            "planningCommit": "abc123",
            "taskEnvelope": {
                "envelopeId": "env:1",
                "envelopeHash": "sha256:env",
                "declaredReconciliationScope": {"kind": "file", "path": scope_path},
            },
            "semanticChangeSet": {
                "changeSetId": "cs:1",
                "changeSetHash": "sha256:cs",
                "declaredReconciliationScope": {"kind": "file", "path": scope_path},
                "repositoryEditExpectations": [edit],
                "semanticExpectations": [],
                "proofObligationIds": [],
            },
        })
    }

    #[test]
    fn rust_reconciliation_reports_escape_drift_unknowns_and_unavailable() {
        let bundle = sample_rust_bundle(
            "domain/src/reservation.rs",
            json!({"editId": "e1", "kind": "modify", "path": "domain/src/reservation.rs", "required": true}),
        );
        let base_node = json!({"id": "sym:function:domain/src/reservation.rs:confirm", "name": "confirm"});
        let drifted_node = json!({"id": "sym:function:domain/src/reservation.rs:confirm", "name": "confirm_changed"});
        let observed = json!({
            "current": {"headCommit": "abc123", "workingDiffHash": "sha256:diff"},
            "baselineRows": {"graph": {"nodes": [base_node], "edges": []}},
            "postImageRows": {"graph": {"nodes": [drifted_node], "edges": []}},
            "observationUnavailable": false,
            "authoredInvariants": [{
                "id": "inv.cap",
                "repositoryLinks": [{"kind": "symbol", "ref": "sym:function:domain/src/reservation.rs:confirm"}],
            }],
            "authoredUnknowns": [{"id": "unknown.rust"}],
            "changes": [
                {"kind": "modify", "path": "domain/src/reservation.rs"},
                {"kind": "add", "newPath": "domain/src/other.rs"},
            ],
            "hunks": [{"identity": "hunk:1", "normalizedPath": "domain/src/reservation.rs"}],
        });
        let report = rust_reconciliation_report(&bundle, &observed).unwrap();
        assert_eq!(report["executionAuthority"], "none");
        assert_eq!(report["terminalStatus"], "VIOLATED");
        assert_eq!(report["scopeEscapes"], json!(["domain/src/other.rs"]));
        assert_eq!(report["invariantDriftIds"], json!(["inv.cap"]));
        assert_eq!(report["secondaryInsufficiencies"], json!(["OPEN_UNKNOWNS_PRESENT"]));

        let mut unavailable = observed.clone();
        unavailable["observationUnavailable"] = json!(true);
        unavailable["postImageRows"] = Value::Null;
        let report_unavail = rust_reconciliation_report(&bundle, &unavailable).unwrap();
        assert_eq!(report_unavail["executionAuthority"], "none");
        assert_eq!(report_unavail["terminalStatus"], "INSUFFICIENT_EVIDENCE");
        assert_eq!(report_unavail["primaryReason"], "OBSERVATION_ANALYSIS_UNAVAILABLE");
        assert_eq!(report_unavail["observationAnalysis"]["completeness"], "incomplete");
    }
}

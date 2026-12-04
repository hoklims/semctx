use std::path::Path;

use semctx_canonical::{canonical_json, digest_canonical};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::super::handoff_explain::{dirty::reconstruct_capture_facts, planning_bundle, receipt};

fn bound_dirty_hunk(root: &Path, bundle: &Value) -> Option<Value> {
    let observed = reconstruct_capture_facts(root)?;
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
    if wire_size > super::capture_writer::MAX_RECORD_BYTES {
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
    let initial = semctx_sql_index::capture(root).ok()?;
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
    let composed = semctx_sql_index::sql_composition_fragment(&initial).ok()?;
    let post_image = crate::mcp_dispatch::control_graph::project(&composed["rows"], None)?;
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
    if reconstruct_capture_facts(root).as_ref() != Some(&observed)
        || semctx_sql_index::capture(root).ok().as_ref() != Some(&initial)
    {
        return None;
    }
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

fn sealed_dirty_observation(root: &Path, bundle: &Value) -> Option<Value> {
    planning_bundle::verify_capture_planning_bindings(bundle).ok()?;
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
    let observation = bound_dirty_hunk(root, bundle)?;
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
    let state_token =
        digest_canonical(&json!({"domain":"SEMCTX_RECONCILIATION_STATE_V1","capture":capture}))
            .ok()?;
    Some(json!({
        "sealedAnalysis":analysis,"stateToken":state_token,"candidateGraph":observation["candidateGraph"],
        "repositoryIdentity":observation["repositoryIdentity"],"matchedPlannedEdits":observation["matchedPlannedEdits"],
    }))
}

fn report_for_single_bound_edit(bundle: &Value, snapshot: &Value) -> Option<Value> {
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

fn direct_hash(domain: &[u8], value: &Value) -> Option<String> {
    let mut hash = Sha256::new();
    hash.update(domain);
    hash.update(canonical_json(value).ok()?.as_bytes());
    Some(format!("sha256:{:x}", hash.finalize()))
}

pub(super) fn completed_record(
    root: &Path,
    request: &Value,
) -> Option<Result<Value, &'static str>> {
    let bundle = &request["planningBundle"];
    let pointer = &request["progress"];
    let change_set = &bundle["semanticChangeSet"];
    let envelope = &bundle["taskEnvelope"];
    let [edit] = change_set["repositoryEditExpectations"]
        .as_array()?
        .as_slice()
    else {
        return None;
    };
    if request["schemaVersion"] != 2
        || request.as_object()?.len() != 3
        || pointer["state"] != "step_completed"
        || pointer.as_object()?.len() != 3
        || envelope["profile"] != "local_patch"
        || change_set["profile"] != "local_patch"
        || envelope["risk"] != "R1"
        || envelope["requiredAltitude"] != 1
        || envelope.get("advisoryTargetRef").is_some()
        || envelope["candidateAnchors"] != json!([])
        || envelope["parentIntentIds"] != json!([])
        || envelope["preservedInvariantIds"] != json!([])
        || envelope["nonGoals"] != json!([])
        || envelope["taskFrameSnapshot"]["mode"] != "bugfix"
        || ["capabilitySignals", "riskSignals", "descriptiveNonGoals"]
            .iter()
            .any(|field| envelope["taskFrameSnapshot"][*field] != json!([]))
        || domain_hash(
            "SEMCTX_TASK_FRAME_SNAPSHOT_V1\0",
            &envelope["taskFrameSnapshot"],
        )? != envelope["taskFrameHash"]
        || envelope["resolvedBindings"][0]["provenance"] != "explicit_discovery"
        || change_set["testReferences"] != json!([])
    {
        return None;
    }
    let [localize, bind, verify] = change_set["refinementSteps"].as_array()?.as_slice() else {
        return None;
    };
    for (order, (phase, step)) in [
        ("localize", localize),
        ("bind_repository", bind),
        ("verify", verify),
    ]
    .into_iter()
    .enumerate()
    {
        let edits = if order == 1 {
            json!([edit["editId"]])
        } else {
            json!([])
        };
        if *step
            != json!({
                "schemaVersion":1,"stepId":format!("refinement:local_patch:0{}:{phase}", order+1),
                "order":order,"fromExpectationIds":[],"toExpectationIds":[],
                "repositoryEditIds":edits,"completionEvidenceRequirementIds":[],
            })
        {
            return None;
        }
    }

    let snapshot = sealed_dirty_observation(root, bundle)?;
    let report = report_for_single_bound_edit(bundle, &snapshot)?;
    let current = pointer["currentCoordinateId"].as_str()?;
    let Some(node) = snapshot["candidateGraph"]["nodes"]
        .as_array()?
        .iter()
        .find(|node| node["id"] == current)
    else {
        return Some(Err("PROGRESS_COORDINATE_UNKNOWN"));
    };
    let Some(level) = node["appliesAtLevel"].as_u64() else {
        return Some(Err("PROGRESS_COORDINATE_UNMAPPED"));
    };
    let step = pointer["completedRefinementStepId"].as_str()?;
    if step != bind["stepId"] {
        return Some(Err(
            if step == localize["stepId"] || step == verify["stepId"] {
                "PROGRESS_STEP_NOT_COMPLETE"
            } else {
                "PROGRESS_STEP_UNKNOWN"
            },
        ));
    }
    let analysis = &snapshot["sealedAnalysis"];
    let binding = &analysis["hunkBindings"][0];
    if binding["hunkId"] != current
        && !binding["coordinateIds"]
            .as_array()?
            .iter()
            .any(|id| id == current)
    {
        return Some(Err("PROGRESS_COORDINATE_MISMATCH"));
    }
    let mut progress = json!({
        "state":"step_completed","currentCoordinateId":current,"currentAbstractionLevel":level,
        "completedRefinementStep":{"stepId":step,"order":bind["order"]},
        "matchedRepositoryEditIds":bind["repositoryEditIds"],"certifiedExpectationIds":[],
        "satisfiedEvidenceRequirementIds":[],
    });
    progress["progressHash"] = json!(direct_hash(
        b"SEMCTX_CONTROL_HANDOFF_PROGRESS_V2\0",
        &progress
    )?);
    let descriptive = receipt::descriptive_step_ids(change_set)?;
    let mut capsule = json!({
        "schemaVersion":2,"kind":"control_handoff_capsule","executionAuthority":"none",
        "enforcementMode":"shadow","blockingEnabled":false,"sourceContentCollected":false,
        "planningBundleId":bundle["bundleId"],"planningBundleHash":bundle["bundleHash"],
        "envelopeId":envelope["envelopeId"],"envelopeHash":envelope["envelopeHash"],
        "changeSetId":change_set["changeSetId"],"changeSetHash":change_set["changeSetHash"],
        "planningCommit":bundle["planningCommit"],"descriptiveRefinementStepIds":descriptive,"progress":progress,
        "seals":{
            "coordinateGraphSeal":envelope["coordinateGraphSeal"],"indexSeal":envelope["indexSeal"],
            "baselineFreshnessSeal":envelope["baselineFreshnessSeal"],"reconciliationReportHash":report["reportHash"],
            "reconciliationAnalysisHash":analysis["analysisHash"],"observationAnalysisHash":report["observationAnalysis"]["analysisHash"],
        },
        "repositoryIdentity":snapshot["repositoryIdentity"],"observedCommit":report["observedCommit"],
        "observedWorkingDiffHash":report["observedWorkingDiffHash"],
        "reconciliationTerminalStatus":report["terminalStatus"],"reconciliationReasonCodes":report["reasonCodes"],
        "touchedCoordinateIds":binding["coordinateIds"],"unmappedObservedHunkIds":[],"proofsObtained":[],
        "nextValidTransition":{"kind":"verify_change"},
    });
    capsule["capsuleHash"] = json!(direct_hash(
        b"SEMCTX_CONTROL_HANDOFF_CAPSULE_V2\0",
        &capsule
    )?);
    let record = json!({"schemaVersion":2,"kind":"control_handoff_record","request":request,"capsule":capsule});
    Some(Ok(json!({
        "record":record,"report":report,"stateToken":snapshot["stateToken"],
    })))
}

fn current_state_token(root: &Path) -> Option<String> {
    let fresh = reconstruct_capture_facts(root)?;
    digest_canonical(
        &json!({"domain":"SEMCTX_RECONCILIATION_STATE_V1","capture":fresh["stateCapture"]}),
    )
    .ok()
}

pub(super) fn stable_record(root: &Path, expected_token: &str) -> Result<(), &'static str> {
    (current_state_token(root).as_deref() == Some(expected_token))
        .then_some(())
        .ok_or("CAPTURE_STATE_CHANGED")
}

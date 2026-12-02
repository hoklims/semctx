use std::path::Path;
use std::sync::OnceLock;

use semctx_canonical::{canonical_json, digest_canonical};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::mcp_dispatch::schema_shape::SchemaShape;

use super::handoff_explain::{contract, reader, receipt};
mod analysis;
mod state_token;

pub(crate) fn valid_arguments(arguments: &Value) -> bool {
    let request = &arguments["request"];
    arguments
        .as_object()
        .is_some_and(|fields| fields.len() == 2)
        && request.as_object().is_some_and(|fields| fields.len() == 2)
        && request["schemaVersion"].as_f64() == Some(2.0)
        && request["capsuleHash"]
            .as_str()
            .is_some_and(super::handoff_explain::valid_hash)
}

pub(crate) fn report(root: &Path, request: &Value) -> Option<Value> {
    use reader::ReadRefusal;
    let marker = root.join(".semctx");
    if !ordinary(&marker, true)? {
        return Some(refusal("NO_OP", "NON_SEMCTX_REPOSITORY"));
    }
    let has_config = ordinary(&marker.join("config.json"), false)?;
    let has_semantic = ordinary(&marker.join("semantic"), true)?;
    if !has_config && !has_semantic {
        return Some(refusal("NO_OP", "NON_SEMCTX_REPOSITORY"));
    }
    if !has_config || !ordinary(&marker.join("semctx.db"), false)? {
        return Some(refusal("REFUSED", "SEMCTX_REPOSITORY_UNREADY"));
    }
    let requested = request["capsuleHash"].as_str()?;
    static SHAPE: OnceLock<Option<SchemaShape>> = OnceLock::new();
    let schema = SHAPE
        .get_or_init(|| {
            SchemaShape::from_schema(
                serde_json::from_str(include_str!("handoff_explain/schema.json")).ok()?,
            )
            .ok()
        })
        .as_ref()?;
    let read = || {
        reader::read_stored_handoff_address(root, requested, |record| {
            schema.validate(record, "").is_ok()
        })
    };
    let record = match read() {
        Ok(record) => record,
        Err(error) if read().err() == Some(error) => {
            return match error {
                ReadRefusal::Missing => {
                    let working = marker.join("working");
                    let legacy = ordinary(&working, true)?
                        && ordinary(&working.join("handoff.json"), false)?;
                    Some(refusal(
                        "EMPTY",
                        if legacy {
                            "LEGACY_HANDOFF_ONLY"
                        } else {
                            "HANDOFF_NOT_FOUND"
                        },
                    ))
                }
                ReadRefusal::Invalid | ReadRefusal::UnsupportedVersion => {
                    Some(refusal("REFUSED", "HANDOFF_RECORD_INVALID"))
                }
                ReadRefusal::UnsafePath => None,
            };
        }
        Err(_) => return None,
    };
    let actual = record["capsule"]["capsuleHash"].as_str()?;
    if !contract::valid(&record, actual) {
        return None;
    }
    if actual != requested {
        return Some(refusal("REFUSED", "HANDOFF_HASH_MISMATCH"));
    }
    if record["capsule"]["repositoryIdentity"]
        != super::handoff_explain::ordinary_git_identity(root)?
    {
        return Some(refusal("REFUSED", "HANDOFF_REPOSITORY_MISMATCH"));
    }
    let bundle = &record["request"]["planningBundle"];
    let stored = &record["capsule"];
    let pointer = &record["request"]["progress"];
    if pointer["state"] != "not_started" || stored["progress"]["state"] != "not_started" {
        return None;
    }
    let expected_token = match state_token::observe(root) {
        Some(token) => token,
        None => {
            let facts = super::handoff_explain::dirty::reconstruct_resume_facts(root)?;
            let baseline = &bundle["baseline"];
            let envelope = &bundle["taskEnvelope"];
            let [expectation] = bundle["semanticChangeSet"]["semanticExpectations"]
                .as_array()?
                .as_slice()
            else {
                return None;
            };
            let [edit] = bundle["semanticChangeSet"]["repositoryEditExpectations"]
                .as_array()?
                .as_slice()
            else {
                return None;
            };
            let goal_id = format!("semantic:{}", expectation["subjectId"].as_str()?);
            if facts["planningBaseline"] != *baseline
                || facts["graphSeal"] != envelope["coordinateGraphSeal"]
                || facts["indexSeal"] != envelope["indexSeal"]
                || facts["changeId"] != envelope["changeId"]
                || facts["changedPath"] != edit["path"]
                || pointer["currentCoordinateId"] != goal_id
                || !facts["graph"]["nodes"].as_array()?.iter().any(|node| {
                    node["id"] == goal_id && node["appliesAtLevel"] == expectation["level"]
                })
                || facts["current"]["headCommit"] != stored["observedCommit"]
                || facts["current"]["workingDiffHash"] == stored["observedWorkingDiffHash"]
                || read().ok().as_ref() != Some(&record)
                || super::handoff_explain::dirty::reconstruct_resume_facts(root).as_ref()
                    != Some(&facts)
            {
                return None;
            }
            return Some(refusal("REFUSED", "HANDOFF_DIFF_STALE"));
        }
    };
    let analysis = analysis::observe(root, bundle)?;
    let capture = super::verify::reconciliation::capture(root)?;
    let change_set = &bundle["semanticChangeSet"];
    let [expectation] = change_set["semanticExpectations"].as_array()?.as_slice() else {
        return None;
    };
    let [edit] = change_set["repositoryEditExpectations"]
        .as_array()?
        .as_slice()
    else {
        return None;
    };
    let goal_id = format!("semantic:{}", expectation["subjectId"].as_str()?);
    if pointer["currentCoordinateId"] != goal_id || capture["baseline"] != bundle["baseline"] {
        return None;
    }
    let goal = capture["graph"]["nodes"]
        .as_array()?
        .iter()
        .find(|node| node["id"] == goal_id)?;
    let edit_id = edit["editId"].as_str()?;
    let expectation_id = expectation["expectationId"].as_str()?;
    let mut subjects = [edit_id, expectation_id];
    subjects.sort_by(|left, right| left.encode_utf16().cmp(right.encode_utf16()));
    let commit = bundle["planningCommit"].as_str()?;
    let baseline = &bundle["baseline"];
    let envelope = &bundle["taskEnvelope"];
    let mut report = json!({
        "schemaVersion":1,"kind":"reconcile_diff","changeSetId":change_set["changeSetId"],
        "changeSetHash":change_set["changeSetHash"],"envelopeId":envelope["envelopeId"],
        "envelopeHash":envelope["envelopeHash"],"planningCommit":commit,"observedCommit":commit,
        "baselineSealHash":baseline["freshnessSealHash"],"observedWorkingDiffHash":analysis["observedDiffHash"],
        "terminalStatus":"VIOLATED","primaryReason":"MISSING_PLANNED_EDIT","reasonCodes":["MISSING_PLANNED_EDIT"],
        "requiredPlannedEditIds":[edit_id],"matchedPlannedEdits":[],"missingPlannedEditIds":[edit_id],
        "observedHunkIds":[],"unplannedCoordinateIds":[],"scopeEscapes":[],"invariantDriftIds":[],
        "undeclaredLiftedExpectationIds":[],"requiredTargetElementIds":[],"targetRealizationFindings":[],
        "requiredEvidenceRequirementIds":[],"evidenceEvaluations":[],"certifiedRoundTrips":[],
        "requiredRoundTripExpectationIds":[expectation_id],
        "observationAnalysis":{"analysisHash":analysis["observationAnalysis"]["analysisHash"],"completeness":"complete"},
        "advisoryDiagnostics":[{"code":"ROUND_TRIP_ADVISORY_ONLY",
            "message":"Round-trip does not connect the exact semantic expectation to its matched edit.",
            "subjectIds":subjects}],
        "secondaryInsufficiencies":["ROUND_TRIP_UNPROVEN"],
    });
    report["reportHash"] = json!(
        digest_canonical(&json!({"domain":"SEMCTX_RECONCILE_DIFF_REPORT_V1\0","value":report}))
            .ok()?
    );
    let mut progress = json!({
        "state":"not_started","currentCoordinateId":goal_id,"currentAbstractionLevel":goal["appliesAtLevel"],
        "completedRefinementStep":null,"matchedRepositoryEditIds":[],"certifiedExpectationIds":[],"satisfiedEvidenceRequirementIds":[],
    });
    progress["progressHash"] = json!(direct_hash(
        "SEMCTX_CONTROL_HANDOFF_PROGRESS_V2\0",
        &progress
    )?);
    let descriptive = receipt::descriptive_step_ids(change_set)?;
    let next = change_set["refinementSteps"]
        .as_array()?
        .iter()
        .find(|step| {
            step["stepId"]
                .as_str()
                .is_some_and(|id| !descriptive.contains(&id))
        })?;
    let identity = format!("repo:{}", root.file_name()?.to_str()?);
    let mut rebuilt = json!({
        "schemaVersion":2,"kind":"control_handoff_capsule","executionAuthority":"none",
        "enforcementMode":"shadow","blockingEnabled":false,"sourceContentCollected":false,
        "planningBundleId":bundle["bundleId"],"planningBundleHash":bundle["bundleHash"],
        "envelopeId":envelope["envelopeId"],"envelopeHash":envelope["envelopeHash"],
        "changeSetId":change_set["changeSetId"],"changeSetHash":change_set["changeSetHash"],
        "planningCommit":commit,"descriptiveRefinementStepIds":descriptive,"progress":progress,
        "seals":{
            "coordinateGraphSeal":capture["coordinateGraphSeal"],"indexSeal":capture["indexSeal"],
            "baselineFreshnessSeal":baseline["freshnessSealHash"],"reconciliationReportHash":report["reportHash"],
            "reconciliationAnalysisHash":analysis["analysisHash"],"observationAnalysisHash":analysis["observationAnalysis"]["analysisHash"],
        },
        "repositoryIdentity":identity,"observedCommit":commit,"observedWorkingDiffHash":analysis["observedDiffHash"],
        "reconciliationTerminalStatus":report["terminalStatus"],"reconciliationReasonCodes":report["reasonCodes"],
        "touchedCoordinateIds":[],"unmappedObservedHunkIds":[],"proofsObtained":[],
        "nextValidTransition":{"kind":"refinement_step","stepId":next["stepId"],"order":next["order"]},
    });
    rebuilt["capsuleHash"] = json!(direct_hash(
        "SEMCTX_CONTROL_HANDOFF_CAPSULE_V2\0",
        &rebuilt
    )?);
    if rebuilt != *stored {
        return None;
    }
    if state_token::observe(root).as_ref() != Some(&expected_token) {
        return Some(refusal("REFUSED", "CAPTURE_STATE_CHANGED"));
    }
    if read().ok().as_ref() != Some(&record) {
        return None;
    }
    Some(json!({
        "schemaVersion":2,"kind":"control_handoff_result","operation":"resume","status":"RESUMED",
        "reasonCodes":[],"capsule":rebuilt,"planningBundle":bundle,
    }))
}

fn direct_hash(domain: &str, value: &Value) -> Option<String> {
    let mut hasher = Sha256::new();
    hasher.update(domain.as_bytes());
    hasher.update(canonical_json(value).ok()?.as_bytes());
    Some(format!("sha256:{:x}", hasher.finalize()))
}

fn ordinary(path: &Path, directory: bool) -> Option<bool> {
    match path.symlink_metadata() {
        Ok(metadata) if (directory && metadata.is_dir()) || (!directory && metadata.is_file()) => {
            Some(true)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Some(false),
        _ => None,
    }
}

fn refusal(status: &str, reason: &str) -> Value {
    json!({
        "schemaVersion":2,"kind":"control_handoff_result","operation":"resume","status":status,
        "reasonCodes":[reason],"capsule":null,"planningBundle":null,
    })
}

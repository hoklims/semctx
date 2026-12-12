use super::{declared_scope, edit_scope, refinement};
use serde_json::{Value, json};
fn ordered(items: &Value, id: Option<&str>) -> bool {
    let Some(items) = items.as_array() else {
        return false;
    };
    let keys: Option<Vec<_>> = items
        .iter()
        .map(|value| id.map_or(value, |key| &value[key]).as_str())
        .collect();
    keys.is_some_and(|keys| {
        keys.windows(2)
            .all(|pair| pair[0].encode_utf16().cmp(pair[1].encode_utf16()).is_lt())
    })
}

fn ordered_fields(value: &Value, fields: &[&str]) -> bool {
    fields
        .iter()
        .all(|key| value.get(*key).is_none_or(|value| ordered(value, None)))
}

fn path(value: &Value) -> bool {
    value.as_str().is_some_and(|text| {
        !text.contains(['\0', '\\'])
            && !text
                .as_bytes()
                .get(1)
                .is_some_and(|colon| *colon == b':' && text.as_bytes()[0].is_ascii_alphabetic())
            && text
                .split('/')
                .all(|segment| !matches!(segment, "" | "." | ".."))
    })
}

fn declared(scope: &Value) -> bool {
    match scope["kind"].as_str() {
        Some("file") => path(&scope["path"]),
        Some("coordinate_set") => {
            ordered_fields(scope, &["bindingIds", "coordinateIds", "filePaths"])
                && scope
                    .get("filePaths")
                    .is_none_or(|paths| paths.as_array().unwrap().iter().all(path))
                && (!scope["coordinateIds"].as_array().unwrap().is_empty()
                    || scope["filePaths"]
                        .as_array()
                        .is_some_and(|paths| !paths.is_empty()))
        }
        _ => true,
    }
}

fn resolved(binding: &Value) -> bool {
    let scope = &binding["scope"];
    path(&binding["repositoryPath"])
        && match scope["kind"].as_str() {
            Some("file") => binding["repositoryPath"] == scope["path"],
            Some("exact_coordinate") => binding["coordinateId"] == scope["coordinateId"],
            Some("coordinate_set") => {
                ordered(&scope["coordinateIds"], None)
                    && scope["coordinateIds"]
                        .as_array()
                        .unwrap()
                        .contains(&binding["coordinateId"])
            }
            _ => false,
        }
}

fn edit_valid(edit: &Value) -> bool {
    ordered_fields(
        edit,
        &[
            "expectedLiftedExpectationIds",
            "acceptanceEvidenceIds",
            "coordinateIds",
        ],
    ) && ["path", "oldPath", "newPath"]
        .iter()
        .all(|key| edit.get(*key).is_none_or(path))
        && (edit["kind"] != "rename" || edit["oldPath"] != edit["newPath"])
}

fn hash(value: &Value, field: Option<&str>, recorded: &Value, domain: &str) -> bool {
    let mut payload = value.clone();
    if let Some(field) = field {
        payload.as_object_mut().unwrap().remove(field);
    }
    semctx_canonical::digest_canonical(&json!({"domain":domain,"value":payload}))
        .is_ok_and(|hash| *recorded == hash)
}

pub(super) fn valid(bundle: &Value) -> bool {
    let envelope = &bundle["taskEnvelope"];
    let change = &bundle["semanticChangeSet"];
    let baseline = &bundle["baseline"];
    let scope = &envelope["declaredReconciliationScope"];
    let frame = &envelope["taskFrameSnapshot"];
    let bindings = envelope["resolvedBindings"].as_array().unwrap();
    let target = bundle.get("acceptedTargetBinding");
    let change_target = change.get("targetBinding");
    let authored = envelope.get("authoredTargetBinding");
    [envelope, change, baseline]
        .iter()
        .all(|object| object["planningCommit"] == bundle["planningCommit"])
        && change["envelopeId"] == envelope["envelopeId"]
        && change["envelopeHash"] == envelope["envelopeHash"]
        && change["profile"] == envelope["profile"]
        && change["declaredReconciliationScope"] == *scope
        && baseline["freshnessSealHash"] == envelope["baselineFreshnessSeal"]
        && (target.is_some() || change_target.is_none())
        && (target.is_none()
            || (baseline["attestationSetHash"] != Value::Null
                && target == authored
                && target == change_target))
        && ordered_fields(
            frame,
            &["capabilitySignals", "riskSignals", "descriptiveNonGoals"],
        )
        && frame
            .get("descriptiveNonGoals")
            .is_none_or(|goals| *goals == envelope["nonGoals"])
        && ordered_fields(
            envelope,
            &[
                "parentIntentIds",
                "preservedInvariantIds",
                "nonGoals",
                "expectedBehaviorDelta",
                "proofObligationIds",
                "compatibilityNotes",
            ],
        )
        && ordered(&envelope["candidateAnchors"], Some("anchorId"))
        && ordered(&envelope["resolvedBindings"], Some("bindingId"))
        && bindings.iter().all(|binding| {
            resolved(binding)
                && binding["planningCommit"] == envelope["planningCommit"]
                && binding["graphSeal"] == envelope["coordinateGraphSeal"]
        })
        && declared(scope)
        && declared_scope::proven(scope, bindings) == Some(true)
        && ordered_fields(
            change,
            &[
                "testReferences",
                "acceptanceEvidenceIds",
                "proofObligationIds",
            ],
        )
        && ordered(&change["semanticExpectations"], Some("expectationId"))
        && ordered(&change["repositoryEditExpectations"], Some("editId"))
        && change["semanticExpectations"]
            .as_array()
            .unwrap()
            .iter()
            .all(|item| ordered(&item["acceptanceEvidenceIds"], None))
        && change["repositoryEditExpectations"]
            .as_array()
            .unwrap()
            .iter()
            .all(edit_valid)
        && change["refinementSteps"]
            .as_array()
            .unwrap()
            .iter()
            .all(|step| {
                ordered_fields(
                    step,
                    &[
                        "fromExpectationIds",
                        "toExpectationIds",
                        "repositoryEditIds",
                        "completionEvidenceRequirementIds",
                    ],
                )
            })
        && refinement::step_contract(change) == Some((true, true, true, true, true))
        && edit_scope::scope_and_binding(bundle) == Some((true, true))
        && hash(
            frame,
            None,
            &envelope["taskFrameHash"],
            "SEMCTX_TASK_FRAME_SNAPSHOT_V1\0",
        )
        && hash(
            envelope,
            Some("envelopeHash"),
            &envelope["envelopeHash"],
            "SEMCTX_TASK_ENVELOPE_V1\0",
        )
        && hash(
            change,
            Some("changeSetHash"),
            &change["changeSetHash"],
            "SEMCTX_SEMANTIC_CHANGE_SET_V1\0",
        )
        && hash(
            bundle,
            Some("bundleHash"),
            &bundle["bundleHash"],
            "SEMCTX_PLANNING_BUNDLE_V1\0",
        )
}

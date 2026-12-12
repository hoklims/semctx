use super::primitives::{hash, nonempty, one, strict, target};
use super::{change_set, envelope};
use serde_json::{Value, json};

const OUTER: &[&str] = &[
    "schemaVersion",
    "kind",
    "executionAuthority",
    "bundleId",
    "bundleHash",
    "planningCommit",
    "taskEnvelope",
    "semanticChangeSet",
    "baseline",
];
const BASELINE: &[&str] = &[
    "schemaVersion",
    "kind",
    "planningCommit",
    "cleanliness",
    "freshnessSealHash",
    "workingDiffHash",
    "semanticModelHash",
    "analyzerConfigHash",
    "toolVersion",
    "storeSchemaVersion",
    "attestationSetHash",
];

fn positive_safe(value: &Value) -> bool {
    value.as_f64().is_some_and(|number| {
        (1.0..=9_007_199_254_740_991.0).contains(&number) && number.fract() == 0.0
    })
}

pub fn shell(bundle: &Value) -> bool {
    let baseline = &bundle["baseline"];
    strict(bundle, OUTER, &["acceptedTargetBinding"])
        && one(&bundle["schemaVersion"])
        && bundle["kind"] == "planning_bundle"
        && bundle["executionAuthority"] == "none"
        && nonempty(&bundle["bundleId"])
        && nonempty(&bundle["planningCommit"])
        && hash(&bundle["bundleHash"])
        && bundle.get("acceptedTargetBinding").is_none_or(target)
        && strict(baseline, BASELINE, &[])
        && one(&baseline["schemaVersion"])
        && baseline["kind"] == "workspace_baseline"
        && matches!(
            baseline["cleanliness"].as_str(),
            Some("FRESH" | "DIRTY_KNOWN")
        )
        && nonempty(&baseline["planningCommit"])
        && nonempty(&baseline["toolVersion"])
        && positive_safe(&baseline["storeSchemaVersion"])
        && [
            "freshnessSealHash",
            "workingDiffHash",
            "semanticModelHash",
            "analyzerConfigHash",
        ]
        .iter()
        .all(|key| hash(&baseline[key]))
        && (baseline["attestationSetHash"].is_null() || hash(&baseline["attestationSetHash"]))
}

fn issues(bundle: &Value) -> Result<Vec<Value>, String> {
    let mut result = Vec::new();
    let mut issue = |path, message| result.push(json!({ "path": path, "message": message }));
    let envelope = &bundle["taskEnvelope"];
    let change_set = &bundle["semanticChangeSet"];
    let baseline = &bundle["baseline"];
    if [envelope, change_set, baseline]
        .iter()
        .any(|child| child["planningCommit"] != bundle["planningCommit"])
    {
        issue(
            json!(["planningCommit"]),
            "all planning artifacts must bind the same commit",
        );
    }
    if change_set["envelopeHash"] != envelope["envelopeHash"]
        || change_set["envelopeId"] != envelope["envelopeId"]
    {
        issue(
            json!(["semanticChangeSet", "envelopeHash"]),
            "change set must bind the enclosed envelope",
        );
    }
    if change_set["profile"] != envelope["profile"] {
        issue(
            json!(["semanticChangeSet", "profile"]),
            "change set profile must equal envelope profile",
        );
    }
    if change_set["declaredReconciliationScope"] != envelope["declaredReconciliationScope"] {
        issue(
            json!(["semanticChangeSet", "declaredReconciliationScope"]),
            "change set scope must equal envelope scope",
        );
    }
    if baseline["freshnessSealHash"] != envelope["baselineFreshnessSeal"] {
        issue(
            json!(["baseline", "freshnessSealHash"]),
            "baseline freshness seal must equal envelope baseline seal",
        );
    }
    let accepted = bundle.get("acceptedTargetBinding");
    let certified = change_set.get("targetBinding");
    if accepted.is_some() && baseline["attestationSetHash"].is_null() {
        issue(
            json!(["baseline", "attestationSetHash"]),
            "an accepted target requires a sealed planning attestation set",
        );
    }
    if accepted.is_none() && certified.is_some() {
        issue(
            json!(["semanticChangeSet", "targetBinding"]),
            "a certifying change-set target requires an accepted target binding",
        );
    }
    if let Some(accepted) = accepted {
        let accepted = semctx_canonical::canonical_json(accepted)?;
        let canonical_target =
            |target: Option<&Value>| target.map(semctx_canonical::canonical_json).transpose();
        if canonical_target(certified)?.as_ref() != Some(&accepted)
            || canonical_target(envelope.get("authoredTargetBinding"))?.as_ref() != Some(&accepted)
        {
            issue(
                json!(["acceptedTargetBinding"]),
                "accepted target must exactly equal authored and change-set target identities",
            );
        }
    }
    let bindings = envelope["resolvedBindings"]
        .as_array()
        .ok_or("expected validated resolved bindings")?;
    let edits = change_set["repositoryEditExpectations"]
        .as_array()
        .ok_or("expected validated edit expectations")?;
    for (index, edit) in edits.iter().enumerate() {
        let path = match edit["kind"].as_str() {
            Some("add") => continue,
            Some("modify") => &edit["path"],
            Some("delete" | "rename") => &edit["oldPath"],
            _ => return Err(String::from("expected validated edit kind")),
        };
        let coordinates = edit["coordinateIds"]
            .as_array()
            .ok_or("expected validated edit coordinates")?;
        if coordinates.iter().any(|coordinate| {
            !bindings.iter().any(|binding| {
                binding["repositoryPath"] == *path
                    && (binding["coordinateId"] == *coordinate
                        || (binding["scope"]["kind"] == "coordinate_set"
                            && binding["scope"]["coordinateIds"]
                                .as_array()
                                .is_some_and(|ids| ids.contains(coordinate))))
            })
        }) {
            issue(
                json!(["semanticChangeSet", "repositoryEditExpectations", index]),
                "old-side edit coordinates must be proven by resolved bindings for the source path",
            );
        }
    }
    let mut payload = bundle.clone();
    payload
        .as_object_mut()
        .ok_or("expected validated bundle shell")?
        .remove("bundleHash");
    let computed = semctx_canonical::digest_canonical(&json!({
        "domain": "SEMCTX_PLANNING_BUNDLE_V1\0",
        "value": payload,
    }))?;
    if bundle["bundleHash"] != computed {
        issue(
            json!(["bundleHash"]),
            "bundleHash does not match canonical content",
        );
    }
    Ok(result)
}

pub fn validated_canonical(bundle: &Value) -> Result<Option<&Value>, String> {
    if !shell(bundle)
        || envelope::validated_canonical(&bundle["taskEnvelope"])?.is_none()
        || change_set::validated_canonical(&bundle["semanticChangeSet"])?.is_none()
    {
        return Ok(None);
    }
    Ok(issues(bundle)?.is_empty().then_some(bundle))
}

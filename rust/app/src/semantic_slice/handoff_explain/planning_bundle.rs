use semctx_canonical::digest_canonical;
use serde_json::{Value, json};

#[derive(Debug, PartialEq, Eq)]
pub enum PlanningBindingError {
    BundleShape,
    EnvelopeHash,
    ChangeSetHash,
    BundleHash,
    PlanningCommit,
    Scope,
    EnvelopeBinding,
    TargetBinding,
    CapsuleBinding,
}

pub(in crate::semantic_slice) fn verify_capture_planning_bindings(
    bundle: &Value,
) -> Result<(), PlanningBindingError> {
    use PlanningBindingError::*;
    let envelope = &bundle["taskEnvelope"];
    let change_set = &bundle["semanticChangeSet"];
    let baseline = &bundle["baseline"];
    let keys = bundle.as_object().ok_or(BundleShape)?;
    if ![
        "schemaVersion",
        "kind",
        "executionAuthority",
        "bundleId",
        "bundleHash",
        "planningCommit",
        "taskEnvelope",
        "semanticChangeSet",
        "baseline",
    ]
    .iter()
    .all(|member| keys.contains_key(*member))
        || keys.len() != 9 + usize::from(keys.contains_key("acceptedTargetBinding"))
        || ![
            (bundle, "planning_bundle"),
            (envelope, "task_envelope"),
            (change_set, "semantic_change_set"),
        ]
        .iter()
        .all(|(value, kind)| {
            value["kind"] == *kind
                && value["schemaVersion"] == 1
                && value["executionAuthority"] == "none"
        })
        || baseline["kind"] != "workspace_baseline"
        || baseline["schemaVersion"] != 1
    {
        return Err(BundleShape);
    }
    for (value, member, domain, error) in [
        (
            envelope,
            "envelopeHash",
            "SEMCTX_TASK_ENVELOPE_V1\0",
            EnvelopeHash,
        ),
        (
            change_set,
            "changeSetHash",
            "SEMCTX_SEMANTIC_CHANGE_SET_V1\0",
            ChangeSetHash,
        ),
        (
            bundle,
            "bundleHash",
            "SEMCTX_PLANNING_BUNDLE_V1\0",
            BundleHash,
        ),
    ] {
        if !matches_stored_hash(value, member, domain) {
            return Err(error);
        }
    }

    if [envelope, change_set, baseline]
        .iter()
        .any(|value| !same_text(value, "planningCommit", bundle, "planningCommit"))
    {
        return Err(PlanningCommit);
    }
    if !same_text(change_set, "envelopeId", envelope, "envelopeId")
        || !same_text(change_set, "envelopeHash", envelope, "envelopeHash")
        || !same_text(change_set, "profile", envelope, "profile")
        || !same_text(
            baseline,
            "freshnessSealHash",
            envelope,
            "baselineFreshnessSeal",
        )
    {
        return Err(EnvelopeBinding);
    }
    let scope = &envelope["declaredReconciliationScope"];
    if !scope.is_object() || scope != &change_set["declaredReconciliationScope"] {
        return Err(Scope);
    }
    if bundle.get("acceptedTargetBinding").is_some()
        || change_set.get("targetBinding").is_some()
        || envelope.get("authoredTargetBinding").is_some()
    {
        return Err(TargetBinding);
    }
    Ok(())
}

pub fn verify_persisted_planning_bindings(record: &Value) -> Result<(), PlanningBindingError> {
    let bundle = &record["request"]["planningBundle"];
    verify_capture_planning_bindings(bundle)?;
    let capsule = &record["capsule"];
    let envelope = &bundle["taskEnvelope"];
    let change_set = &bundle["semanticChangeSet"];
    if [
        (capsule, "planningBundleId", bundle, "bundleId"),
        (capsule, "planningBundleHash", bundle, "bundleHash"),
        (capsule, "planningCommit", bundle, "planningCommit"),
        (capsule, "envelopeId", envelope, "envelopeId"),
        (capsule, "envelopeHash", envelope, "envelopeHash"),
        (capsule, "changeSetId", change_set, "changeSetId"),
        (capsule, "changeSetHash", change_set, "changeSetHash"),
        (
            &capsule["seals"],
            "coordinateGraphSeal",
            envelope,
            "coordinateGraphSeal",
        ),
        (&capsule["seals"], "indexSeal", envelope, "indexSeal"),
        (
            &capsule["seals"],
            "baselineFreshnessSeal",
            envelope,
            "baselineFreshnessSeal",
        ),
    ]
    .iter()
    .any(|(lhs, left, rhs, right)| !same_text(lhs, left, rhs, right))
    {
        return Err(PlanningBindingError::CapsuleBinding);
    }
    Ok(())
}

fn same_text(lhs: &Value, left: &str, rhs: &Value, right: &str) -> bool {
    lhs[left]
        .as_str()
        .filter(|text| !text.is_empty())
        .is_some_and(|text| rhs[right].as_str() == Some(text))
}

fn matches_stored_hash(value: &Value, member: &str, domain: &str) -> bool {
    let Some(mut payload) = value.as_object().cloned() else {
        return false;
    };
    let Some(Value::String(expected)) = payload.remove(member) else {
        return false;
    };
    digest_canonical(&json!({"domain": domain, "value": payload}))
        .is_ok_and(|hash| expected == hash)
}

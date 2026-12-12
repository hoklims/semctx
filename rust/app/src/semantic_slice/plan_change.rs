use std::path::Path;

use semctx_canonical::digest_canonical;
use serde_json::{Value, json};

pub(crate) enum PlanningOutcome {
    Bundle(Value),
    UnknownCoordinate,
    MissingRequiredEdit,
    SealedCoordinateMismatch(#[cfg(all(unix, feature = "native-only"))] String),
}

pub(crate) fn report(root: &Path, command: &Value) -> Option<Value> {
    Some(match outcome(root, command)? {
        PlanningOutcome::Bundle(bundle) => bundle,
        _ => json!({"readinessError":"INTERNAL_ERROR"}),
    })
}

pub(crate) fn outcome(root: &Path, command: &Value) -> Option<PlanningOutcome> {
    outcome_with_binding(command, |bind| super::bind_scope::report(root, bind))
}

pub(super) fn outcome_with_binding(
    command: &Value,
    bind_scope: impl FnOnce(&Value) -> Option<super::bind_scope::BindingOutcome>,
) -> Option<PlanningOutcome> {
    let rollback = command["rollbackDescription"]
        .as_str()
        .filter(|text| !text.is_empty())?;
    if command.as_object()?.keys().any(|key| {
        !matches!(
            key.as_str(),
            "schemaVersion"
                | "taskFrameId"
                | "changeId"
                | "explicitDiscoveries"
                | "rollbackDescription"
                | "semanticExpectations"
                | "repositoryEditExpectations"
                | "testReferences"
                | "acceptanceEvidenceIds"
                | "proofObligationIds"
        )
    }) {
        return None;
    }
    let empty_optional_list = |key: &str| {
        command
            .get(key)
            .is_none_or(|value| value.as_array().is_some_and(Vec::is_empty))
    };
    if !empty_optional_list("testReferences")
        || !empty_optional_list("acceptanceEvidenceIds")
        || !empty_optional_list("proofObligationIds")
    {
        return None;
    }
    let edits = command
        .get("repositoryEditExpectations")
        .map(Value::as_array);
    let edits = match edits {
        Some(Some(edits)) => edits.as_slice(),
        None => &[],
        _ => return None,
    };
    let raw_expectations = command.get("semanticExpectations").map(Value::as_array);
    let raw_expectations = match raw_expectations {
        Some(Some(items)) => items.as_slice(),
        None => &[],
        _ => return None,
    };
    let mut bind = command.as_object()?.clone();
    for field in [
        "rollbackDescription",
        "semanticExpectations",
        "repositoryEditExpectations",
        "testReferences",
        "acceptanceEvidenceIds",
        "proofObligationIds",
    ] {
        bind.shift_remove(field);
    }
    let prepared = match bind_scope(&Value::Object(bind))? {
        super::bind_scope::BindingOutcome::Report(report) => report,
        super::bind_scope::BindingOutcome::UnknownCoordinate => {
            return Some(PlanningOutcome::UnknownCoordinate);
        }
    };
    let envelope = &prepared["envelope"];
    let baseline = &prepared["baseline"];
    let profile = envelope["profile"].as_str()?;
    let concrete_required = super::super::super::control_profile::concrete_edit_required(profile)?;
    let [edit] = edits else {
        if edits.is_empty() && concrete_required {
            return Some(PlanningOutcome::MissingRequiredEdit);
        }
        return None;
    };
    let binding = &envelope["resolvedBindings"][0];
    let mut expectations = if raw_expectations.is_empty() && profile != "local_patch" {
        vec![super::super::super::control_profile::default_expectation(
            envelope, profile,
        )?]
    } else {
        raw_expectations.to_vec()
    };
    expectations.sort_by(|left, right| {
        super::super::super::control_profile::compare_utf16(
            left["expectationId"].as_str().unwrap_or_default(),
            right["expectationId"].as_str().unwrap_or_default(),
        )
    });
    for expectation in &expectations {
        if expectation["schemaVersion"].as_f64() != Some(1.0)
            || expectation["acceptanceEvidenceIds"] != json!([])
        {
            return None;
        }
    }
    if edit.as_object()?.len() != 8
        || edit["schemaVersion"].as_f64() != Some(1.0)
        || edit["kind"] != "modify"
        || !edit["required"].is_boolean()
        || edit["acceptanceEvidenceIds"] != json!([])
    {
        return None;
    }
    #[cfg_attr(not(all(unix, feature = "native-only")), allow(unused_variables))]
    let edit_id = edit["editId"].as_str().filter(|text| !text.is_empty())?;
    if edit["path"] != binding["repositoryPath"]
        || edit["coordinateIds"] != json!([binding["coordinateId"]])
    {
        return Some(PlanningOutcome::SealedCoordinateMismatch(
            #[cfg(all(unix, feature = "native-only"))]
            edit_id.to_owned(),
        ));
    }
    if edit["required"] == false && concrete_required {
        return Some(PlanningOutcome::MissingRequiredEdit);
    }
    let lifted = edit["expectedLiftedExpectationIds"]
        .as_array()?
        .iter()
        .map(|item| item.as_str().map(ToOwned::to_owned))
        .collect::<Option<Vec<_>>>()?;
    let mut normalized_edit = edit.clone();
    normalized_edit["expectedLiftedExpectationIds"] =
        json!(super::super::super::control_profile::sorted_unique(lifted));
    let edits_vec = vec![normalized_edit];
    let steps = super::super::super::control_profile::template_refinement_steps(
        profile,
        &expectations,
        &edits_vec,
    )?;
    let mut change_set = json!({
        "schemaVersion":1,"kind":"semantic_change_set","executionAuthority":"none",
        "envelopeId":envelope["envelopeId"],"envelopeHash":envelope["envelopeHash"],
        "planningCommit":envelope["planningCommit"],"profile":profile,
        "declaredReconciliationScope":envelope["declaredReconciliationScope"],
        "refinementSteps":steps,"semanticExpectations":expectations,"repositoryEditExpectations":edits_vec,
        "rollbackDescription":rollback,"testReferences":[],"acceptanceEvidenceIds":[],"proofObligationIds":[],
    });
    let change_set_id = short_id("change-set", &change_set)?;
    change_set["changeSetId"] = json!(change_set_id);
    let change_set_hash = domain_hash("SEMCTX_SEMANTIC_CHANGE_SET_V1\0", &change_set)?;
    change_set["changeSetHash"] = json!(change_set_hash);
    let bundle_id = short_id(
        "planning-bundle",
        &json!({
            "envelopeHash":envelope["envelopeHash"],"changeSetHash":change_set_hash,"baseline":baseline
        }),
    )?;
    let mut bundle = json!({
        "schemaVersion":1,"kind":"planning_bundle","executionAuthority":"none","bundleId":bundle_id,
        "planningCommit":envelope["planningCommit"],"taskEnvelope":envelope,
        "semanticChangeSet":change_set,"baseline":baseline,
    });
    bundle["bundleHash"] = json!(domain_hash("SEMCTX_PLANNING_BUNDLE_V1\0", &bundle)?);
    Some(PlanningOutcome::Bundle(bundle))
}

fn domain_hash(domain: &str, value: &Value) -> Option<String> {
    digest_canonical(&json!({"domain":domain,"value":value})).ok()
}

fn short_id(kind: &str, value: &Value) -> Option<String> {
    let digest = digest_canonical(value).ok()?;
    Some(format!("{kind}:{}", digest.get(7..31)?))
}

use std::path::Path;

use semctx_canonical::digest_canonical;
use serde_json::{Value, json};

pub(in crate::semantic_slice) fn is_rust_bundle(bundle: &Value) -> bool {
    let scope_is_rust = bundle["taskEnvelope"]["declaredReconciliationScope"]["path"]
        .as_str()
        .is_some_and(|path| path.ends_with(".rs"));
    let edit_is_rust = bundle["semanticChangeSet"]["repositoryEditExpectations"]
        .as_array()
        .is_some_and(|edits| {
            edits.iter().any(|edit| {
                ["path", "oldPath", "newPath"].iter().any(|key| {
                    edit[*key]
                        .as_str()
                        .is_some_and(|path| path.ends_with(".rs"))
                })
            })
        });
    scope_is_rust || edit_is_rust
}

pub(crate) fn clean_report(root: &Path, bundle: &Value) -> Option<Value> {
    #[cfg(all(
        feature = "native-only",
        any(unix, all(windows, target_arch = "x86_64"))
    ))]
    if is_rust_bundle(bundle)
        && let Some(head) = bundle["planningCommit"].as_str()
        && let Some(diff) = super::reconcile_dirty_inputs::capture_rust_dirty_diff(root, head)
        && !diff["changes"].as_array().is_some_and(Vec::is_empty)
    {
        return None;
    }
    #[cfg(all(windows, target_arch = "x86_64", feature = "native-only"))]
    if let Some(path) = planned_sql_path(bundle) {
        return clean_sql_report(root, bundle, path);
    }
    let observed = super::capture(root)?;
    let envelope = &bundle["taskEnvelope"];
    let change_set = &bundle["semanticChangeSet"];
    let baseline = &bundle["baseline"];
    let [edit] = change_set["repositoryEditExpectations"]
        .as_array()?
        .as_slice()
    else {
        return None;
    };
    if edit["required"] != true
        || baseline != &observed["baseline"]
        || envelope["coordinateGraphSeal"] != observed["coordinateGraphSeal"]
        || envelope["indexSeal"] != observed["indexSeal"]
    {
        return None;
    }
    let command = planning_command(bundle)?;
    if super::plan_change::report(root, &command).as_ref() != Some(bundle) {
        return None;
    }

    let (_, report, _) =
        crate::semantic_slice::control_profile::clean_observation_bundle(&observed, bundle)?;
    (super::capture(root).as_ref() == Some(&observed)
        && super::plan_change::report(root, &command).as_ref() == Some(bundle))
    .then_some(report)
}

#[cfg(all(windows, target_arch = "x86_64", feature = "native-only"))]
fn planned_sql_path(bundle: &Value) -> Option<&str> {
    let change = &bundle["semanticChangeSet"];
    let [edit] = change["repositoryEditExpectations"].as_array()?.as_slice() else {
        return None;
    };
    let scope = &bundle["taskEnvelope"]["declaredReconciliationScope"];
    let path = edit["path"].as_str()?;
    (change["profile"] == "local_patch"
        && edit["kind"] == "modify"
        && edit["required"] == true
        && scope["kind"] == "file"
        && scope["path"] == path
        && path.ends_with(".sql"))
    .then_some(path)
}

#[cfg(all(windows, target_arch = "x86_64", feature = "native-only"))]
fn clean_sql_report(root: &Path, bundle: &Value, path: &str) -> Option<Value> {
    use super::{bind_scope, plan_change};
    use crate::anchored_local_read::windows::resume_database::HeldDatabase;
    use semctx_sql_index::SqlReconciliationDiff;
    let command = planning_command(bundle)?;
    let task = command["taskFrameId"].as_str()?;
    let database = HeldDatabase::open(root).ok()?;
    let diff = semctx_sql_index::sql_reconciliation_diff(root, path, "HEAD").ok()?;
    if matches!(diff, SqlReconciliationDiff::Modified(_)) {
        return None;
    }
    let capture = |root: &Path| match &diff {
        SqlReconciliationDiff::Clean => super::capture(root),
        SqlReconciliationDiff::CheckoutWarning(warned) => {
            super::reconcile_dirty_inputs::restored_capture(root, path, warned)
        }
        SqlReconciliationDiff::Modified(_) => None,
    };
    // Each binding obtains and rechecks the full generation and task. Reuse
    // that exact observation to reconstruct the plan on each side of the report.
    let observe = || {
        let pair = bind_scope::clean_inputs(root, task, capture)?;
        let plan_change::PlanningOutcome::Bundle(expected) =
            plan_change::outcome_with_binding(&command, |binding| {
                bind_scope::report_with_inputs(binding, |id| {
                    (id == task && pair.1["id"] == id).then(|| pair.clone())
                })
            })?
        else {
            return None;
        };
        (expected == *bundle).then_some(pair)
    };
    database
        .read(root, || {
            Ok(stable_sql_report(observe, |observed| {
                let (_, report, _) =
                    crate::semantic_slice::control_profile::clean_observation_bundle(
                        observed, bundle,
                    )?;
                Some(report)
            }))
        })
        .ok()?
}

#[cfg(any(test, all(windows, target_arch = "x86_64", feature = "native-only")))]
fn stable_sql_report(
    observe: impl Fn() -> Option<(Value, Value)>,
    build: impl FnOnce(&Value) -> Option<Value>,
) -> Option<Value> {
    let before = observe()?;
    let report = build(&before.0)?;
    (observe()? == before).then_some(report)
}

#[test]
fn sql_report_rejects_drift_while_the_report_is_built() {
    use std::cell::RefCell;
    let inputs = RefCell::new((
        json!({"indexSeal":"first","repositoryFacts":[1]}),
        json!({"id":"task:one"}),
    ));
    let observe = || Some(inputs.borrow().clone());
    assert_eq!(
        stable_sql_report(observe, |_| Some(json!(1))),
        Some(json!(1))
    );
    for (part, key) in [(0, "indexSeal"), (0, "repositoryFacts"), (1, "id")] {
        let original = inputs.borrow().clone();
        let result = stable_sql_report(observe, |_| {
            let mut pair = inputs.borrow_mut();
            let field = if part == 0 { &mut pair.0 } else { &mut pair.1 };
            field[key] = json!("changed");
            Some(json!(1))
        });
        assert!(result.is_none(), "accepted a changed {key}");
        inputs.replace(original);
    }
}

pub(in crate::semantic_slice) fn planning_command(bundle: &Value) -> Option<Value> {
    let envelope = &bundle["taskEnvelope"];
    let change_set = &bundle["semanticChangeSet"];
    let [binding] = envelope["resolvedBindings"].as_array()?.as_slice() else {
        return None;
    };
    let [edit] = change_set["repositoryEditExpectations"]
        .as_array()?
        .as_slice()
    else {
        return None;
    };
    let mut discovery = json!({
        "coordinateId":binding["coordinateId"],"repositoryPath":binding["repositoryPath"],
        "scope":binding["scope"],"evidenceId":binding["evidenceId"],
    });
    let provenance = ["static_analysis", "test", "manual_discovery"]
        .into_iter()
        .find(|provenance| {
            digest_canonical(&json!({
                "provenance":"explicit_discovery","coordinateId":binding["coordinateId"],
                "repositoryPath":binding["repositoryPath"],"evidenceId":binding["evidenceId"],
                "evidenceProvenance":provenance,"planningCommit":binding["planningCommit"],
                "graphSeal":binding["graphSeal"],"scope":binding["scope"],
            }))
            .is_ok_and(|hash| {
                hash.get(7..31)
                    .is_some_and(|id| binding["bindingId"] == format!("binding:{id}"))
            })
        })?;
    discovery["evidenceProvenance"] = json!(provenance);
    let mut command = json!({
        "schemaVersion":1,"taskFrameId":envelope["taskFrameSnapshot"]["taskFrameId"],
        "changeId":envelope["changeId"],"explicitDiscoveries":[discovery],
        "rollbackDescription":change_set["rollbackDescription"],"repositoryEditExpectations":[edit],
    });
    if !change_set["semanticExpectations"].as_array()?.is_empty() {
        command["semanticExpectations"] = change_set["semanticExpectations"].clone();
    }
    Some(command)
}

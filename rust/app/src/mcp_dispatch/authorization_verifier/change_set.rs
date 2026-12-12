use super::primitives::*;
use serde_json::Value;
use std::collections::BTreeSet;

const PROFILE: &[&str] = &[
    "local_patch",
    "refactor",
    "feature",
    "redesign",
    "migration",
];
const ARRAYS: &[&str] = &[
    "testReferences",
    "acceptanceEvidenceIds",
    "proofObligationIds",
];
const STEP_ARRAYS: &[&str] = &[
    "fromExpectationIds",
    "toExpectationIds",
    "repositoryEditIds",
];
const EDIT_ARRAYS: &[&str] = &["expectedLiftedExpectationIds", "acceptanceEvidenceIds"];

fn expectation(value: &Value) -> bool {
    strict(
        value,
        &[
            "schemaVersion",
            "expectationId",
            "kind",
            "level",
            "required",
            "subjectId",
            "statement",
            "acceptanceEvidenceIds",
        ],
        &[],
    ) && one(&value["schemaVersion"])
        && member(
            &value["kind"],
            &[
                "behavior",
                "capability",
                "contract",
                "invariant",
                "goal",
                "target_element",
            ],
        )
        && value["level"]
            .as_f64()
            .is_some_and(|n| (2.0..=6.0).contains(&n) && n.fract() == 0.0)
        && value["required"].is_boolean()
        && ["expectationId", "subjectId", "statement"]
            .iter()
            .all(|key| nonempty(&value[key]))
        && list(&value["acceptanceEvidenceIds"], nonempty)
}

fn nonnegative_integer(value: &Value) -> bool {
    value.as_f64().is_some_and(|n| n >= 0.0 && n.fract() == 0.0)
}

fn old_range(value: &Value) -> bool {
    strict(value, &["start", "lines"], &[])
        && nonnegative_integer(&value["start"])
        && nonnegative_integer(&value["lines"])
}

fn edit(value: &Value) -> bool {
    let (paths, optional_fields): (&[&str], &[&str]) = match value["kind"].as_str() {
        Some("add") => (&["newPath"], &[]),
        Some("modify") => (&["path"], &["oldRange"]),
        Some("delete") => (&["oldPath"], &[]),
        Some("rename") => (&["oldPath", "newPath"], &[]),
        _ => return false,
    };
    let is_add = value["kind"] == "add";
    let mut required = vec!["schemaVersion", "kind", "editId", "required"];
    required.extend(EDIT_ARRAYS);
    required.extend(paths);
    if !is_add {
        required.push("coordinateIds");
    }
    strict(value, &required, optional_fields)
        && one(&value["schemaVersion"])
        && nonempty(&value["editId"])
        && value["required"].is_boolean()
        && EDIT_ARRAYS.iter().all(|key| list(&value[key], nonempty))
        && paths.iter().all(|key| repository_path(&value[key]))
        && (is_add || nonempty_list(&value["coordinateIds"], coordinate))
        && optional(value, "oldRange", old_range)
}

fn step(value: &Value) -> bool {
    strict(
        value,
        &[
            "schemaVersion",
            "stepId",
            "order",
            "fromExpectationIds",
            "toExpectationIds",
            "repositoryEditIds",
        ],
        &["completionEvidenceRequirementIds"],
    ) && one(&value["schemaVersion"])
        && nonempty(&value["stepId"])
        && nonnegative_integer(&value["order"])
        && STEP_ARRAYS.iter().all(|key| list(&value[key], nonempty))
        && optional(value, "completionEvidenceRequirementIds", |ids| {
            list(ids, nonempty)
        })
}

fn shape(value: &Value) -> bool {
    strict(
        value,
        &[
            "schemaVersion",
            "kind",
            "executionAuthority",
            "changeSetId",
            "changeSetHash",
            "envelopeId",
            "envelopeHash",
            "planningCommit",
            "profile",
            "declaredReconciliationScope",
            "refinementSteps",
            "semanticExpectations",
            "repositoryEditExpectations",
            "rollbackDescription",
            "testReferences",
            "acceptanceEvidenceIds",
            "proofObligationIds",
        ],
        &["targetBinding"],
    ) && one(&value["schemaVersion"])
        && value["kind"] == "semantic_change_set"
        && value["executionAuthority"] == "none"
        && [
            "changeSetId",
            "envelopeId",
            "planningCommit",
            "rollbackDescription",
        ]
        .iter()
        .all(|key| nonempty(&value[key]))
        && hash(&value["changeSetHash"])
        && hash(&value["envelopeHash"])
        && member(&value["profile"], PROFILE)
        && optional(value, "targetBinding", target)
        && declared_scope(&value["declaredReconciliationScope"])
        && list(&value["refinementSteps"], step)
        && list(&value["semanticExpectations"], expectation)
        && list(&value["repositoryEditExpectations"], edit)
        && ARRAYS.iter().all(|key| list(&value[key], nonempty))
}

fn scope_consistent(scope: &Value) -> bool {
    scope["kind"] != "coordinate_set"
        || (ordered_fields(scope, &["bindingIds", "coordinateIds", "filePaths"])
            && (!items(&scope["coordinateIds"]).is_empty()
                || !items(&scope["filePaths"]).is_empty()))
}

fn edit_in_scope(edit: &Value, scope: &Value) -> bool {
    if edit["kind"] == "add" {
        return true;
    }
    let source = if edit["kind"] == "modify" {
        &edit["path"]
    } else {
        &edit["oldPath"]
    };
    let edit_coordinates = items(&edit["coordinateIds"]);
    match scope["kind"].as_str() {
        Some("exact_coordinate") => edit_coordinates
            .iter()
            .all(|id| *id == scope["coordinateId"]),
        Some("file") => *source == scope["path"],
        Some("coordinate_set") => {
            items(&scope["filePaths"]).contains(source)
                || edit_coordinates
                    .iter()
                    .all(|id| items(&scope["coordinateIds"]).contains(id))
        }
        _ => false,
    }
}

fn items(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or_default()
}

fn keys<'a>(list: &'a [Value], key: &str) -> BTreeSet<&'a str> {
    list.iter().filter_map(|item| item[key].as_str()).collect()
}

fn known(list: &Value, ids: &BTreeSet<&str>) -> bool {
    items(list)
        .iter()
        .all(|id| id.as_str().is_some_and(|id| ids.contains(id)))
}

fn relations(value: &Value) -> bool {
    let scope = &value["declaredReconciliationScope"];
    let expectations = items(&value["semanticExpectations"]);
    let edits = items(&value["repositoryEditExpectations"]);
    let expectation_ids = keys(expectations, "expectationId");
    let edit_ids = keys(edits, "editId");
    let obligations: BTreeSet<_> = items(&value["proofObligationIds"])
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let mut steps = BTreeSet::new();
    scope_consistent(scope)
        && ordered_fields(value, ARRAYS)
        && ordered_array(&value["semanticExpectations"], Some("expectationId"))
        && ordered_array(&value["repositoryEditExpectations"], Some("editId"))
        && expectations
            .iter()
            .all(|item| ordered_array(&item["acceptanceEvidenceIds"], None))
        && edits.iter().all(|edit| {
            ordered_fields(edit, EDIT_ARRAYS)
                && ordered_fields(edit, &["coordinateIds"])
                && (edit["kind"] != "rename" || edit["oldPath"] != edit["newPath"])
                && known(&edit["expectedLiftedExpectationIds"], &expectation_ids)
                && edit_in_scope(edit, scope)
        })
        && items(&value["refinementSteps"])
            .iter()
            .enumerate()
            .all(|(index, step)| {
                step["order"].as_f64() == Some(index as f64)
                    && steps.insert(step["stepId"].as_str().unwrap())
                    && ordered_fields(step, STEP_ARRAYS)
                    && ordered_fields(step, &["completionEvidenceRequirementIds"])
                    && known(&step["fromExpectationIds"], &expectation_ids)
                    && known(&step["toExpectationIds"], &expectation_ids)
                    && known(&step["repositoryEditIds"], &edit_ids)
                    && known(&step["completionEvidenceRequirementIds"], &obligations)
            })
}

pub fn validated_canonical(value: &Value) -> Result<Option<&Value>, String> {
    if !shape(value) || !relations(value) {
        return Ok(None);
    }
    let mut payload = value.clone();
    payload.as_object_mut().unwrap().remove("changeSetHash");
    let hash = domain_hash("SEMCTX_SEMANTIC_CHANGE_SET_V1\0", &payload)?;
    Ok((value["changeSetHash"] == hash).then_some(value))
}

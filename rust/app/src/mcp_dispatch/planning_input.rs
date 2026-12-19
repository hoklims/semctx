use serde_json::Value;

use super::binding_input::{
    canonical_path, canonical_strings, coordinate, nonempty, optional_list,
};
use super::control::control_frame_task::{FrameCommand, project_command};

pub(crate) fn valid(command: &Value) -> bool {
    let Some(fields) = command.as_object() else {
        return false;
    };
    if !nonempty(&command["rollbackDescription"])
        || !optional_list(command.get("semanticExpectations"), expectation)
        || !optional_list(command.get("repositoryEditExpectations"), edit)
        || [
            "testReferences",
            "acceptanceEvidenceIds",
            "proofObligationIds",
        ]
        .iter()
        .any(|key| !optional_list(command.get(*key), nonempty))
    {
        return false;
    }
    let mut framing = fields.clone();
    for field in [
        "rollbackDescription",
        "semanticExpectations",
        "repositoryEditExpectations",
        "testReferences",
        "acceptanceEvidenceIds",
        "proofObligationIds",
    ] {
        framing.shift_remove(field);
    }
    !matches!(
        project_command(&Value::Object(framing)),
        FrameCommand::Invalid
    )
}

fn expectation(value: &Value) -> bool {
    value.as_object().is_some_and(|fields| fields.len() == 8)
        && value["schemaVersion"].as_f64() == Some(1.0)
        && ["expectationId", "subjectId", "statement"]
            .iter()
            .all(|key| nonempty(&value[*key]))
        && value["required"].is_boolean()
        && matches!(
            value["kind"].as_str(),
            Some("behavior" | "capability" | "contract" | "invariant" | "goal" | "target_element")
        )
        && matches!(value["level"].as_f64(), Some(2.0 | 3.0 | 4.0 | 5.0 | 6.0))
        && ordered(&value["acceptanceEvidenceIds"])
}

fn edit(value: &Value) -> bool {
    let Some(fields) = value.as_object() else {
        return false;
    };
    if value["schemaVersion"].as_f64() != Some(1.0)
        || !nonempty(&value["editId"])
        || !value["required"].is_boolean()
        || !ordered(&value["expectedLiftedExpectationIds"])
        || !ordered(&value["acceptanceEvidenceIds"])
    {
        return false;
    }
    if value["kind"] == "add" {
        return fields.len() == 7 && canonical_path(&value["newPath"]);
    }
    if !value["coordinateIds"]
        .as_array()
        .is_some_and(|items| !items.is_empty() && canonical_strings(items, coordinate))
    {
        return false;
    }
    match value["kind"].as_str() {
        Some("modify") => {
            canonical_path(&value["path"])
                && fields.len() == 8 + usize::from(fields.contains_key("oldRange"))
                && fields.get("oldRange").is_none_or(valid_range)
        }
        Some("delete") => fields.len() == 8 && canonical_path(&value["oldPath"]),
        Some("rename") => {
            fields.len() == 9
                && canonical_path(&value["oldPath"])
                && canonical_path(&value["newPath"])
                && value["oldPath"] != value["newPath"]
        }
        _ => false,
    }
}

fn ordered(value: &Value) -> bool {
    value
        .as_array()
        .is_some_and(|items| canonical_strings(items, nonempty))
}

fn valid_range(value: &Value) -> bool {
    value.as_object().is_some_and(|fields| fields.len() == 2)
        && ["start", "lines"].iter().all(|key| {
            value[*key]
                .as_f64()
                .is_some_and(|number| number >= 0.0 && number.fract() == 0.0)
        })
}

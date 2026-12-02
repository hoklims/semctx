use serde_json::Value;

pub fn verify_single_sql_coordinate_bindings(record: &Value) -> Option<()> {
    let bundle = &record["request"]["planningBundle"];
    let envelope = &bundle["taskEnvelope"];
    let change_set = &bundle["semanticChangeSet"];
    let capsule = &record["capsule"];
    let [binding] = envelope["resolvedBindings"].as_array()?.as_slice() else {
        return None;
    };
    let [edit] = change_set["repositoryEditExpectations"]
        .as_array()?
        .as_slice()
    else {
        return None;
    };
    let coordinate = binding["coordinateId"].as_str()?;
    let path = binding["repositoryPath"].as_str()?;
    if !path.ends_with(".sql")
        || !path.split('/').all(|segment| {
            !matches!(segment, "" | "." | "..")
                && segment
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
        })
        || coordinate.strip_prefix("repo:mig:") != Some(path)
        || !exact_keys(
            binding,
            &[
                "bindingId",
                "coordinateId",
                "evidenceId",
                "graphSeal",
                "planningCommit",
                "provenance",
                "repositoryPath",
                "schemaVersion",
                "scope",
            ],
        )
        || binding["schemaVersion"] != 1
        || binding["provenance"] != "explicit_discovery"
        || binding["evidenceId"].as_str()?.is_empty()
        || binding["graphSeal"] != envelope["coordinateGraphSeal"]
        || binding["planningCommit"] != bundle["planningCommit"]
        || !envelope["candidateAnchors"].as_array()?.is_empty()
        || !exact_keys(&binding["scope"], &["kind", "path"])
        || binding["scope"]["kind"] != "file"
        || binding["scope"]["path"] != path
    {
        return None;
    }
    let scope = &envelope["declaredReconciliationScope"];
    if !exact_keys(scope, &["kind", "path", "bindingId"])
        || scope["kind"] != "file"
        || scope["bindingId"].as_str()?.is_empty()
        || scope["bindingId"] != binding["bindingId"]
        || scope["path"] != path
        || scope != &change_set["declaredReconciliationScope"]
        || !exact_keys(
            edit,
            &[
                "acceptanceEvidenceIds",
                "coordinateIds",
                "editId",
                "expectedLiftedExpectationIds",
                "kind",
                "path",
                "required",
                "schemaVersion",
            ],
        )
        || edit["schemaVersion"] != 1
        || edit["kind"] != "modify"
        || edit["required"] != true
        || edit["path"] != path
        || edit["coordinateIds"].as_array()?.as_slice() != [Value::from(coordinate)]
    {
        return None;
    }
    let pointer = &record["request"]["progress"];
    let progress = &capsule["progress"];
    let current = pointer["currentCoordinateId"]
        .as_str()?
        .strip_prefix("semantic:goal.")?;
    if !exact_keys(pointer, &["state", "currentCoordinateId"])
        || current.is_empty()
        || !current.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'.' | b'-')
        })
        || pointer["state"] != "not_started"
        || progress["state"] != "not_started"
        || progress["currentCoordinateId"] != pointer["currentCoordinateId"]
        || progress["currentAbstractionLevel"] != 2
        || !progress["completedRefinementStep"].is_null()
        || !capsule["touchedCoordinateIds"].as_array()?.is_empty()
    {
        return None;
    }
    Some(())
}

fn exact_keys(value: &Value, required: &[&str]) -> bool {
    value.as_object().is_some_and(|object| {
        object.len() == required.len() && required.iter().all(|field| object.contains_key(*field))
    })
}

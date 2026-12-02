use serde_json::Value;

pub(super) fn valid(command: &Value) -> bool {
    command.as_object().is_some_and(|fields| {
        fields.keys().all(|key| {
            matches!(
                key.as_str(),
                "schemaVersion"
                    | "taskFrameId"
                    | "changeId"
                    | "candidateAnchors"
                    | "authoredLinkResolutions"
                    | "explicitDiscoveries"
            )
        }) && command["schemaVersion"].as_f64() == Some(1.0)
            && nonempty(&command["taskFrameId"])
            && nonempty(&command["changeId"])
            && optional_list(command.get("candidateAnchors"), candidate)
            && optional_list(command.get("authoredLinkResolutions"), authored_link)
            && optional_list(command.get("explicitDiscoveries"), discovery)
    })
}

pub(super) fn optional_list(value: Option<&Value>, valid: fn(&Value) -> bool) -> bool {
    value.is_none_or(|value| {
        value
            .as_array()
            .is_some_and(|values| values.iter().all(valid))
    })
}

fn candidate(value: &Value) -> bool {
    value.as_object().is_some_and(|fields| fields.len() == 5)
        && value["schemaVersion"].as_f64() == Some(1.0)
        && nonempty(&value["anchorId"])
        && nonempty(&value["value"])
        && matches!(
            value["kind"].as_str(),
            Some("path" | "symbol" | "coordinate" | "semantic_term")
        )
        && matches!(
            value["provenance"].as_str(),
            Some("task_text" | "authored_link" | "caller")
        )
}

fn discovery(value: &Value) -> bool {
    value.as_object().is_some_and(|fields| fields.len() == 5)
        && coordinate(&value["coordinateId"])
        && canonical_path(&value["repositoryPath"])
        && nonempty(&value["evidenceId"])
        && matches!(
            value["evidenceProvenance"].as_str(),
            Some("static_analysis" | "test" | "manual_discovery")
        )
        && scope(&value["scope"])
}

fn authored_link(value: &Value) -> bool {
    let Some(fields) = value.as_object() else {
        return false;
    };
    let link = &value["link"];
    if link.as_object().is_none_or(|fields| fields.len() != 2)
        || !nonempty(&link["ref"])
        || !matches!(
            link["kind"].as_str(),
            Some(
                "symbol"
                    | "file"
                    | "claim"
                    | "invariant"
                    | "contract"
                    | "capability"
                    | "test"
                    | "migration"
                    | "evidence"
            )
        )
    {
        return false;
    }
    match value["resolved"].as_bool() {
        Some(true) => fields.iter().all(|(key, value)| match key.as_str() {
            "link" | "resolved" => true,
            "coordinateId" => coordinate(value),
            "repositoryPath" => canonical_path(value),
            "evidenceId" => nonempty(value),
            "evidenceProvenance" => matches!(
                value.as_str(),
                Some("plane_b_source" | "static_analysis" | "test" | "manual_discovery")
            ),
            "scope" => scope(value),
            "legacy" => value == true,
            _ => false,
        }),
        Some(false) => {
            let code = value["reasonCode"].as_str();
            nonempty(&value["reason"])
                && matches!(
                    code,
                    Some(
                        "role_removed"
                            | "symbol_gone"
                            | "ambiguous"
                            | "path_absent"
                            | "claim_absent"
                            | "evidence_absent"
                            | "node_absent"
                    )
                )
                && fields.iter().all(|(key, value)| match key.as_str() {
                    "link" | "resolved" | "reason" | "reasonCode" => true,
                    "candidates" => {
                        matches!(code, Some("role_removed" | "symbol_gone" | "ambiguous"))
                            && value.as_array().is_some_and(|items| {
                                items.len() <= 8 && canonical_strings(items, nonempty)
                            })
                    }
                    _ => false,
                })
        }
        None => false,
    }
}

fn scope(value: &Value) -> bool {
    if value.as_object().is_none_or(|fields| fields.len() != 2) {
        return false;
    }
    match value["kind"].as_str() {
        Some("file") => canonical_path(&value["path"]),
        Some("exact_coordinate") => coordinate(&value["coordinateId"]),
        Some("coordinate_set") => value["coordinateIds"]
            .as_array()
            .is_some_and(|items| !items.is_empty() && canonical_strings(items, coordinate)),
        _ => false,
    }
}

pub(super) fn canonical_strings(items: &[Value], valid: fn(&Value) -> bool) -> bool {
    items.iter().all(valid)
        && items.windows(2).all(|pair| {
            let [left, right] = pair else { return false };
            match (left.as_str(), right.as_str()) {
                (Some(left), Some(right)) => left.encode_utf16().lt(right.encode_utf16()),
                _ => false,
            }
        })
}

pub(super) fn canonical_path(value: &Value) -> bool {
    value.as_str().is_some_and(|path| {
        let bytes = path.as_bytes();
        !path.contains(['\0', '\\'])
            && !matches!(bytes, [first, b':', ..] if first.is_ascii_alphabetic())
            && path
                .split('/')
                .all(|segment| !matches!(segment, "" | "." | ".."))
    })
}

pub(super) fn nonempty(value: &Value) -> bool {
    value.as_str().is_some_and(|value| !value.is_empty())
}

pub(super) fn coordinate(value: &Value) -> bool {
    value
        .as_str()
        .and_then(|value| value.strip_prefix("repo:"))
        .is_some_and(|suffix| {
            !suffix.is_empty() && !suffix.contains(['\n', '\r', '\u{2028}', '\u{2029}'])
        })
}

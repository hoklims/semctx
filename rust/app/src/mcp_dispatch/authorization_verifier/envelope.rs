use super::primitives::*;
use serde_json::Value;

const PROFILE: &[&str] = &[
    "local_patch",
    "refactor",
    "feature",
    "redesign",
    "migration",
];
const FRAME_ARRAYS: &[&str] = &["capabilitySignals", "riskSignals"];
const ENVELOPE_ARRAYS: &[&str] = &[
    "parentIntentIds",
    "preservedInvariantIds",
    "nonGoals",
    "expectedBehaviorDelta",
    "proofObligationIds",
    "compatibilityNotes",
];
const ENVELOPE_HASHES: &[&str] = &[
    "envelopeHash",
    "taskFrameHash",
    "changeContractHash",
    "coordinateGraphSeal",
    "indexSeal",
    "baselineFreshnessSeal",
];

fn level(value: &Value) -> bool {
    value
        .as_f64()
        .is_some_and(|n| (0.0..=6.0).contains(&n) && n.fract() == 0.0)
}

fn timestamp(value: &Value) -> bool {
    fn number(text: &str) -> Option<u32> {
        (!text.is_empty() && text.bytes().all(|c| c.is_ascii_digit()))
            .then(|| text.parse().ok())
            .flatten()
    }
    fn check(text: &str) -> Option<()> {
        let (date, time) = text.split_once('T')?;
        let [year, month, day] = date.split('-').collect::<Vec<_>>().try_into().ok()?;
        if year.len() != 4 || month.len() != 2 || day.len() != 2 {
            return None;
        }
        let year = number(year)?;
        let month = number(month)?;
        let day = number(day)?;
        let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
        let last_day = match month {
            1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
            4 | 6 | 9 | 11 => 30,
            2 => 28 + u32::from(leap),
            _ => return None,
        };
        if !(1..=last_day).contains(&day) {
            return None;
        }
        let time = if let Some(time) = time.strip_suffix('Z') {
            time
        } else {
            let at = time.find(['+', '-'])?;
            let (time, zone) = time.split_at(at);
            let zone = zone.get(1..)?;
            match zone.as_bytes() {
                [a, b, c, d] | [a, b, b':', c, d]
                    if [a, b, c, d].iter().all(|digit| digit.is_ascii_digit()) => {}
                _ => return None,
            }
            time
        };
        let hours = time.get(..2)?;
        let minutes = time.get(3..5)?;
        if time.as_bytes().get(2) != Some(&b':') || number(hours)? > 23 || number(minutes)? > 59 {
            return None;
        }
        if time.len() == 5 {
            return Some(());
        }
        let seconds = time.get(5..)?.strip_prefix(':')?;
        let head = seconds.get(..2)?;
        if number(head)? > 59 {
            return None;
        }
        if let Some(fraction) = seconds.get(2..).filter(|suffix| !suffix.is_empty()) {
            let digits = fraction.strip_prefix('.')?;
            if digits.is_empty() || !digits.bytes().all(|digit| digit.is_ascii_digit()) {
                return None;
            }
        }
        Some(())
    }
    value.as_str().and_then(check).is_some()
}

fn frame(value: &Value) -> bool {
    strict(
        value,
        &[
            "schemaVersion",
            "taskFrameId",
            "rawTaskDigest",
            "mode",
            "createdAt",
            "capabilitySignals",
            "riskSignals",
        ],
        &[
            "descriptiveNonGoals",
            "profileCandidate",
            "altitudeCandidate",
        ],
    ) && one(&value["schemaVersion"])
        && nonempty(&value["taskFrameId"])
        && hash(&value["rawTaskDigest"])
        && member(
            &value["mode"],
            &[
                "bugfix",
                "feature",
                "refactor",
                "audit",
                "performance",
                "security",
                "migration",
            ],
        )
        && timestamp(&value["createdAt"])
        && FRAME_ARRAYS.iter().all(|key| list(&value[key], nonempty))
        && optional(value, "descriptiveNonGoals", |v| list(v, nonempty))
        && optional(value, "profileCandidate", |v| member(v, PROFILE))
        && optional(value, "altitudeCandidate", level)
}

fn anchor(value: &Value) -> bool {
    strict(
        value,
        &["schemaVersion", "anchorId", "kind", "value", "provenance"],
        &[],
    ) && one(&value["schemaVersion"])
        && nonempty(&value["anchorId"])
        && nonempty(&value["value"])
        && member(
            &value["kind"],
            &["path", "symbol", "coordinate", "semantic_term"],
        )
        && member(
            &value["provenance"],
            &["task_text", "authored_link", "caller"],
        )
}

fn binding_scope(value: &Value) -> bool {
    match value["kind"].as_str() {
        Some("exact_coordinate") => {
            strict(value, &["kind", "coordinateId"], &[]) && coordinate(&value["coordinateId"])
        }
        Some("file") => strict(value, &["kind", "path"], &[]) && repository_path(&value["path"]),
        Some("coordinate_set") => {
            strict(value, &["kind", "coordinateIds"], &[])
                && nonempty_list(&value["coordinateIds"], coordinate)
        }
        _ => false,
    }
}

fn binding(value: &Value) -> bool {
    strict(
        value,
        &[
            "schemaVersion",
            "bindingId",
            "coordinateId",
            "repositoryPath",
            "provenance",
            "evidenceId",
            "planningCommit",
            "graphSeal",
            "scope",
        ],
        &[],
    ) && one(&value["schemaVersion"])
        && ["bindingId", "evidenceId", "planningCommit"]
            .iter()
            .all(|key| nonempty(&value[key]))
        && coordinate(&value["coordinateId"])
        && repository_path(&value["repositoryPath"])
        && member(
            &value["provenance"],
            &["authored_link", "explicit_discovery"],
        )
        && hash(&value["graphSeal"])
        && binding_scope(&value["scope"])
}

fn envelope_shape(value: &Value) -> bool {
    strict(
        value,
        &[
            "schemaVersion",
            "kind",
            "executionAuthority",
            "envelopeId",
            "envelopeHash",
            "planningCommit",
            "taskFrameSnapshot",
            "taskFrameHash",
            "changeId",
            "changeContractHash",
            "coordinateGraphSeal",
            "indexSeal",
            "baselineFreshnessSeal",
            "profile",
            "risk",
            "requiredAltitude",
            "candidateAnchors",
            "resolvedBindings",
            "parentIntentIds",
            "preservedInvariantIds",
            "nonGoals",
            "expectedBehaviorDelta",
            "declaredReconciliationScope",
            "proofObligationIds",
            "compatibilityNotes",
        ],
        &["authoredTargetBinding", "advisoryTargetRef"],
    ) && one(&value["schemaVersion"])
        && value["kind"] == "task_envelope"
        && value["executionAuthority"] == "none"
        && ["envelopeId", "planningCommit", "changeId"]
            .iter()
            .all(|key| nonempty(&value[key]))
        && ENVELOPE_HASHES.iter().all(|key| hash(&value[key]))
        && ENVELOPE_ARRAYS
            .iter()
            .all(|key| list(&value[key], nonempty))
        && member(&value["profile"], PROFILE)
        && member(&value["risk"], &["R0", "R1", "R2", "R3"])
        && level(&value["requiredAltitude"])
        && frame(&value["taskFrameSnapshot"])
        && list(&value["candidateAnchors"], anchor)
        && nonempty_list(&value["resolvedBindings"], binding)
        && declared_scope(&value["declaredReconciliationScope"])
        && optional(value, "authoredTargetBinding", target)
        && optional(value, "advisoryTargetRef", target)
}

fn binding_consistent(binding: &Value) -> bool {
    let scope = &binding["scope"];
    match scope["kind"].as_str() {
        Some("file") => scope["path"] == binding["repositoryPath"],
        Some("exact_coordinate") => scope["coordinateId"] == binding["coordinateId"],
        Some("coordinate_set") => {
            ordered_array(&scope["coordinateIds"], None)
                && scope["coordinateIds"]
                    .as_array()
                    .unwrap()
                    .contains(&binding["coordinateId"])
        }
        _ => false,
    }
}

fn scope_proven(scope: &Value, bindings: &[Value]) -> bool {
    let lookup = |id: &Value| {
        bindings
            .iter()
            .rev()
            .find(|binding| binding["bindingId"] == *id)
    };
    match scope["kind"].as_str() {
        Some("file") => lookup(&scope["bindingId"]).is_some_and(|binding| {
            binding["scope"]["kind"] == "file" && binding["scope"]["path"] == scope["path"]
        }),
        Some("exact_coordinate") => lookup(&scope["bindingId"]).is_some_and(|binding| {
            binding["scope"]["kind"] == "exact_coordinate"
                && binding["scope"]["coordinateId"] == scope["coordinateId"]
        }),
        Some("coordinate_set") => {
            let Some(selected) = scope["bindingIds"]
                .as_array()
                .unwrap()
                .iter()
                .map(lookup)
                .collect::<Option<Vec<_>>>()
            else {
                return false;
            };
            let coords = scope["coordinateIds"].as_array().unwrap();
            let files = scope.get("filePaths").and_then(Value::as_array);
            let mut proven_coords = Vec::new();
            let mut proven_files = Vec::new();
            for binding in selected {
                let binding_scope = &binding["scope"];
                match binding_scope["kind"].as_str() {
                    Some("file") => {
                        proven_files.push(&binding_scope["path"]);
                        proven_coords.push(&binding["coordinateId"]);
                        if files.is_some_and(|paths| {
                            !paths.contains(&binding_scope["path"])
                                || !coords.contains(&binding["coordinateId"])
                        }) {
                            return false;
                        }
                    }
                    Some("exact_coordinate") => {
                        if !coords.contains(&binding_scope["coordinateId"]) {
                            return false;
                        }
                        proven_coords.push(&binding_scope["coordinateId"]);
                    }
                    Some("coordinate_set") => {
                        let binding_coords = binding_scope["coordinateIds"].as_array().unwrap();
                        if binding_coords.iter().any(|id| !coords.contains(id)) {
                            return false;
                        }
                        proven_coords.extend(binding_coords);
                    }
                    _ => return false,
                }
            }
            (!coords.is_empty() || files.is_some_and(|paths| !paths.is_empty()))
                && ordered_fields(scope, &["bindingIds", "coordinateIds", "filePaths"])
                && coords.iter().all(|id| proven_coords.contains(&id))
                && files.is_none_or(|paths| paths.iter().all(|path| proven_files.contains(&path)))
        }
        _ => false,
    }
}

fn digest_envelope(value: &Value) -> Result<String, String> {
    let mut payload = value.clone();
    payload.as_object_mut().unwrap().remove("envelopeHash");
    domain_hash("SEMCTX_TASK_ENVELOPE_V1\0", &payload)
}

pub fn validated_canonical(value: &Value) -> Result<Option<&Value>, String> {
    if !envelope_shape(value) {
        return Ok(None);
    }
    let frame = &value["taskFrameSnapshot"];
    let bindings = value["resolvedBindings"].as_array().unwrap();
    let valid = ordered_fields(
        frame,
        &["capabilitySignals", "riskSignals", "descriptiveNonGoals"],
    ) && ordered_fields(value, ENVELOPE_ARRAYS)
        && ordered_array(&value["candidateAnchors"], Some("anchorId"))
        && ordered_array(&value["resolvedBindings"], Some("bindingId"))
        && frame
            .get("descriptiveNonGoals")
            .is_none_or(|non_goals| *non_goals == value["nonGoals"])
        && value["taskFrameHash"] == domain_hash("SEMCTX_TASK_FRAME_SNAPSHOT_V1\0", frame)?
        && bindings.iter().all(|binding| {
            binding_consistent(binding)
                && binding["planningCommit"] == value["planningCommit"]
                && binding["graphSeal"] == value["coordinateGraphSeal"]
        })
        && scope_proven(&value["declaredReconciliationScope"], bindings)
        && value["envelopeHash"] == digest_envelope(value)?;
    Ok(valid.then_some(value))
}

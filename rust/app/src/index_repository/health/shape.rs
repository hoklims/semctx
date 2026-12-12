use serde_json::Value;

fn text(value: &Value) -> bool {
    value.as_str().is_some_and(|text| !text.is_empty())
}

fn strings(value: &Value) -> bool {
    value
        .as_array()
        .is_some_and(|values| values.iter().all(Value::is_string))
}

fn every(value: &Value, predicate: impl Fn(&Value) -> bool) -> bool {
    value
        .as_array()
        .is_some_and(|values| values.iter().all(predicate))
}

fn optional(value: &Value, key: &str, predicate: impl Fn(&Value) -> bool) -> bool {
    value.get(key).is_none_or(predicate)
}

fn texts(value: &Value, keys: &[&str]) -> bool {
    keys.iter().all(|key| text(&value[*key]))
}

pub(super) fn digest(value: &Value) -> bool {
    value.as_str().is_some_and(|value| {
        value.strip_prefix("sha256:").is_some_and(|hash| {
            hash.len() == 64
                && hash
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        })
    })
}

fn timestamp(value: &Value) -> bool {
    value.as_str().is_some_and(|value| {
        time::OffsetDateTime::parse(value, &time::format_description::well_known::Rfc3339).is_ok()
            || time::OffsetDateTime::parse(value, &time::format_description::well_known::Rfc2822)
                .is_ok()
            || time::Date::parse(
                value,
                time::macros::format_description!("[year]-[month]-[day]"),
            )
            .is_ok()
    })
}

pub(super) fn control(value: &Value) -> bool {
    matches!(value["schemaVersion"].as_u64(), Some(1 | 2))
        && timestamp(&value["capturedAt"])
        && texts(value, &["repositoryRoot", "toolVersion"])
        && value
            .get("headCommit")
            .is_some_and(|head| head.is_null() || head.is_string())
        && [
            "repositoryGraphHash",
            "semanticModelHash",
            "analysisInputHash",
        ]
        .iter()
        .all(|key| digest(&value[*key]))
        && value
            .get("workingDiffHash")
            .is_some_and(|hash| hash.is_null() || digest(hash))
        && safe_integer(&value["storeSchemaVersion"])
        && (value["schemaVersion"] == 1
            || (digest(&value["observedHunkIndexHash"])
                && optional(value, "planeAIndexSnapshotHash", digest)
                && value
                    .get("attestationSetHash")
                    .is_some_and(|hash| hash.is_null() || digest(hash))))
}

pub(super) fn reference(value: &Value) -> bool {
    if !texts(value, &["edgeId", "kind", "from", "to"]) || value["missing"] != value["to"] {
        return false;
    }
    let endpoints = format!(
        "{}->{}",
        value["from"].as_str().unwrap_or_default(),
        value["to"].as_str().unwrap_or_default()
    );
    let hash = endpoints
        .encode_utf16()
        .fold(0x811c_9dc5_u32, |hash, unit| {
            (hash ^ u32::from(unit)).wrapping_mul(0x0100_0193)
        });
    value["edgeId"]
        == format!(
            "edge:{}:{hash:08x}",
            value["kind"].as_str().unwrap_or_default()
        )
}

fn scope(value: &Value) -> bool {
    texts(value, &["repositoryIdentity", "language"])
        && digest(&value["sourceStateDigest"])
        && digest(&value["selectedPathSetDigest"])
        && strings(&value["selectedPaths"])
        && optional(value, "workspaceUnitId", Value::is_string)
        && optional(value, "dialectVersion", Value::is_string)
}

fn producer(value: &Value) -> bool {
    texts(value, &["identity", "version"])
}

fn scoped(value: &Value) -> bool {
    scope(&value["scope"]) && producer(&value["producer"])
}

fn profile(value: &Value) -> bool {
    scoped(value)
        && texts(
            value,
            &[
                "profileId",
                "factKind",
                "evidenceContract",
                "resolutionSemantics",
                "soundnessClaim",
                "completenessClaim",
            ],
        )
        && digest(&value["producerConfigurationDigest"])
        && digest(&value["factSchemaDigest"])
        && value["negativeEvidenceEligible"].is_boolean()
        && optional(value, "label", Value::is_string)
}

fn safe_integer(value: &Value) -> bool {
    value.as_u64().is_some_and(|number| number < (1 << 53))
}

fn evidence(value: &Value) -> bool {
    value["filePath"].is_string()
        && matches!(
            value["sourceKind"].as_str(),
            Some("code" | "test" | "document" | "git" | "runtime" | "manual")
        )
        && ["startLine", "endLine"]
            .iter()
            .all(|key| optional(value, key, |line| safe_integer(line) && line != 0))
        && optional(value, "excerpt", Value::is_string)
}

fn fact(value: &Value) -> bool {
    if !safe_integer(&value["ordinal"])
        || !every(&value["evidence"], evidence)
        || !value["metadata"].as_object().is_some_and(|metadata| {
            metadata
                .values()
                .all(|value| value.is_string() || value.is_boolean() || value.is_number())
        })
    {
        return false;
    }
    match value["factType"].as_str() {
        Some("node") => {
            text(&value["id"])
                && value["name"].is_string()
                && matches!(
                    value["kind"].as_str(),
                    Some(
                        "repository"
                            | "package"
                            | "module"
                            | "symbol"
                            | "type"
                            | "function"
                            | "class"
                            | "interface"
                            | "enum"
                            | "test"
                            | "migration"
                            | "document"
                            | "contract"
                            | "invariant"
                            | "capability"
                            | "bounded_context"
                            | "decision"
                            | "risk"
                            | "external_integration"
                    )
                )
                && strings(&value["tags"])
                && ["filePath", "boundedContext"]
                    .iter()
                    .all(|key| optional(value, key, Value::is_string))
                && optional(value, "exported", Value::is_boolean)
        }
        Some("edge") => {
            texts(value, &["from", "to"])
                && matches!(
                    value["kind"].as_str(),
                    Some(
                        "imports"
                            | "exports"
                            | "calls"
                            | "references"
                            | "extends"
                            | "implements"
                            | "declares"
                            | "tested_by"
                            | "covers"
                            | "depends_on"
                            | "belongs_to"
                            | "implements_capability"
                            | "constrained_by"
                            | "verifies"
                            | "documents"
                            | "decides"
                            | "changes"
                            | "contradicts"
                            | "related_to"
                    )
                )
                && optional(value, "provenance", provenance)
        }
        _ => false,
    }
}

fn provenance(value: &Value) -> bool {
    matches!(value.as_str(), Some("authored" | "derived"))
}

fn batch(value: &Value) -> bool {
    scoped(value)
        && value["schemaVersion"] == 1
        && texts(value, &["batchId", "evidenceContract"])
        && [
            "producerConfigurationDigest",
            "factSchemaDigest",
            "sourceDigest",
        ]
        .iter()
        .all(|key| digest(&value[*key]))
        && strings(&value["factKinds"])
        && strings(&value["capabilityProfileIds"])
        && every(&value["facts"], fact)
}

fn ledger(value: &Value) -> bool {
    text(&value["candidateIdentity"])
        && scope(&value["scope"])
        && matches!(
            (
                value["selectionDecision"].as_str(),
                value["analysisOutcome"].as_str()
            ),
            (Some("excluded"), Some("not_applicable"))
                | (
                    Some("selected"),
                    Some("disabled" | "unsupported" | "failed" | "analyzed")
                )
        )
        && strings(&value["selectionReasons"])
        && strings(&value["analysisReasons"])
        && optional(value, "selectedProducer", producer)
}

fn sidecar(value: &Value) -> bool {
    value["schemaVersion"] == 1
        && scope(&value["scope"])
        && [
            "producerConfigurationDigest",
            "factSchemaDigest",
            "sourceDigest",
        ]
        .iter()
        .all(|key| digest(&value[*key]))
        && every(&value["capabilityProfiles"], profile)
        && every(&value["discoveryLedger"], ledger)
        && every(&value["producerResults"], |result| {
            scoped(result)
                && texts(result, &["resultId", "factBatchId"])
                && matches!(result["status"].as_str(), Some("completed" | "failed"))
        })
        && every(&value["factBatches"], batch)
        && value["discoveryLedger"].as_array().is_some_and(|ledger| {
            ledger.iter().all(|entry| {
                if entry["analysisOutcome"] != "analyzed" {
                    return true;
                }
                let selected = &entry["selectedProducer"];
                let results: Vec<_> = value["producerResults"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|result| {
                        result["scope"] == entry["scope"] && result["producer"] == *selected
                    })
                    .collect();
                let batches: Vec<_> = value["factBatches"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|batch| {
                        batch["scope"] == entry["scope"] && batch["producer"] == *selected
                    })
                    .collect();
                !selected.is_null()
                    && results.len() == 1
                    && results[0]["status"] == "completed"
                    && batches.len() == 1
                    && batches[0]["batchId"] == results[0]["factBatchId"]
            })
        })
}

fn workspace_evidence(value: &Value) -> bool {
    every(&value["evidence"], |item| {
        texts(item, &["manifestPath", "field"])
            && (item["value"].is_string() || strings(&item["value"]))
    })
}

fn workspace(value: &Value) -> bool {
    value["schemaVersion"] == 1
        && text(&value["repositoryId"])
        && every(&value["nodes"], |node| {
            texts(node, &["id", "root", "identity"])
                && node["kind"] == "package"
                && workspace_evidence(node)
        })
        && every(&value["edges"], |edge| {
            texts(edge, &["id", "from", "to"])
                && matches!(
                    edge["kind"].as_str(),
                    Some("contained_in_workspace" | "workspace_member_of")
                )
                && workspace_evidence(edge)
        })
        && every(&value["candidates"], |candidate| {
            text(&candidate["root"]) && candidate["reason"] == "conventional-directory"
        })
        && every(&value["diagnostics"], |diagnostic| {
            diagnostic["code"] == "AMBIGUOUS_LAYOUT"
                && text(&diagnostic["message"])
                && strings(&diagnostic["roots"])
                && workspace_evidence(diagnostic)
        })
}

pub(super) fn plane(value: &Value) -> bool {
    value["schemaVersion"] == 1
        && timestamp(&value["capturedAt"])
        && ["repositoryGraphHash", "sidecarDigest", "workspaceDigest"]
            .iter()
            .all(|key| digest(&value[*key]))
        && optional(value, "unresolvedReferenceIndexHash", digest)
        && sidecar(&value["sidecar"])
        && workspace(&value["workspace"])
}

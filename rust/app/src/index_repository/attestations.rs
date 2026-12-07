use std::collections::BTreeSet;

use semctx_canonical::digest_canonical;
use serde_json::{Value, json};

use super::Failure;

pub(super) fn set_hash(raw: Option<&str>) -> Result<Option<String>, Failure> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let value: Value = serde_json::from_str(raw)?;
    Ok(validate(&value))
}

fn keys(value: &Value, names: &[&str]) -> bool {
    value.as_object().is_some_and(|object| {
        object.len() == names.len() && names.iter().all(|name| object.contains_key(*name))
    })
}

fn text(value: &Value) -> Option<&str> {
    value.as_str().filter(|value| !value.is_empty())
}

fn one_of(value: &Value, names: &[&str]) -> bool {
    value.as_str().is_some_and(|value| names.contains(&value))
}

fn timestamp(value: &Value) -> Option<time::OffsetDateTime> {
    time::OffsetDateTime::parse(
        value.as_str()?,
        &time::format_description::well_known::Rfc3339,
    )
    .ok()
}

fn validate(index: &Value) -> Option<String> {
    if !keys(index, &["schemaVersion", "entries", "attestationSetHash"])
        || index["schemaVersion"] != 1
    {
        return None;
    }
    let entries = index["entries"].as_array()?;
    let mut previous = None;
    let mut digests = BTreeSet::new();
    for entry in entries {
        if !keys(
            entry,
            &[
                "schemaVersion",
                "id",
                "obligation",
                "subject",
                "epistemicStatus",
                "references",
                "commit",
                "observedAt",
                "expiresAt",
                "attestationDigest",
            ],
        ) || entry["schemaVersion"] != 1
            || !one_of(
                &entry["obligation"],
                &[
                    "baseline_captured",
                    "behavior_characterized",
                    "target_reviewed",
                    "replacement_present",
                    "shadow_equivalent",
                    "cutover_approved",
                    "observation_window_passed",
                    "static_dependencies_zero",
                    "runtime_dependencies_zero",
                    "invariants_preserved",
                    "data_migration_complete",
                    "rollback_ready",
                    "deletion_approved",
                ],
            )
            || !one_of(
                &entry["epistemicStatus"],
                &[
                    "human_declared",
                    "statically_observed",
                    "dynamically_observed",
                    "test_observed",
                    "historically_observed",
                    "llm_inferred",
                    "hypothetical",
                ],
            )
            || text(&entry["subject"]).is_none()
            || text(&entry["commit"]).is_none()
            || timestamp(&entry["observedAt"])? > timestamp(&entry["expiresAt"])?
        {
            return None;
        }
        let id = text(&entry["id"])?;
        if previous
            .is_some_and(|previous: &str| previous.encode_utf16().cmp(id.encode_utf16()).is_ge())
        {
            return None;
        }
        previous = Some(id);
        let references = entry["references"].as_array()?;
        if references.is_empty() {
            return None;
        }
        let mut previous_reference: Option<String> = None;
        for reference in references {
            if !keys(reference, &["kind", "uri", "nonLlm"])
                || !one_of(
                    &reference["kind"],
                    &[
                        "architecture",
                        "static_analysis",
                        "runtime_observation",
                        "test",
                        "history",
                        "human_approval",
                        "rollback",
                        "other",
                    ],
                )
            {
                return None;
            }
            let key = format!(
                "{}\0{}\0{}",
                reference["kind"].as_str()?,
                text(&reference["uri"])?,
                u8::from(reference["nonLlm"].as_bool()?)
            );
            if previous_reference
                .as_ref()
                .is_some_and(|previous| previous.encode_utf16().cmp(key.encode_utf16()).is_ge())
            {
                return None;
            }
            previous_reference = Some(key);
        }
        let mut payload = entry.clone();
        payload.as_object_mut()?.remove("attestationDigest");
        let digest = digest_canonical(&payload).ok()?;
        if entry["attestationDigest"] != digest || !digests.insert(digest) {
            return None;
        }
    }
    let hash = digest_canonical(&json!(digests.into_iter().collect::<Vec<_>>())).ok()?;
    (index["attestationSetHash"] == hash).then_some(hash)
}

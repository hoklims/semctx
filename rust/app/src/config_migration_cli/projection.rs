use super::{INVALID_INPUT, PlanResult, UNSUPPORTED};
use semctx_canonical::{canonical_json, digest_canonical};
use semctx_config_projection::{ConfigProjection, ConfigVersion, project_config};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
pub(super) fn digest(bytes: &[u8]) -> String {
    format!("sha256:{:x}", Sha256::digest(bytes))
}
fn parse(raw: &[u8], version: ConfigVersion) -> PlanResult<Value> {
    let input = std::str::from_utf8(raw).map_err(|_| UNSUPPORTED)?;
    let ConfigProjection::Parsed(projected) = project_config(input) else {
        return Err(INVALID_INPUT);
    };
    if projected.version() != version {
        return Err(INVALID_INPUT);
    }
    serde_json::from_str(input).map_err(|_| INVALID_INPUT)
}
fn strings(value: &Value) -> PlanResult<Vec<&str>> {
    value
        .as_array()
        .ok_or(UNSUPPORTED)?
        .iter()
        .map(|v| v.as_str().ok_or(UNSUPPORTED))
        .collect()
}
fn simple_pattern(pattern: &str) -> bool {
    let value = pattern.strip_suffix("*.sql").unwrap_or(pattern);
    value
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.'))
}
fn matches(path: &str, pattern: &str) -> bool {
    if let Some(prefix) = pattern.strip_suffix("*.sql") {
        return path
            .strip_prefix(prefix)
            .is_some_and(|tail| !tail.contains('/') && tail.ends_with(".sql"));
    }
    path == pattern
}
fn candidates(paths: &[String], current: &Value, proposed: &Value) -> PlanResult<Discovery> {
    let inherited_exclude = strings(&current["exclude"])?;
    if inherited_exclude
        .iter()
        .any(|pattern| pattern.contains(['*', '?', '[', '{', '\\']))
    {
        return Err(UNSUPPORTED);
    }
    let includes = strings(&proposed["include"])?;
    let v2_excludes = strings(&proposed["exclude"])?;
    if includes
        .iter()
        .chain(&v2_excludes)
        .any(|p| !simple_pattern(p))
    {
        return Err(UNSUPPORTED);
    }
    let mut read_paths = Vec::new();
    let mut legacy = vec![];
    let mut target = vec![];
    let mut before = BTreeSet::new();
    let mut after = BTreeSet::new();
    for path in paths {
        let sql = path.ends_with(".sql");
        if !sql
            && path
                .rsplit_once('.')
                .is_some_and(|(_, ext)| !matches!(ext, "gitignore" | "json" | "bin" | "txt"))
        {
            return Err(UNSUPPORTED);
        }
        let language = if sql { "sql" } else { "unknown" };
        let legacy_selected = sql
            && !inherited_exclude
                .iter()
                .any(|pattern| path.contains(pattern));
        if !inherited_exclude
            .iter()
            .any(|pattern| path.contains(pattern))
        {
            if legacy_selected {
                read_paths.push(path.clone());
                before.insert(path);
                legacy.push(json!({"relPath":path,"language":language,"selectionDecision":"selected","reason":"SELECTED"}));
            } else {
                legacy.push(json!({"relPath":path,"language":language,"selectionDecision":"excluded","analysisOutcome":"not_applicable","reason":"LEGACY_UNSUPPORTED_EXTENSION"}));
            }
        }
        let excluded = v2_excludes.iter().any(|pattern| matches(path, pattern));
        let included = includes.iter().any(|pattern| matches(path, pattern));
        if excluded || !included {
            target.push(json!({"relPath":path,"language":language,"selectionDecision":"excluded","analysisOutcome":"not_applicable","reason":if excluded{"EXCLUDE_MATCH"}else{"INCLUDE_MISS"}}));
            continue;
        }
        after.insert(path);
        let mode = if sql {
            proposed["languages"]["sql"].as_str()
        } else {
            None
        };
        let candidate = match mode {
            Some("on") => {
                if !legacy_selected {
                    read_paths.push(path.clone());
                }
                json!({"relPath":path,"language":language,"selectionDecision":"selected","reason":"SELECTED"})
            }
            Some("off") => {
                json!({"relPath":path,"language":language,"selectionDecision":"selected","analysisOutcome":"disabled","reason":"LANGUAGE_DISABLED"})
            }
            _ => {
                json!({"relPath":path,"language":language,"selectionDecision":"selected","analysisOutcome":"unsupported","reason":"LANGUAGE_UNSUPPORTED"})
            }
        };
        target.push(candidate);
    }
    Ok(Discovery {
        legacy: json!({"candidates":legacy}),
        target: json!({"candidates":target}),
        diff: json!({
            "added":after.difference(&before).collect::<Vec<_>>(),
            "removed":before.difference(&after).collect::<Vec<_>>(),
            "unchanged":before.intersection(&after).collect::<Vec<_>>()
        }),
        read_paths,
    })
}
pub(super) struct Discovery {
    legacy: Value,
    target: Value,
    diff: Value,
    pub(super) read_paths: Vec<String>,
}

pub(super) struct Prepared {
    current: Value,
    proposed: Value,
    before_digest: String,
    after_digest: String,
}

impl Prepared {
    pub(super) fn discover(&self, paths: &[String]) -> PlanResult<Discovery> {
        candidates(paths, &self.current, &self.proposed)
    }

    pub(super) fn finish(
        self,
        discovery: Discovery,
        authored: Value,
        verification: Value,
    ) -> Value {
        json!({
            "currentConfigDigest": self.before_digest,
            "proposedConfigDigest": self.after_digest,
            "legacyDiscovery": discovery.legacy,
            "proposedDiscovery": discovery.target,
            "selectionDiff": discovery.diff,
            "authoredInventory": authored,
            "verificationState": verification
        })
    }
}

pub(super) fn parse_current(bytes: &[u8]) -> PlanResult<Value> {
    parse(bytes, ConfigVersion::V1)
}

pub(super) fn prepare(
    before: &[u8],
    current: Value,
    proposal_bytes: &[u8],
) -> PlanResult<Prepared> {
    let proposed = parse(proposal_bytes, ConfigVersion::V2)?;
    let policy = |value: &Value| {
        let mut object = value.as_object().cloned().ok_or(UNSUPPORTED)?;
        for key in [
            "version",
            "include",
            "exclude",
            "selectionMode",
            "languages",
            "repositoryRoot",
        ] {
            object.shift_remove(key);
        }
        canonical_json(&Value::Object(object)).map_err(|_| UNSUPPORTED)
    };
    if policy(&current)? != policy(&proposed)? {
        return Err("POLICY_CHANGE_REJECTED");
    }
    if proposed["selectionMode"] != "globs-v1"
        || proposed["languages"]
            .as_object()
            .is_none_or(|m| m.keys().any(|key| key != "sql"))
    {
        return Err(UNSUPPORTED);
    }
    let mut disk = proposed.clone();
    disk.as_object_mut()
        .ok_or(UNSUPPORTED)?
        .shift_remove("repositoryRoot");
    let disk: Value = serde_json::from_str(&canonical_json(&disk).map_err(|_| UNSUPPORTED)?)
        .map_err(|_| UNSUPPORTED)?;
    if has_non_integral_number(&disk) {
        return Err(UNSUPPORTED);
    }
    let after = serde_json::to_string_pretty(&disk).map_err(|_| UNSUPPORTED)? + "\n";
    Ok(Prepared {
        current,
        proposed,
        before_digest: digest(before),
        after_digest: digest(after.as_bytes()),
    })
}
fn has_non_integral_number(value: &Value) -> bool {
    match value {
        Value::Number(number) => !number.is_i64() && !number.is_u64(),
        Value::Array(values) => values.iter().any(has_non_integral_number),
        Value::Object(entries) => entries.values().any(has_non_integral_number),
        _ => false,
    }
}
pub(super) fn report(
    canonical: &str,
    result: PlanResult<Value>,
    abandoned_names: Vec<String>,
) -> PlanResult<(u8, Value)> {
    let (stat, plan, reason, code) = match result {
        Ok(value) => ("PLANNED", value, vec![], 0),
        Err(UNSUPPORTED) => return Err(UNSUPPORTED),
        Err(reason) => ("REFUSED", Value::Null, vec![reason], 1),
    };
    let digest = if plan.is_null() {
        None
    } else {
        let mut payload = plan.clone();
        payload["repositoryRoot"] = json!(canonical);
        payload["targetConfigPath"] = json!(".semctx/config.json");
        Some(digest_canonical(&payload).map_err(|_| UNSUPPORTED)?)
    };
    Ok((
        code,
        json!({
            "schemaVersion":1,"kind":"config_migration_report","operation":"plan","status":stat,
            "repositoryRoot":canonical,"planDigest":digest,"runId":null,"plan":plan,"reasons":reason,
            "requiredActions":[],"abandonedPreparations":abandoned_names
        }),
    ))
}

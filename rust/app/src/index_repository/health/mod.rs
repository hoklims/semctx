mod evaluation;
mod lookup;
mod policy;
mod shape;

use super::{Failure, coded, load_config, status};
use semctx_canonical::{canonical_json, digest_canonical};
use semctx_cli_args::parse_args;
use semctx_index_snapshot::{
    IndexHealthSnapshot, decode_repository_facts, read_checkpointed_index_health_snapshot,
};
use serde_json::{Value, json};
use std::ffi::OsString;
use std::path::Path;

fn array<'a>(value: &'a Value, key: &str) -> Result<&'a [Value], Failure> {
    value[key]
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| format!("invalid {key}").into())
}

fn sort_values(values: &mut [Value]) -> Result<(), Failure> {
    if values.iter().any(|value| !value.is_string()) {
        return Err("invalid string array".into());
    }
    values.sort_by(|left, right| {
        left.as_str()
            .unwrap_or_default()
            .encode_utf16()
            .cmp(right.as_str().unwrap_or_default().encode_utf16())
    });
    Ok(())
}

fn candidate_path(entry: &Value) -> Result<&str, Failure> {
    let paths = array(&entry["scope"], "selectedPaths")?;
    if paths.len() == 1 {
        paths[0].as_str()
    } else {
        entry["candidateIdentity"].as_str()
    }
    .ok_or_else(|| "invalid candidate path".into())
}

pub(super) fn partial_coverage(entries: &[Value]) -> Value {
    let count =
        |field: &str, value: &str| entries.iter().filter(|entry| entry[field] == value).count();
    json!({"status":"insufficient","candidates":entries.len(),"selected":count("selectionDecision","selected"),
        "excluded":count("selectionDecision","excluded"),"analyzed":count("analysisOutcome","analyzed"),
        "unsupported":count("analysisOutcome","unsupported"),"failed":count("analysisOutcome","failed"),
        "disabled":count("analysisOutcome","disabled")})
}

fn unavailable(status: &Value, plane: Option<&Value>, binding: &str) -> Value {
    let mut codes = vec![json!(if binding == "absent" {
        "DISCOVERY_NOT_ESTABLISHED"
    } else {
        "BINDING_INVALID"
    })];
    freshness_reasons(status, &mut codes);
    json!({
        "schemaVersion":1, "kind":"index_health", "capturedAt":plane.map(|plane| &plane["capturedAt"]),
        "binding":{"status":binding, "sidecarDigest":plane.map(|plane| &plane["sidecarDigest"]), "workspaceDigest":plane.map(|plane| &plane["workspaceDigest"])},
        "freshness":freshness(status),
        "coverage":{"status":"insufficient", "candidates":0, "selected":0, "excluded":0, "analyzed":0, "disabled":0, "unsupported":0, "failed":0},
        "candidates":[], "capabilities":[], "workspace":null,
        "evaluations":{"schemaVersion":1, "decisions":[], "reasonSummary":[]},
        "reasonSummary":evaluation::ordered(&codes),
    })
}

fn freshness(status: &Value) -> Value {
    json!({"verdict":status["verdict"], "canRunHighRiskControl":status["canRunHighRiskControl"], "reasons":status["reasons"]})
}

fn freshness_reasons(status: &Value, codes: &mut Vec<Value>) {
    match status["verdict"].as_str() {
        Some("UNSEALED") => codes.push(json!("CURRENT_STATE_UNSEALED")),
        Some("STALE") => codes.push(json!("CURRENT_STATE_STALE")),
        _ => {}
    }
}

fn stored_digests_match(plane: &Value, rows: &Value) -> Result<bool, Failure> {
    Ok(
        plane["sidecarDigest"] == digest_canonical(&plane["sidecar"])?
            && plane["workspaceDigest"] == digest_canonical(&plane["workspace"])?
            && plane["repositoryGraphHash"]
                == semctx_index_publication::repository_facts_hash(rows)?,
    )
}

fn binding(snapshot: &IndexHealthSnapshot, plane: &Value, rows: &Value) -> Result<bool, Failure> {
    let control: Value = serde_json::from_str(
        snapshot
            .control_index_snapshot
            .as_deref()
            .ok_or("missing control snapshot")?,
    )?;
    Ok(stored_digests_match(plane, rows)?
        && shape::control(&control)
        && control["schemaVersion"] == 2
        && control["planeAIndexSnapshotHash"] == digest_canonical(plane)?
        && references_match(snapshot, plane)?)
}

fn references_match(snapshot: &IndexHealthSnapshot, plane: &Value) -> Result<bool, Failure> {
    let references: Value = serde_json::from_str(
        snapshot
            .unresolved_reference_index
            .as_deref()
            .ok_or("missing unresolved references")?,
    )?;
    let mut ordered_references = array(&references, "references")?.to_vec();
    if ordered_references
        .iter()
        .any(|reference| !shape::reference(reference))
    {
        return Ok(false);
    }
    ordered_references.sort_by(|left, right| {
        left["edgeId"]
            .as_str()
            .unwrap_or_default()
            .encode_utf16()
            .cmp(right["edgeId"].as_str().unwrap_or_default().encode_utf16())
    });
    Ok(references["schemaVersion"] == 1
        && references["kind"] == "plane_a_unresolved_reference_index"
        && references["indexHash"] == digest_canonical(&json!(ordered_references))?
        && plane["unresolvedReferenceIndexHash"] == references["indexHash"])
}

// Only semantic preflight failures that occur before seal assembly can
// explain an absent seal here. A missing or malformed store is never one.
#[cfg(feature = "native-analysis-preview")]
fn semantic_preflight_failed(status: &Value) -> bool {
    if status == &crate::index_read::stale_baseline_status() {
        return true;
    }
    let Some([explanation]) = status["explanation"].as_array().map(Vec::as_slice) else {
        return false;
    };
    status["canRunHighRiskControl"] == false
        && status.get("freshnessSeal").is_some_and(Value::is_null)
        && status["reasons"] == json!([explanation["reason"]])
        && matches!(
            (explanation["reason"].as_str(), explanation["code"].as_str()),
            (
                Some("SEMANTIC_MODEL_INVALID"),
                Some("SEMANTIC_MODEL_INVALID")
            ) | (
                Some("SEMANTIC_LIFECYCLE_INVALID"),
                Some(
                    "SEMANTIC_LIFECYCLE_INVALID"
                        | "ACTIVE_CHANGE_POINTER_INVALID"
                        | "ACTIVE_CHANGE_OBSOLETE"
                        | "ACTIVE_CHANGE_POINTER_MISMATCH"
                        | "EVIDENCE_BASELINE_INVALID"
                )
            )
        )
}

#[cfg(feature = "native-analysis-preview")]
fn historical_binding(
    snapshot: &IndexHealthSnapshot,
    plane: &Value,
    status: &Value,
    config: &Value,
    allow_working_tree: bool,
) -> Result<bool, Failure> {
    let seal = &status["freshnessSeal"];
    let qualified = config["selectionMode"] == "qualified-static-v1";
    // The pinned v1 producer copies the repository scope digest into
    // sourceDigest. An outer hash cannot repair a disagreement between them.
    if config["version"] == 1
        && (!plane["sidecar"]["sourceDigest"].is_string()
            || plane["sidecar"]["sourceDigest"] != plane["sidecar"]["scope"]["sourceStateDigest"])
    {
        return Ok(false);
    }
    match status["verdict"].as_str() {
        Some("STALE") => {}
        Some("DIRTY_KNOWN") if qualified || !allow_working_tree => {}
        Some("FRESH") if qualified => {}
        Some("UNSEALED") if semantic_preflight_failed(status) => {
            // Recheck stored hunks, references and attestations independently.
            // Never construct a current seal or recover a baseline from history.
            let Some(raw) = snapshot.control_index_snapshot.as_deref() else {
                return Ok(false);
            };
            let Ok((indexed, _)) = status::binding(snapshot, raw) else {
                return Ok(false);
            };
            let Some(root) = config["repositoryRoot"].as_str() else {
                return Ok(false);
            };
            // Match the optional commit syntax normally enforced by assemble_seal.
            let valid_head = indexed.inputs.head_commit.as_deref().is_none_or(|head| {
                matches!(head.len(), 40 | 64)
                    && head
                        .bytes()
                        .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
            });
            return Ok(valid_head
                && indexed.inputs.repository_root == root.replace('\\', "/")
                && plane["repositoryGraphHash"] == indexed.inputs.repository_graph_hash
                && snapshot
                    .schema_version
                    .as_deref()
                    .and_then(|v| v.parse::<u64>().ok())
                    == Some(indexed.inputs.store_schema_version));
        }
        Some("UNSEALED") if status["reasons"] == json!(["GIT_STATE_UNAVAILABLE"]) => {}
        // Failed replay of an eligible current tree must stay invalid.
        _ => return Ok(false),
    }
    Ok(
        seal["indexedPlaneAIndexSnapshotHash"] == digest_canonical(plane)?
            && seal["indexedRepositoryGraphHash"] == plane["repositoryGraphHash"]
            && seal["indexedAt"] == plane["capturedAt"],
    )
}

// This proof is deliberately kept out of the public JSON. Historical
// diagnostics may be valid even when current verification is inadmissible.
pub(super) struct Observation {
    pub(super) report: Value,
    #[cfg(feature = "native-analysis-preview")]
    pub(super) reproduced: bool,
    #[cfg(feature = "native-analysis-preview")]
    compiler_reproduced: bool,
}

impl Observation {
    fn diagnostic(report: Value) -> Self {
        Self {
            report,
            #[cfg(feature = "native-analysis-preview")]
            reproduced: false,
            #[cfg(feature = "native-analysis-preview")]
            compiler_reproduced: false,
        }
    }

    #[cfg(test)]
    pub(super) fn for_test(report: Value) -> Self {
        Self {
            report,
            #[cfg(feature = "native-analysis-preview")]
            reproduced: true,
            #[cfg(feature = "native-analysis-preview")]
            compiler_reproduced: true,
        }
    }
}

fn report(
    snapshot: &IndexHealthSnapshot,
    observed: &status::ObservedStatus,
    config: &Value,
    #[cfg(feature = "native-analysis-preview")] allow_working_tree: bool,
) -> Result<Observation, Failure> {
    let status = &observed.report;
    let missing = |plane, binding| Ok(Observation::diagnostic(unavailable(status, plane, binding)));
    let Some(raw) = snapshot.plane_a_index_snapshot.as_deref() else {
        return missing(None, "absent");
    };
    let plane = match serde_json::from_str::<Value>(raw) {
        Ok(plane) => plane,
        Err(_) => return missing(None, "invalid"),
    };
    let Some(lookup) = shape::plane(&plane) else {
        return missing(None, "invalid");
    };
    let Ok(rows) = decode_repository_facts(snapshot.clone()) else {
        return missing(Some(&plane), "invalid");
    };
    if snapshot
        .control_index_snapshot
        .as_deref()
        .is_some_and(|raw| {
            serde_json::from_str::<Value>(raw).map_or(true, |control| !shape::control(&control))
        })
    {
        return missing(Some(&plane), "invalid");
    }
    #[cfg(feature = "native-analysis-preview")]
    if snapshot.control_index_snapshot.is_none() && plane["sidecar"]["partial"] == true {
        // A navigation index has no control seal. Check its local digests
        // before projecting any stored diagnostics, without granting authority.
        if !stored_digests_match(&plane, &rows).unwrap_or(false)
            || !references_match(snapshot, &plane).unwrap_or(false)
        {
            return missing(Some(&plane), "invalid");
        }
        let entries = array(&plane["sidecar"], "discoveryLedger")?;
        let mut result = unavailable(status, Some(&plane), "absent");
        result["partial"] = json!(true);
        result["coverage"] = partial_coverage(entries);
        result["workspace"] = plane["workspace"].clone();
        let mut codes = vec![
            json!("BINDING_UNSEALED"),
            json!("NEGATIVE_COMPLETENESS_MISSING"),
            json!("POLICY_DENIED"),
        ];
        freshness_reasons(status, &mut codes);
        if !array(&plane["workspace"], "diagnostics")?.is_empty() {
            codes.push(json!("AMBIGUOUS_LAYOUT"));
        }
        for entry in entries {
            if let Some(code) = evaluation::terminal(&entry["analysisOutcome"]) {
                codes.push(json!(code));
            }
        }
        result["reasonSummary"] = json!(evaluation::ordered(&codes));
        result["candidates"] = json!(
            entries
                .iter()
                .map(|e| json!({"candidateIdentity":e["candidateIdentity"],
            "path":e["scope"]["selectedPaths"][0],"language":e["scope"]["language"],
            "workspaceUnitId":e["scope"]["workspaceUnitId"],
            "selectionDecision":e["selectionDecision"],"analysisOutcome":e["analysisOutcome"],
            "analysisReasons":e["analysisReasons"],"selectionReasons":e["selectionReasons"],
            "negativeEvidenceEligible":false}))
                .collect::<Vec<_>>()
        );
        return Ok(Observation::diagnostic(result));
    }
    let valid = binding(snapshot, &plane, &rows).unwrap_or(false);
    let evidence = policy::Evidence::for_snapshot(
        valid,
        &plane,
        observed,
        config,
        #[cfg(feature = "native-analysis-preview")]
        allow_working_tree,
    );
    #[cfg(feature = "native-analysis-preview")]
    let replay_missing = !evidence.reproduced();
    #[cfg(not(feature = "native-analysis-preview"))]
    let replay_missing = false;
    #[cfg(feature = "native-analysis-preview")]
    if matches!(config["version"].as_u64(), Some(1 | 2))
        && replay_missing
        && (!valid || !historical_binding(snapshot, &plane, status, config, allow_working_tree)?)
    {
        return missing(Some(&plane), "invalid");
    }
    let profiles = array(&plane["sidecar"], "capabilityProfiles")?;
    let mut candidates = Vec::new();
    let mut entries: Vec<_> = array(&plane["sidecar"], "discoveryLedger")?
        .iter()
        .collect();
    entries.sort_by(|left, right| {
        left["candidateIdentity"]
            .as_str()
            .unwrap_or_default()
            .encode_utf16()
            .cmp(
                right["candidateIdentity"]
                    .as_str()
                    .unwrap_or_default()
                    .encode_utf16(),
            )
    });
    for entry in entries {
        candidates.push(json!({
            "candidateIdentity":entry["candidateIdentity"], "path":candidate_path(entry)?, "language":entry["scope"]["language"],
            "workspaceUnitId":entry["scope"]["workspaceUnitId"], "selectionDecision":entry["selectionDecision"],
            "analysisOutcome":entry["analysisOutcome"], "selectionReasons":entry["selectionReasons"],
            "analysisReasons":entry["analysisReasons"], "producer":entry["selectedProducer"],
            "negativeEvidenceEligible":!replay_missing && lookup.eligible(entry),
        }));
    }
    let evaluations = evaluation::evaluate_all(&plane, status, config, &evidence, &lookup)?;
    let mut codes = Vec::new();
    if !valid {
        codes.push(json!("BINDING_INVALID"));
    }
    freshness_reasons(status, &mut codes);
    for candidate in &candidates {
        if let Some(reason) = evaluation::terminal(&candidate["analysisOutcome"]) {
            codes.push(json!(reason));
        }
        if candidate["analysisOutcome"] == "analyzed"
            && candidate["negativeEvidenceEligible"] != true
        {
            codes.push(json!("NEGATIVE_COMPLETENESS_MISSING"));
        }
    }
    let ambiguous = !array(&plane["workspace"], "diagnostics")?.is_empty();
    if ambiguous {
        codes.push(json!("AMBIGUOUS_LAYOUT"));
    }
    codes.extend_from_slice(array(&evaluations, "reasonSummary")?);
    let selected: Vec<_> = candidates
        .iter()
        .filter(|candidate| candidate["selectionDecision"] == "selected")
        .collect();
    let insufficient = replay_missing
        || !valid
        || ambiguous
        || selected
            .iter()
            .any(|candidate| evaluation::terminal(&candidate["analysisOutcome"]).is_some())
        || array(&evaluations, "decisions")?.iter().any(|decision| {
            decision["decisionKind"] == "pre_subject"
                || [
                    "discoveryAndScope",
                    "bindingAndIntegrity",
                    "currentFreshness",
                    "capabilityMatch",
                    "taskRelativeAuthority",
                ]
                .iter()
                .any(|gate| decision["gates"][*gate] == "failed")
        });
    let partial = selected.iter().any(|candidate| {
        candidate["analysisOutcome"] == "analyzed"
            && (candidate["negativeEvidenceEligible"] != true
                || candidate["analysisReasons"]
                    .as_array()
                    .is_some_and(|reasons| !reasons.is_empty()))
    });
    let count = |outcome: &str| {
        candidates
            .iter()
            .filter(|candidate| candidate["analysisOutcome"] == outcome)
            .count()
    };
    let mut profiles: Vec<_> = profiles.iter().collect();
    profiles.sort_by(|left, right| {
        left["profileId"]
            .as_str()
            .unwrap_or_default()
            .encode_utf16()
            .cmp(
                right["profileId"]
                    .as_str()
                    .unwrap_or_default()
                    .encode_utf16(),
            )
    });
    let capabilities: Vec<_> = profiles.iter().map(|profile| json!({
        "profileId":profile["profileId"], "factKind":profile["factKind"], "language":profile["scope"]["language"],
        "producer":profile["producer"], "completenessClaim":profile["completenessClaim"],
        "negativeEvidenceEligible":!replay_missing && profile["negativeEvidenceEligible"] == true, "label":profile["label"],
    })).collect();
    let report = json!({
        "schemaVersion":1, "kind":"index_health", "capturedAt":plane["capturedAt"],
        "binding":{"status":if valid { "valid" } else { "invalid" }, "sidecarDigest":plane["sidecarDigest"], "workspaceDigest":plane["workspaceDigest"]},
        "freshness":freshness(status), "coverage":{"status":if insufficient { "insufficient" } else if partial { "partial" } else { "complete" },
            "candidates":candidates.len(), "selected":selected.len(), "excluded":candidates.len()-selected.len(),
            "analyzed":count("analyzed"), "disabled":count("disabled"), "unsupported":count("unsupported"), "failed":count("failed")},
        "candidates":candidates, "capabilities":capabilities, "workspace":plane["workspace"],
        "evaluations":evaluations, "reasonSummary":evaluation::ordered(&codes),
    });
    Ok(Observation {
        report,
        #[cfg(feature = "native-analysis-preview")]
        reproduced: evidence.reproduced(),
        #[cfg(feature = "native-analysis-preview")]
        compiler_reproduced: evidence.reproduced_by_compiler(),
    })
}

#[cfg(feature = "native-analysis-preview")]
pub(crate) struct TaskGraph {
    pub(crate) facts: Value,
    pub(crate) analyzed: std::collections::BTreeSet<String>,
    pub(crate) python_declarations_only: bool,
}

/// Positive navigation can use a reproduced declaration even if unrelated
/// files are unsupported. Never grant a task from a prior or partial index.
#[cfg(feature = "native-analysis-preview")]
fn is_admissible_partial_rust_sidecar(plane: &Value) -> bool {
    if plane["sidecar"]["partial"] != true {
        return false;
    }
    let Some(entries) = plane["sidecar"]["discoveryLedger"].as_array() else {
        return false;
    };
    let has_analyzed_rust = entries.iter().any(|entry| {
        entry["selectionDecision"] == "selected"
            && entry["analysisOutcome"] == "analyzed"
            && entry["scope"]["language"] == "rust"
    });
    if !has_analyzed_rust {
        return false;
    }
    let Some(profiles) = plane["sidecar"]["capabilityProfiles"].as_array() else {
        return false;
    };
    let rust_profiles: Vec<_> = profiles
        .iter()
        .filter(|profile| profile["scope"]["language"] == "rust")
        .collect();
    !rust_profiles.is_empty()
        && rust_profiles.iter().all(|profile| {
            profile["completenessClaim"] == "partial"
                && profile["negativeEvidenceEligible"] == false
        })
}

#[cfg(feature = "native-analysis-preview")]
pub(crate) fn task_graph(
    root: &Path,
    generation: &semctx_index_write::IndexGeneration,
) -> Option<TaskGraph> {
    let mut facts = None;
    let observed =
        status::observe_for_replay(root, false, |input| facts = Some(input.facts)).ok()?;
    let status = &observed.report;
    let seal = &status["freshnessSeal"];
    let meta = generation.metadata();
    let plane: Value = serde_json::from_str(meta.get("plane_a_index_snapshot_v1")?).ok()?;
    let partial_rust = is_admissible_partial_rust_sidecar(&plane);
    if status["verdict"] != "FRESH"
        || status["canRunHighRiskControl"] != true
        || (plane["sidecar"]["partial"] == true && !partial_rust)
        || seal["repositoryGraphHash"] != meta.get("indexed_repository_graph_hash")?.as_str()
        || seal["planeAIndexSnapshotHash"] != digest_canonical(&plane).ok()?
    {
        return None;
    }
    observed.semantic_input_hash.as_deref()?;
    let health = observe_with_status_mode(root, false, Some(&observed), false).ok()?;
    if !health.reproduced || health.report["binding"]["status"] != "valid" {
        return None;
    }
    if partial_rust
        && health
            .report
            .get("candidates")
            .and_then(Value::as_array)?
            .iter()
            .any(|row| row["language"] == "rust" && row["negativeEvidenceEligible"] == true)
    {
        return None;
    }
    let mut analyzed = std::collections::BTreeSet::new();
    let mut python_only = true;
    for row in health.report["candidates"].as_array()? {
        if row["selectionDecision"] != "selected"
            || row["analysisOutcome"] != "analyzed"
            || row["producer"].is_null()
        {
            continue;
        }
        python_only &= row["language"] == "python";
        if !analyzed.insert(row["path"].as_str()?.to_owned()) {
            return None;
        }
    }
    let complete_selection = health.report["coverage"]["selected"] == analyzed.len();
    Some(TaskGraph {
        facts: facts?,
        python_declarations_only: python_only && !analyzed.is_empty() && complete_selection,
        analyzed,
    })
}

pub(crate) fn observe(root: &Path) -> Result<Value, Failure> {
    observe_with_status_mode(
        root,
        false,
        None,
        #[cfg(feature = "native-analysis-preview")]
        true,
    )
    .map(|observation| observation.report)
}

pub(super) fn observe_with_status_mode(
    root: &Path,
    ignore_stale_baseline: bool,
    prior: Option<&status::ObservedStatus>,
    #[cfg(feature = "native-analysis-preview")] allow_working_tree: bool,
) -> Result<Observation, Failure> {
    let root = semctx_index_publication::canonical_repository_path(root)?;
    let config = match load_config(&root) {
        Ok(config) => config,
        Err(error)
            if error
                .downcast_ref::<super::CodedFailure>()
                .is_some_and(|error| error.code == "CONFIG_NOT_FOUND") =>
        {
            return Ok(Observation::diagnostic(unavailable(
                &status::observe_with_stale_gate(&root, ignore_stale_baseline)?,
                None,
                "absent",
            )));
        }
        Err(error) => return Err(error),
    };
    let snapshot =
        read_checkpointed_index_health_snapshot(&root).map_err(|error| format!("{error:?}"))?;
    let observed;
    let before = match prior {
        Some(prior) => prior,
        None => {
            #[cfg(feature = "native-analysis-preview")]
            {
                observed = status::observe_for_replay(&root, ignore_stale_baseline, |_| {})?;
            }
            #[cfg(not(feature = "native-analysis-preview"))]
            {
                observed = status::observe_detailed(&root, ignore_stale_baseline)?;
            }
            &observed
        }
    };
    let health = report(
        &snapshot,
        before,
        &config,
        #[cfg(feature = "native-analysis-preview")]
        allow_working_tree,
    )?;
    #[cfg(feature = "native-analysis-preview")]
    if let (true, Some(status::LiveCapture::Compiler { inputs, .. })) =
        (health.compiler_reproduced, before.capture.as_ref())
    {
        // The compiler replay just completed a full live post-extraction
        // discovery and compiler digest check matching `inputs`. Revalidate
        // the physical inputs (including Git-ignored sources), config, Git
        // state, semantic inputs, snapshot, and seal equality without
        // repeating two more compiler discovery spawns.
        status::require_unchanged_after_compiler_replay(
            &root,
            ignore_stale_baseline,
            &before.report,
            before.semantic_input_hash.as_deref().unwrap_or_default(),
            &config,
            inputs,
        )?;
    } else {
        // A commit, edit or semantic change during a compiler replay must
        // invalidate the observation, even if the database did not change.
        status::require_unchanged(
            &root,
            ignore_stale_baseline,
            &before.report,
            before.semantic_input_hash.as_deref().unwrap_or_default(),
        )?;
    }
    if read_checkpointed_index_health_snapshot(&root).map_err(|error| {
        coded(
            "GIT_ERROR",
            format!("index changed during health capture: {error:?}"),
        )
    })? != snapshot
        || load_config(&root)? != config
    {
        return Err(coded(
            "GIT_ERROR",
            "repository inputs changed during health capture",
        ));
    }
    Ok(health)
}

pub(crate) fn mcp_report(root: &Path, request: Value) -> Value {
    match observe(root).and_then(|report| {
        semctx_index_health_projection::project_index_health_data(report, request)
            .map_err(Into::into)
    }) {
        Ok(report) => report,
        Err(error) => {
            json!({"readinessError":error.downcast_ref::<super::CodedFailure>().map_or("STORE_ERROR", |error| error.code)})
        }
    }
}

pub(crate) fn run(args: &[OsString]) -> Option<i32> {
    let tokens = args
        .iter()
        .map(|value| value.to_str())
        .collect::<Option<Vec<_>>>()?;
    let args = parse_args(&tokens);
    if args.positionals() != ["index-health"]
        || !args.duplicate_flags().is_empty()
        || args.flags().iter().any(|(name, _)| {
            !matches!(
                *name,
                "root" | "json" | "summary" | "section" | "cursor" | "limit"
            )
        })
    {
        return None;
    }
    let has = |name| args.flags().iter().any(|(key, _)| *key == name);
    let project = has("summary") || has("section");
    if (project && !args.flag_bool("json"))
        || (has("summary") && (!args.flag_bool("summary") || has("section")))
        || (!has("section") && (has("cursor") || has("limit")))
    {
        return None;
    }
    let root = Path::new(if has("root") {
        args.flag_string("root")
            .filter(|root| !root.is_empty() && !root.starts_with('-'))?
    } else {
        "."
    });
    let mut request = json!({});
    for name in ["section", "cursor"] {
        if has(name) {
            request[name] = json!(args.flag_string(name).filter(|value| !value.is_empty())?);
        }
    }
    if has("limit") {
        request["limit"] = json!(args.flag_string("limit")?.parse::<u64>().ok()?);
    }
    Some(
        match observe(root).and_then(|report| {
            let code = if report["binding"]["status"] != "valid"
                || report["freshness"]["canRunHighRiskControl"] != true
            {
                3
            } else {
                crate::index_read::health_exit_code(&report).ok_or("invalid coverage status")?
            };
            let rendered = if project {
                let projected =
                    semctx_index_health_projection::project_index_health_data(report, request)?;
                if let Some(error) = projected.get("error") {
                    let code = match error["code"].as_str() {
                        Some("INVALID_TASK_INPUT") => "INVALID_TASK_INPUT",
                        Some("INDEX_HEALTH_CURSOR_INVALID") => "INDEX_HEALTH_CURSOR_INVALID",
                        Some("INDEX_HEALTH_CURSOR_STALE") => "INDEX_HEALTH_CURSOR_STALE",
                        Some("INDEX_HEALTH_RESPONSE_TOO_LARGE") => {
                            "INDEX_HEALTH_RESPONSE_TOO_LARGE"
                        }
                        _ => "STORE_ERROR",
                    };
                    return Err(coded(
                        code,
                        error["message"]
                            .as_str()
                            .unwrap_or("invalid index health projection request"),
                    ));
                }
                canonical_json(&projected["report"])?
            } else if args.flag_bool("json") {
                serde_json::to_string_pretty(&report)?
            } else {
                crate::index_read::render_health_text(&report, crate::index_read::color_enabled())
                    .ok_or("cannot render health report")?
            };
            Ok((rendered, code))
        }) {
            Ok((report, code)) => {
                println!("{report}");
                code
            }
            Err(error) => super::failure(
                error
                    .downcast_ref::<super::CodedFailure>()
                    .map_or("STORE_ERROR", |error| error.code),
                &error.to_string(),
            ),
        },
    )
}

#[cfg(all(test, feature = "native-analysis-preview"))]
mod tests {
    use super::*;

    #[test]
    fn partial_rust_sidecar_is_admissible_only_with_non_negative_profiles() {
        let valid = json!({
            "sidecar": {
                "partial": true,
                "discoveryLedger": [{
                    "selectionDecision": "selected",
                    "analysisOutcome": "analyzed",
                    "scope": {"language": "rust"}
                }],
                "capabilityProfiles": [{
                    "scope": {"language": "rust"},
                    "completenessClaim": "partial",
                    "negativeEvidenceEligible": false
                }]
            }
        });
        assert!(is_admissible_partial_rust_sidecar(&valid));

        let mut negative_eligible = valid.clone();
        negative_eligible["sidecar"]["capabilityProfiles"][0]["negativeEvidenceEligible"] =
            json!(true);
        assert!(!is_admissible_partial_rust_sidecar(&negative_eligible));

        let mut complete_claim = valid.clone();
        complete_claim["sidecar"]["capabilityProfiles"][0]["completenessClaim"] =
            json!("complete");
        assert!(!is_admissible_partial_rust_sidecar(&complete_claim));

        let mut non_rust = valid;
        non_rust["sidecar"]["discoveryLedger"][0]["scope"]["language"] = json!("typescript");
        assert!(!is_admissible_partial_rust_sidecar(&non_rust));
    }

    #[test]
    fn navigation_requires_the_published_reference_index_before_projection() {
        let rows = json!({"graph":{"nodes":[],"edges":[]},"claims":[],"evidence":[]});
        let digest = digest_canonical(&rows).unwrap();
        let scope = json!({"repositoryIdentity":"repo:example","language":"typescript",
            "sourceStateDigest":digest,"selectedPathSetDigest":digest,"selectedPaths":["api.d.ts"]});
        let sidecar = json!({"schemaVersion":1,"partial":true,"scope":scope,
            "producerConfigurationDigest":digest,"factSchemaDigest":digest,"sourceDigest":digest,
            "capabilityProfiles":[],"producerResults":[],"factBatches":[],
            "discoveryLedger":[{"candidateIdentity":"typescript:api.d.ts","scope":scope,
                "selectionDecision":"selected","analysisOutcome":"unsupported",
                "selectionReasons":[],"analysisReasons":[]}]});
        let workspace = json!({"schemaVersion":1,"repositoryId":"repo:example","nodes":[],
            "edges":[],"candidates":[],"diagnostics":[]});
        let references = json!([{"edgeId":"edge:documents:6ad26b4d","kind":"documents",
            "from":"doc:README.md","to":"cap:missing","missing":"cap:missing"}]);
        let metadata = semctx_index_publication::prepare_plane_a_with_head(
            &rows,
            &sidecar,
            &workspace,
            &references,
            "2026-01-01T00:00:00.000Z",
            None,
        )
        .unwrap()
        .metadata;
        let mut snapshot = IndexHealthSnapshot {
            plane_a_index_snapshot: metadata.get("plane_a_index_snapshot_v1").cloned(),
            unresolved_reference_index: metadata
                .get("plane_a_unresolved_reference_index_v1")
                .cloned(),
            control_index_snapshot: None,
            observed_hunk_index: None,
            attestation_index: None,
            schema_version: None,
            nodes: vec![],
            edges: vec![],
            evidence: vec![],
            claims: vec![],
        };
        let status = json!({"verdict":"UNSEALED","canRunHighRiskControl":false,"reasons":["INDEX_SNAPSHOT_MISSING"]});
        let status = status::ObservedStatus {
            report: status,
            semantic_input_hash: None,
            capture: None,
        };
        let inspect = |snapshot: &IndexHealthSnapshot| {
            let observation = report(snapshot, &status, &json!({"version":2}), true).unwrap();
            assert!(!observation.reproduced);
            observation.report
        };
        let good = inspect(&snapshot);
        assert_eq!(good["binding"]["status"], "absent");
        assert_eq!(good["coverage"]["candidates"], 1);
        let mut altered: Value =
            serde_json::from_str(snapshot.unresolved_reference_index.as_deref().unwrap()).unwrap();
        altered["references"] = json!([]);
        let stale_hash = altered.to_string();
        altered["indexHash"] = json!(digest_canonical(&altered["references"]).unwrap());
        for raw in [
            None,
            Some("{".into()),
            Some(stale_hash),
            Some(altered.to_string()),
        ] {
            snapshot.unresolved_reference_index = raw;
            let invalid = inspect(&snapshot);
            assert_eq!(invalid["binding"]["status"], "invalid");
            assert_eq!(
                invalid["reasonSummary"],
                json!(["BINDING_INVALID", "CURRENT_STATE_UNSEALED"])
            );
            assert_eq!(invalid["candidates"], json!([]));
            assert_eq!(invalid["coverage"]["analyzed"], 0);
            assert!(invalid["workspace"].is_null());
        }
    }

    #[test]
    fn navigation_requires_matching_sidecar_workspace_and_graph_digests() {
        let rows = json!({"graph":{"nodes":[],"edges":[]},"claims":[],"evidence":[]});
        let mut plane = json!({"sidecar":{"partial":true},"workspace":{"nodes":[]}});
        plane["sidecarDigest"] = json!(digest_canonical(&plane["sidecar"]).unwrap());
        plane["workspaceDigest"] = json!(digest_canonical(&plane["workspace"]).unwrap());
        plane["repositoryGraphHash"] =
            json!(semctx_index_publication::repository_facts_hash(&rows).unwrap());
        assert!(stored_digests_match(&plane, &rows).unwrap());
        for key in ["sidecar", "workspace", "repositoryGraphHash"] {
            let mut changed = plane.clone();
            changed[key] = Value::Null;
            assert!(!stored_digests_match(&changed, &rows).unwrap(), "{key}");
        }
    }

    #[test]
    fn reference_shape_accepts_short_and_canonical_disambiguated_edge_ids() {
        let short_id = "edge:belongs_to:aaf2ebe6";
        let from = "mod:src/f7am8in.ts";
        let to = "repo:semctx";
        let digest = digest_canonical(&json!(["edge-v1", "belongs_to", from, to])).unwrap();
        assert!(shape::reference(&json!({
            "edgeId": short_id,
            "kind": "belongs_to",
            "from": from,
            "to": to,
            "missing": to,
        })));
        assert!(shape::reference(&json!({
            "edgeId": format!("{short_id}:{digest}"),
            "kind": "belongs_to",
            "from": from,
            "to": to,
            "missing": to,
        })));
        assert!(!shape::reference(&json!({
            "edgeId": format!("{short_id}:sha256:{}", "0".repeat(64)),
            "kind": "belongs_to",
            "from": from,
            "to": to,
            "missing": to,
        })));
    }
}

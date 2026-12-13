mod evaluation;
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

fn binding(snapshot: &IndexHealthSnapshot, plane: &Value, rows: &Value) -> Result<bool, Failure> {
    let control: Value = serde_json::from_str(
        snapshot
            .control_index_snapshot
            .as_deref()
            .ok_or("missing control snapshot")?,
    )?;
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
    Ok(
        plane["sidecarDigest"] == digest_canonical(&plane["sidecar"])?
            && plane["workspaceDigest"] == digest_canonical(&plane["workspace"])?
            && plane["repositoryGraphHash"]
                == semctx_index_publication::repository_facts_hash(rows)?
            && shape::control(&control)
            && control["schemaVersion"] == 2
            && control["planeAIndexSnapshotHash"] == digest_canonical(plane)?
            && references["schemaVersion"] == 1
            && references["kind"] == "plane_a_unresolved_reference_index"
            && references["references"].is_array()
            && references["indexHash"] == digest_canonical(&json!(ordered_references))?
            && plane["unresolvedReferenceIndexHash"] == references["indexHash"],
    )
}

fn report(
    snapshot: &IndexHealthSnapshot,
    status: &Value,
    config: &Value,
    #[cfg(feature = "native-analysis-preview")] checkout: Option<&super::verify::RangeCheckout>,
) -> Result<Value, Failure> {
    let Some(raw) = snapshot.plane_a_index_snapshot.as_deref() else {
        return Ok(unavailable(status, None, "absent"));
    };
    let plane = match serde_json::from_str::<Value>(raw) {
        Ok(plane) if shape::plane(&plane) => plane,
        _ => return Ok(unavailable(status, None, "invalid")),
    };
    let Ok(rows) = decode_repository_facts(snapshot.clone()) else {
        return Ok(unavailable(status, Some(&plane), "invalid"));
    };
    if snapshot
        .control_index_snapshot
        .as_deref()
        .is_some_and(|raw| {
            serde_json::from_str::<Value>(raw).map_or(true, |control| !shape::control(&control))
        })
    {
        return Ok(unavailable(status, Some(&plane), "invalid"));
    }
    #[cfg(feature = "native-analysis-preview")]
    if snapshot.control_index_snapshot.is_none() && plane["sidecar"]["partial"] == true {
        let entries = array(&plane["sidecar"], "discoveryLedger")?;
        let mut result = unavailable(status, Some(&plane), "absent");
        result["partial"] = json!(true);
        result["coverage"] = partial_coverage(entries);
        result["workspace"] = plane["workspace"].clone();
        result["reasonSummary"] = json!([
            "BINDING_UNSEALED",
            "NEGATIVE_COMPLETENESS_MISSING",
            "POLICY_DENIED"
        ]);
        result["candidates"] = json!(
            entries
                .iter()
                .map(|e| json!({"candidateIdentity":e["candidateIdentity"],
            "path":e["scope"]["selectedPaths"][0],"language":e["scope"]["language"],
            "selectionDecision":e["selectionDecision"],"analysisOutcome":e["analysisOutcome"],
            "analysisReasons":e["analysisReasons"],"selectionReasons":e["selectionReasons"],
            "negativeEvidenceEligible":false}))
                .collect::<Vec<_>>()
        );
        return Ok(result);
    }
    let valid = binding(snapshot, &plane, &rows).unwrap_or(false);
    let evidence = policy::Evidence::for_snapshot(
        valid,
        &plane,
        status,
        config,
        #[cfg(feature = "native-analysis-preview")]
        checkout,
    );
    // A changed or empty ledger cannot grant its own exclusions.
    #[cfg(feature = "native-analysis-preview")]
    if config["version"] == 2 && !evidence.reproduced() {
        return Ok(unavailable(status, Some(&plane), "invalid"));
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
        let matching: Vec<_> = profiles
            .iter()
            .filter(|profile| {
                profile["scope"] == entry["scope"]
                    && profile["producer"] == entry["selectedProducer"]
                    && !entry["selectedProducer"].is_null()
            })
            .collect();
        candidates.push(json!({
            "candidateIdentity":entry["candidateIdentity"], "path":candidate_path(entry)?, "language":entry["scope"]["language"],
            "workspaceUnitId":entry["scope"]["workspaceUnitId"], "selectionDecision":entry["selectionDecision"],
            "analysisOutcome":entry["analysisOutcome"], "selectionReasons":entry["selectionReasons"],
            "analysisReasons":entry["analysisReasons"], "producer":entry["selectedProducer"],
            "negativeEvidenceEligible":!matching.is_empty() && matching.iter().all(|profile| profile["negativeEvidenceEligible"] == true),
        }));
    }
    let evaluations = evaluation::evaluate_all(&plane, status, config, &evidence)?;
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
    let insufficient = !valid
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
        "negativeEvidenceEligible":profile["negativeEvidenceEligible"], "label":profile["label"],
    })).collect();
    Ok(json!({
        "schemaVersion":1, "kind":"index_health", "capturedAt":plane["capturedAt"],
        "binding":{"status":if valid { "valid" } else { "invalid" }, "sidecarDigest":plane["sidecarDigest"], "workspaceDigest":plane["workspaceDigest"]},
        "freshness":freshness(status), "coverage":{"status":if insufficient { "insufficient" } else if partial { "partial" } else { "complete" },
            "candidates":candidates.len(), "selected":selected.len(), "excluded":candidates.len()-selected.len(),
            "analyzed":count("analyzed"), "disabled":count("disabled"), "unsupported":count("unsupported"), "failed":count("failed")},
        "candidates":candidates, "capabilities":capabilities, "workspace":plane["workspace"],
        "evaluations":evaluations, "reasonSummary":evaluation::ordered(&codes),
    }))
}

pub(crate) fn observe(root: &Path) -> Result<Value, Failure> {
    observe_with_status_mode(
        root,
        false,
        None,
        #[cfg(feature = "native-analysis-preview")]
        None,
    )
}

pub(super) fn observe_with_status_mode(
    root: &Path,
    ignore_stale_baseline: bool,
    prior: Option<(&Value, &str)>,
    #[cfg(feature = "native-analysis-preview")] checkout: Option<&super::verify::RangeCheckout>,
) -> Result<Value, Failure> {
    let root = semctx_index_publication::canonical_repository_path(root)?;
    let config = match load_config(&root) {
        Ok(config) => config,
        Err(error)
            if error
                .downcast_ref::<super::CodedFailure>()
                .is_some_and(|error| error.code == "CONFIG_NOT_FOUND") =>
        {
            return Ok(unavailable(
                &status::observe_with_stale_gate(&root, ignore_stale_baseline)?,
                None,
                "absent",
            ));
        }
        Err(error) => return Err(error),
    };
    let snapshot =
        read_checkpointed_index_health_snapshot(&root).map_err(|error| format!("{error:?}"))?;
    let observed;
    let (before, semantic) = match prior {
        Some(pair) => pair,
        None => {
            observed = status::observe_detailed(&root, ignore_stale_baseline)?;
            (
                &observed.report,
                observed.semantic_input_hash.as_deref().unwrap_or_default(),
            )
        }
    };
    let health = report(
        &snapshot,
        before,
        &config,
        #[cfg(feature = "native-analysis-preview")]
        checkout,
    )?;
    if cfg!(feature = "native-analysis-preview") {
        // A commit, edit or semantic change during a compiler replay must
        // invalidate the observation, even if the database did not change.
        status::require_unchanged(&root, ignore_stale_baseline, before, semantic)?;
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

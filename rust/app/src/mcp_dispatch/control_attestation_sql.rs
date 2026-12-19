use crate::{
    index_read::{ControlAttestationSqlObservation, observe_control_attestation_sql},
    mcp_read_only::unavailable_control_status,
};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::Path;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

use crate::mcp_dispatch::arguments::input_within_public_budget;
use crate::mcp_dispatch::response::{
    MCP_RESULT_MAX_BYTES, PREFLIGHT_DEFAULT_MS, bounded_report, error_result, internal_error,
    invalid_arguments, ordinary_result, response_too_large, root_error,
};
use crate::mcp_dispatch::schema_shape::SchemaShape;
use semctx_mcp_root::RepositoryRootResolver;
use semctx_mcp_stdio::Cancellation;
use std::io;
use std::sync::OnceLock;

pub(super) fn call(
    contract: &OnceLock<Option<(SchemaShape, Vec<String>)>>,
    tool: &str,
    operation: &str,
    resolver: &mut RepositoryRootResolver,
    arguments: &Value,
    cancellation: &Cancellation,
) -> Value {
    let Some((contract, fields)) = contract
        .get_or_init(|| {
            let tool = serde_json::from_str::<Value>(tool).ok()?;
            let fields = tool["inputSchema"]["properties"]
                .as_object()?
                .keys()
                .filter(|field| field.as_str() != "repositoryRoot")
                .cloned()
                .collect();
            Some((SchemaShape::from_schema(json!({
            "properties":{"inputSchema":tool["inputSchema"],"outputSchema":tool["outputSchema"]}
        })).ok()?, fields))
        })
        .as_ref()
    else {
        return internal_error();
    };
    if !input_within_public_budget(arguments)
        || contract
            .validate(arguments, "/properties/inputSchema")
            .is_err()
    {
        return invalid_arguments();
    }
    let Some(requested_root) = arguments["repositoryRoot"]
        .as_str()
        .filter(|root| Path::new(root).is_absolute())
    else {
        return invalid_arguments();
    };
    #[cfg(all(
        windows,
        any(
            feature = "windows-mcp-transition-authorization-proof",
            feature = "windows-mcp-deletion-authorization-proof"
        )
    ))]
    let _anchor = {
        let path = Path::new(requested_root);
        let Ok(anchor) = semctx_index_write::FirstIndexWorkspace::from_root(path) else {
            return error_result("UNSUPPORTED", "Operation is unsupported");
        };
        if !crate::anchored_local_read::windows::read_bounded(
            path,
            &[".semctx"],
            "config.json",
            1024 * 1024,
        )
        .is_ok_and(|config| config.is_some())
        {
            return error_result("UNSUPPORTED", "Operation is unsupported");
        }
        anchor
    };
    let root = match resolver.resolve(requested_root) {
        Ok(root) => root,
        Err(error) => return root_error(error),
    };
    let request = Value::Object(
        fields
            .iter()
            .filter_map(|field| {
                arguments
                    .get(field)
                    .map(|value| (field.clone(), value.clone()))
            })
            .collect(),
    );
    match bounded_report(
        operation,
        root,
        &request,
        PREFLIGHT_DEFAULT_MS,
        MCP_RESULT_MAX_BYTES,
        cancellation,
    ) {
        Ok(report) if report.is_null() => error_result("UNSUPPORTED", "Operation is unsupported"),
        Ok(report)
            if contract
                .validate(&report, "/properties/outputSchema")
                .is_ok() =>
        {
            ordinary_result(report)
        }
        Ok(_) => error_result(
            "INVALID_OUTPUT",
            "Tool output did not match its public contract",
        ),
        Err(error) if error.kind() == io::ErrorKind::FileTooLarge => response_too_large(),
        Err(_) => internal_error(),
    }
}

pub(super) fn timestamp(text: &str) -> Option<i128> {
    if !text.is_ascii()
        || text.as_bytes().get(10) != Some(&b'T')
        || text.get(17..19)?.parse::<u8>().ok()? >= 60
        || text.len() > 35
    {
        return None;
    }
    let parsed = OffsetDateTime::parse(text, &Rfc3339).ok()?;
    Some(parsed.unix_timestamp_nanos().div_euclid(1_000_000))
}

fn digest(text: &str) -> bool {
    text.strip_prefix("sha256:").is_some_and(|hash| {
        hash.len() == 64
            && hash
                .bytes()
                .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    })
}

fn ordinary(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 256
        && value.is_ascii()
        && !value.bytes().any(|byte| byte.is_ascii_control())
}

pub(super) fn keyset(value: &Value, fields: &[&str]) -> bool {
    value.as_object().is_some_and(|object| {
        object.len() == fields.len() && fields.iter().all(|field| object.contains_key(*field))
    })
}

pub(super) enum Assessment {
    Refused(Value),
    Admitted {
        freshness: Value,
        reasons: Vec<&'static str>,
        ids: Vec<String>,
        accepted: Vec<Value>,
        rejected: Vec<Value>,
    },
}

pub(super) fn assess(
    root: &Path,
    arguments: &Value,
    kind: &str,
    obligation: &str,
) -> Option<Assessment> {
    assess_observed(arguments, kind, obligation, || {
        if let Some(status) = unavailable_control_status(root) {
            Some(ControlAttestationSqlObservation {
                status,
                attestation_set_hash: None,
                attestation_index: None,
                evidence: Value::Null,
            })
        } else {
            observe_control_attestation_sql(root)
        }
    })
}

pub(super) fn assess_observed(
    arguments: &Value,
    kind: &str,
    obligation: &str,
    observe: impl FnOnce() -> Option<ControlAttestationSqlObservation>,
) -> Option<Assessment> {
    let planning_commit = arguments["planningCommit"]
        .as_str()
        .filter(|value| ordinary(value))?;
    let subject = arguments["subject"]
        .as_str()
        .filter(|value| ordinary(value))?;
    let evaluated = timestamp(arguments["evaluatedAt"].as_str()?)?;
    let requests = arguments["attestationRequests"].as_array()?;
    if requests.len() > 32 {
        return None;
    }
    let requests = requests
        .iter()
        .map(|request| {
            if !keyset(request, &["schemaVersion", "attestationRef"])
                || request["schemaVersion"] != 1
            {
                return None;
            }
            request["attestationRef"]
                .as_str()
                .filter(|value| ordinary(value))
        })
        .collect::<Option<BTreeSet<_>>>()?;

    let observed = observe()?;
    let status = &observed.status;
    let seal = super::control_explain::query_seal_with_attestations(
        &status["freshnessSeal"],
        observed.attestation_set_hash.as_deref(),
    )?;
    let freshness = json!({"verdict":status["verdict"],"reasons":status["reasons"],"seal":seal});
    let refusal = |reason| {
        json!({"schemaVersion":1,"kind":kind,"freshness":freshness,
        "terminalStatus":"refused","reasonCodes":[reason],"payload":null})
    };
    if status["canRunHighRiskControl"] != true {
        return Some(Assessment::Refused(refusal("INDEX_STALE")));
    }
    if status["verdict"] != "FRESH" {
        return None;
    }
    let commit = format!("git:{}", seal["indexedHeadCommit"].as_str()?);
    if planning_commit != commit {
        return Some(Assessment::Refused(refusal("PLANNING_COMMIT_MISMATCH")));
    }
    let entry = bound_static_singleton(&observed, obligation, &commit)?;
    let mut accepted = Vec::new();
    let mut rejected = Vec::new();
    for reference in requests {
        match entry.as_ref().filter(|entry| entry["id"] == reference) {
            Some(entry) => accepted.push(entry.clone()),
            None => rejected.push(json!({"schemaVersion":1,"attestationRef":reference,"reason":"ATTESTATION_UNBOUND"})),
        }
    }

    let (reasons, ids) = match accepted.first() {
        None => (vec!["proof_missing"], Vec::new()),
        Some(entry) if entry["subject"] != subject => (
            vec!["proof_commit_mismatch", "proof_subject_mismatch"],
            Vec::new(),
        ),
        Some(entry) => {
            let from = timestamp(entry["observedAt"].as_str()?)?;
            let to = timestamp(entry["expiresAt"].as_str()?)?;
            if (from..=to).contains(&evaluated) {
                (Vec::new(), vec![entry["id"].as_str()?])
            } else {
                (vec!["proof_stale"], Vec::new())
            }
        }
    };
    Some(Assessment::Admitted {
        freshness,
        reasons,
        ids: ids.into_iter().map(str::to_owned).collect(),
        accepted,
        rejected,
    })
}

pub(super) fn details(reasons: &[&str]) -> Vec<Value> {
    reasons
        .iter()
        .map(|reason| json!({"reason":reason,"message":reason.replace('_'," ")}))
        .collect()
}

pub(super) fn envelope(kind: &str, freshness: Value, payload: Value, rejected: bool) -> Value {
    let codes = if rejected {
        vec!["ATTESTATION_UNBOUND"]
    } else {
        vec![]
    };
    json!({"schemaVersion":1,"kind":kind,"freshness":freshness,
        "terminalStatus":"success","reasonCodes":codes,"payload":payload})
}

pub(super) fn bound_static_singleton(
    observed: &ControlAttestationSqlObservation,
    obligation: &str,
    commit: &str,
) -> Option<Option<Value>> {
    let candidate = canonical_singleton(observed, obligation)?;
    let Some(entry) = candidate else {
        return Some(None);
    };
    if entry["commit"] != commit {
        return Some(None);
    }
    let evidence = observed.evidence.as_array()?;
    Some(
        evidence
            .iter()
            .any(|evidence| {
                evidence["id"] == entry["references"][0]["uri"] && evidence["sourceKind"] == "code"
            })
            .then_some(entry),
    )
}

fn canonical_singleton(
    observation: &ControlAttestationSqlObservation,
    obligation: &str,
) -> Option<Option<Value>> {
    let (Some(raw), Some(set_hash)) = (
        &observation.attestation_index,
        &observation.attestation_set_hash,
    ) else {
        return Some(None);
    };
    if raw.len() > 65_536 {
        return None;
    }
    let index: Value = serde_json::from_str(raw).ok()?;
    if !keyset(&index, &["schemaVersion", "entries", "attestationSetHash"])
        || index["schemaVersion"] != 1
    {
        return None;
    }
    let entries = index["entries"].as_array()?;
    let [entry] = entries.as_slice() else {
        return None;
    };
    if !keyset(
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
        || entry["obligation"] != obligation
        || entry["epistemicStatus"] != "statically_observed"
        || ["id", "subject", "commit"]
            .iter()
            .any(|field| !entry[field].as_str().is_some_and(ordinary))
        || timestamp(entry["observedAt"].as_str()?)? > timestamp(entry["expiresAt"].as_str()?)?
    {
        return None;
    }
    let [reference] = entry["references"].as_array()?.as_slice() else {
        return None;
    };
    if !keyset(reference, &["kind", "uri", "nonLlm"])
        || reference["kind"] != "static_analysis"
        || !reference["uri"].as_str().is_some_and(ordinary)
        || reference["nonLlm"] != true
    {
        return None;
    }
    let claimed = entry["attestationDigest"].as_str()?.to_owned();
    let mut proof = entry.clone();
    proof.as_object_mut()?.shift_remove("attestationDigest");
    if !digest(&claimed) || semctx_canonical::digest_canonical(&proof).ok()? != claimed {
        return None;
    }
    let actual = semctx_canonical::digest_canonical(&json!([claimed])).ok()?;
    if actual != index["attestationSetHash"] || actual != *set_hash {
        return Some(None);
    }
    Some(Some(json!({
        "schemaVersion":1,"id":entry["id"],"obligation":entry["obligation"],"subject":entry["subject"],
        "epistemicStatus":entry["epistemicStatus"],
        "references":[{"kind":reference["kind"],"uri":reference["uri"],"nonLlm":true}],
        "commit":entry["commit"],"observedAt":entry["observedAt"],"expiresAt":entry["expiresAt"],
        "attestationDigest":claimed
    })))
}

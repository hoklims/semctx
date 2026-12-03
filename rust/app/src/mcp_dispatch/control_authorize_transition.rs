use crate::{
    index_read::{TransitionSqlObservation, observe_transition_sql},
    mcp_read_only::unavailable_control_status,
};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::Path;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

use super::schema_shape::SchemaShape;
use std::io;
use std::sync::OnceLock;

pub(super) const TOOL: &str = include_str!("control_authorize_transition_tool.json");

pub(super) fn call(
    resolver: &mut super::RepositoryRootResolver,
    arguments: &Value,
    cancellation: &super::Cancellation,
) -> Value {
    static CONTRACT: OnceLock<Option<(SchemaShape, Vec<String>)>> = OnceLock::new();
    let Some((contract, fields)) = CONTRACT
        .get_or_init(|| {
            let tool = serde_json::from_str::<Value>(TOOL).ok()?;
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
        return super::internal_error();
    };
    if !super::input_within_public_budget(arguments)
        || contract
            .validate(arguments, "/properties/inputSchema")
            .is_err()
    {
        return super::invalid_arguments();
    }
    let Some(requested_root) = arguments["repositoryRoot"]
        .as_str()
        .filter(|root| Path::new(root).is_absolute())
    else {
        return super::invalid_arguments();
    };
    let root = match resolver.resolve(requested_root) {
        Ok(root) => root,
        Err(error) => return super::root_error(error),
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
    match super::bounded_report(
        "preview_control_authorize_transition",
        root,
        &request,
        super::PREFLIGHT_DEFAULT_MS,
        super::MCP_RESULT_MAX_BYTES,
        cancellation,
    ) {
        Ok(report) if report.is_null() => {
            super::error_result("UNSUPPORTED", "Operation is unsupported")
        }
        Ok(report)
            if contract
                .validate(&report, "/properties/outputSchema")
                .is_ok() =>
        {
            super::ordinary_result(report)
        }
        Ok(_) => super::error_result(
            "INVALID_OUTPUT",
            "Tool output did not match its public contract",
        ),
        Err(error) if error.kind() == io::ErrorKind::FileTooLarge => super::response_too_large(),
        Err(_) => super::internal_error(),
    }
}

fn timestamp(text: &str) -> Option<i128> {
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

fn keyset(value: &Value, fields: &[&str]) -> bool {
    value.as_object().is_some_and(|object| {
        object.len() == fields.len() && fields.iter().all(|field| object.contains_key(*field))
    })
}

pub(crate) fn report(root: &Path, arguments: &Value) -> Option<Value> {
    if !keyset(
        arguments,
        &[
            "fromState",
            "toState",
            "risk",
            "subject",
            "planningCommit",
            "evaluatedAt",
            "proofObligations",
            "changesL4Invariant",
            "attestationRequests",
        ],
    ) {
        return None;
    }
    let planning_commit = arguments["planningCommit"]
        .as_str()
        .filter(|value| ordinary(value))?;
    let subject = arguments["subject"]
        .as_str()
        .filter(|value| ordinary(value))?;
    let evaluated = timestamp(arguments["evaluatedAt"].as_str()?)?;
    let requests = arguments["attestationRequests"].as_array()?;
    if arguments["fromState"] != "OBSERVED"
        || arguments["toState"] != "MODELED"
        || arguments["risk"] != "R0"
        || arguments["proofObligations"] != json!(["baseline_captured"])
        || arguments["changesL4Invariant"] != false
        || requests.len() > 32
    {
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

    let unavailable = unavailable_control_status(root);
    let observed = if unavailable.is_some() {
        None
    } else {
        Some(observe_transition_sql(root)?)
    };
    let (status, hash) = if let Some(observed) = &observed {
        (&observed.status, observed.attestation_set_hash.as_deref())
    } else {
        (unavailable.as_ref()?, None)
    };
    let seal =
        super::control_explain::query_seal_with_attestations(&status["freshnessSeal"], hash)?;
    let freshness = json!({"verdict":status["verdict"],"reasons":status["reasons"],"seal":seal});
    let refusal = |reason| {
        json!({"schemaVersion":1,"kind":"authorize_transition","freshness":freshness,
        "terminalStatus":"refused","reasonCodes":[reason],"payload":null})
    };
    if status["canRunHighRiskControl"] != true {
        return Some(refusal("INDEX_STALE"));
    }
    if status["verdict"] != "FRESH" {
        return None;
    }
    let commit = format!("git:{}", seal["indexedHeadCommit"].as_str()?);
    if planning_commit != commit {
        return Some(refusal("PLANNING_COMMIT_MISMATCH"));
    }
    let observed = observed.as_ref()?;
    let entry = canonical_singleton(observed)?;
    let mut accepted = Vec::new();
    let mut rejected = Vec::new();
    for reference in requests {
        match entry.as_ref().filter(|entry| entry["id"] == reference && entry["commit"] == commit) {
            Some(entry) if observed.evidence.as_array()?.iter().any(|evidence| {
                evidence["id"] == entry["references"][0]["uri"] && evidence["sourceKind"] == "code"
            }) => accepted.push(entry.clone()),
            _ => rejected.push(json!({"schemaVersion":1,"attestationRef":reference,"reason":"ATTESTATION_UNBOUND"})),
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
    let mut decision_reasons = reasons.clone();
    if !reasons.is_empty() && !decision_reasons.contains(&"proof_missing") {
        decision_reasons.push("proof_missing");
        decision_reasons.sort_unstable();
    }
    let details = decision_reasons
        .iter()
        .map(|reason| json!({"reason":reason,"message":reason.replace('_'," ")}))
        .collect::<Vec<_>>();
    let payload = json!({
        "schemaVersion":2,"decision":if reasons.is_empty() {"ALLOW"} else {"DENY"},
        "fromState":arguments["fromState"],"toState":arguments["toState"],"risk":arguments["risk"],
        "reasons":decision_reasons,
        "proofEvaluations":[{"obligation":"baseline_captured","satisfied":reasons.is_empty(),
            "acceptedAttestationIds":ids,"reasons":reasons}],
        "details":details,"acceptedAttestations":accepted,"advisoryRejectedAttestations":rejected
    });
    let codes = if rejected.is_empty() {
        vec![]
    } else {
        vec!["ATTESTATION_UNBOUND"]
    };
    Some(
        json!({"schemaVersion":1,"kind":"authorize_transition","freshness":freshness,
        "terminalStatus":"success","reasonCodes":codes,"payload":payload}),
    )
}

fn canonical_singleton(observation: &TransitionSqlObservation) -> Option<Option<Value>> {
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
        || entry["obligation"] != "baseline_captured"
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

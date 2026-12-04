use super::primitives::{
    hash, list, member, nonempty, nonempty_list, one, ordered_array, ordered_fields, strict,
};
use super::{check_seal, instant, replay};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

const MODALITIES: &[&str] = &[
    "FORMALLY_PROVED",
    "STATICALLY_VERIFIED",
    "TEST_OBSERVED",
    "RUNTIME_OBSERVED",
    "HUMAN_APPROVED",
    "ATTESTED",
    "APPROXIMATED",
    "UNKNOWN",
];
const VIOLATION: &[&str] = &[
    "POLICY_RULE_VIOLATED",
    "SCOPE_EXCEEDED",
    "EVIDENCE_CONTRADICTED",
    "REQUIRED_CLAIM_CONTRADICTED",
    "INVARIANT_VIOLATED",
];
const INSUFFICIENCY: &[&str] = &[
    "REQUIRED_EVIDENCE_MISSING",
    "REQUIRED_EVIDENCE_EXPIRED",
    "REQUIRED_EVIDENCE_UNBOUND",
    "REQUIRED_EVIDENCE_MODALITY_INSUFFICIENT",
    "REQUIRED_CLAIM_UNBOUND",
    "REQUIRED_CLAIM_INCONCLUSIVE",
    "PROVIDER_CAPABILITY_MISSING",
    "PROVIDER_CAPABILITY_DEGRADED",
    "PROVIDER_CAPABILITY_UNTRUSTED",
    "OPEN_UNKNOWN",
    "SOURCE_SEAL_STALE",
    "TRUST_ROOT_UNAVAILABLE",
    "CLOCK_UNAVAILABLE",
];

fn strict_v1(value: &Value, fields: &[&str]) -> bool {
    strict(value, fields, &[]) && one(&value["schemaVersion"])
}

fn window(value: &Value) -> bool {
    let (Some(observed), Some(expires)) =
        (value["observedAt"].as_str(), value["expiresAt"].as_str())
    else {
        return false;
    };
    instant::compare(observed, expires, 0).is_some_and(|order| order <= 0)
}

fn provider(value: &Value) -> bool {
    strict_v1(
        value,
        &[
            "schemaVersion",
            "providerId",
            "kind",
            "version",
            "digest",
            "status",
            "capabilities",
            "observedAt",
            "expiresAt",
            "trustRootId",
        ],
    ) && ["providerId", "kind", "version", "trustRootId"]
        .iter()
        .all(|key| nonempty(&value[key]))
        && hash(&value["digest"])
        && member(
            &value["status"],
            &["AVAILABLE", "DEGRADED", "UNAVAILABLE", "UNTRUSTED"],
        )
        && list(&value["capabilities"], nonempty)
        && ordered_fields(value, &["capabilities"])
        && window(value)
}

fn claim(value: &Value) -> bool {
    let subject = &value["subject"];
    let role_field = match subject["kind"].as_str() {
        Some("CHANGE_REQUIREMENT") => "requirementId",
        Some("HUMAN_APPROVAL") => "approverRole",
        Some("ASSERTION_AUTHENTICITY") => "producerId",
        _ => return false,
    };
    strict_v1(
        value,
        &[
            "schemaVersion",
            "claimId",
            "statement",
            "subject",
            "claimHash",
        ],
    ) && nonempty(&value["claimId"])
        && nonempty(&value["statement"])
        && strict(subject, &["kind", "changeId", role_field], &[])
        && nonempty(&subject["changeId"])
        && nonempty(&subject[role_field])
        && hash(&value["claimHash"])
        && check_seal(
            value,
            "claimHash",
            b"SEMCTX_CHANGE_AUTHORIZATION_CLAIM_V1\0",
        ) == Some(true)
}

fn qualified(value: &Value) -> bool {
    value
        .as_str()
        .and_then(|id| id.split_once(':'))
        .is_some_and(|(plane, id)| {
            matches!(plane, "repo" | "semantic")
                && !id.is_empty()
                && !id.contains(['\n', '\r', '\u{2028}', '\u{2029}'])
        })
}

fn artifact(value: &Value) -> bool {
    let digest = &value["digest"];
    strict_v1(value, &["schemaVersion", "kind", "locator", "digest"])
        && member(
            &value["kind"],
            &[
                "semantic_node",
                "observed_diff_hunk",
                "document_span",
                "test_result",
                "commit",
            ],
        )
        && nonempty(&value["locator"])
        && strict(digest, &["algorithm", "value"], &[])
        && digest["algorithm"] == "sha256"
        && digest["value"].as_str().is_some_and(|s| {
            s.len() == 64 && s.bytes().all(|b| matches!(b,b'0'..=b'9'|b'a'..=b'f'))
        })
}

fn artifact_key(value: &Value) -> (Vec<u16>, Vec<u16>, Vec<u16>) {
    let utf16 = |v: &Value| v.as_str().unwrap().encode_utf16().collect();
    (
        utf16(&value["kind"]),
        utf16(&value["locator"]),
        utf16(&value["digest"]["value"]),
    )
}

fn assertion(value: &Value) -> bool {
    let scope = &value["scope"];
    strict_v1(
        value,
        &[
            "schemaVersion",
            "assertionId",
            "claimHash",
            "conclusion",
            "modality",
            "producerId",
            "producerVersion",
            "sourceCommit",
            "sourceDiffHash",
            "methodName",
            "methodParameters",
            "scope",
            "observedAt",
            "expiresAt",
            "providerId",
            "artifacts",
            "dependsOnAssertionHashes",
            "contradicts",
            "assertionHash",
        ],
    ) && [
        "assertionId",
        "producerId",
        "producerVersion",
        "sourceCommit",
        "methodName",
        "providerId",
    ]
    .iter()
    .all(|key| nonempty(&value[key]))
        && ["claimHash", "sourceDiffHash", "assertionHash"]
            .iter()
            .all(|key| hash(&value[key]))
        && member(
            &value["conclusion"],
            &["SUPPORTS", "CONTRADICTS", "INCONCLUSIVE"],
        )
        && member(&value["modality"], MODALITIES)
        && value["methodParameters"].is_object()
        && strict_v1(scope, &["schemaVersion", "coordinateIds"])
        && nonempty_list(&scope["coordinateIds"], qualified)
        && ordered_fields(scope, &["coordinateIds"])
        && window(value)
        && list(&value["artifacts"], artifact)
        && value["artifacts"]
            .as_array()
            .unwrap()
            .windows(2)
            .all(|pair| artifact_key(&pair[0]) < artifact_key(&pair[1]))
        && ["dependsOnAssertionHashes", "contradicts"]
            .iter()
            .all(|key| list(&value[key], hash))
        && ordered_fields(value, &["dependsOnAssertionHashes", "contradicts"])
        && check_seal(
            value,
            "assertionHash",
            b"SEMCTX_CHANGE_AUTHORIZATION_EVIDENCE_V1\0",
        ) == Some(true)
}

fn evidence_bundle(value: &Value) -> bool {
    strict_v1(
        value,
        &[
            "schemaVersion",
            "bundleId",
            "ruleId",
            "assertionHashes",
            "bundleHash",
        ],
    ) && nonempty(&value["bundleId"])
        && nonempty(&value["ruleId"])
        && hash(&value["bundleHash"])
        && nonempty_list(&value["assertionHashes"], hash)
        && ordered_fields(value, &["assertionHashes"])
        && check_seal(
            value,
            "bundleHash",
            b"SEMCTX_CHANGE_AUTHORIZATION_EVIDENCE_BUNDLE_V1\0",
        ) == Some(true)
}

fn rank_reason(value: &Value) -> Option<usize> {
    ["POLICY_SATISFIED"]
        .iter()
        .chain(VIOLATION)
        .chain(INSUFFICIENCY)
        .position(|code| value == *code)
}

fn evaluation(value: &Value) -> bool {
    let reasons = &value["reasonCodes"];
    let contributions = &value["contributingAssertionHashes"];
    if !strict_v1(
        value,
        &[
            "schemaVersion",
            "ruleId",
            "outcome",
            "reasonCodes",
            "contributingAssertionHashes",
            "evaluationHash",
        ],
    ) || !nonempty(&value["ruleId"])
        || !hash(&value["evaluationHash"])
        || !list(contributions, hash)
        || !ordered_fields(value, &["contributingAssertionHashes"])
    {
        return false;
    }
    let Some(reasons) = reasons.as_array().filter(|items| !items.is_empty()) else {
        return false;
    };
    let Some(ranks) = reasons.iter().map(rank_reason).collect::<Option<Vec<_>>>() else {
        return false;
    };
    let has_contributions = !contributions.as_array().unwrap().is_empty();
    let class_ok = match value["outcome"].as_str() {
        Some("satisfied") => has_contributions && ranks == [0],
        Some("violated") => {
            !has_contributions && reasons.iter().all(|item| member(item, VIOLATION))
        }
        Some("insufficient") => {
            !has_contributions && reasons.iter().all(|item| member(item, INSUFFICIENCY))
        }
        _ => false,
    };
    class_ok
        && ranks.windows(2).all(|pair| pair[0] < pair[1])
        && check_seal(
            value,
            "evaluationHash",
            b"SEMCTX_CHANGE_AUTHORIZATION_POLICY_EVALUATION_V1\0",
        ) == Some(true)
}

fn unique(items: &[Value], key: &str) -> bool {
    items
        .iter()
        .map(|item| item[key].as_str().unwrap())
        .collect::<BTreeSet<_>>()
        .len()
        == items.len()
}

fn keyed<'a>(items: &'a [Value], key: &str) -> BTreeMap<&'a str, &'a Value> {
    items
        .iter()
        .map(|value| (value[key].as_str().unwrap(), value))
        .collect()
}

fn evaluation_links(capsule: &Value) -> bool {
    let rules = capsule["policyRules"].as_array().unwrap();
    let evaluations = capsule["policyEvaluations"].as_array().unwrap();
    let by_rule = keyed(evaluations, "ruleId");
    let bundles = keyed(capsule["evidenceBundles"].as_array().unwrap(), "ruleId");
    let assertions = keyed(capsule["assertions"].as_array().unwrap(), "assertionHash");
    if by_rule.len() != rules.len() || by_rule.len() != evaluations.len() {
        return false;
    }
    for rule in rules {
        let id = rule["ruleId"].as_str().unwrap();
        let Some(evaluation) = by_rule.get(id) else {
            return false;
        };
        let empty = [];
        let bundle = bundles
            .get(id)
            .and_then(|bundle| bundle["assertionHashes"].as_array())
            .map(Vec::as_slice)
            .unwrap_or(&empty);
        if evaluation["contributingAssertionHashes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|hash| {
                let Some(item) = assertions.get(hash.as_str().unwrap()) else {
                    return true;
                };
                !bundle.contains(hash)
                    || item["conclusion"] != "SUPPORTS"
                    || item["claimHash"] != rule["requiredClaimHash"]
                    || !rule["allowedModalities"]
                        .as_array()
                        .unwrap()
                        .contains(&item["modality"])
            })
        {
            return false;
        }
        if evaluation["outcome"] != "violated"
            && bundle.iter().any(|hash| {
                let item = assertions[hash.as_str().unwrap()];
                item["claimHash"] == rule["requiredClaimHash"]
                    && item["conclusion"] == "CONTRADICTS"
            })
        {
            return false;
        }
    }
    true
}

fn verdict_and_reasons(capsule: &Value) -> bool {
    let terminal = &capsule["basis"]["record"]["capsule"]["reconciliationTerminalStatus"];
    let mut rank = match terminal.as_str() {
        Some("REALIZED") => 2,
        Some("VIOLATED") => 0,
        Some("UNPROVEN") => 1,
        _ => return false,
    };
    let mut reasons = BTreeSet::new();
    if rank < 2 {
        reasons.insert(rank_reason(&Value::from("OPEN_UNKNOWN")).unwrap());
    }
    if rank == 0 {
        reasons.insert(rank_reason(&Value::from("INVARIANT_VIOLATED")).unwrap());
    }
    for evaluation in capsule["policyEvaluations"].as_array().unwrap() {
        let result = match evaluation["outcome"].as_str() {
            Some("satisfied") => 2,
            Some("violated") => 0,
            Some("insufficient") => 1,
            _ => return false,
        };
        rank = rank.min(result);
        if result < 2 {
            reasons.extend(
                evaluation["reasonCodes"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|code| rank_reason(code).unwrap()),
            );
        }
    }
    if reasons.is_empty() {
        reasons.insert(0);
    }
    capsule["verdict"] == ["DENY", "REQUIRE_EVIDENCE", "ALLOW"][rank]
        && capsule["reasonCodes"]
            .as_array()
            .unwrap()
            .iter()
            .map(rank_reason)
            .eq(reasons.into_iter().map(Some))
}

pub fn validated(capsule: &Value) -> bool {
    for (field, key, validate) in [
        ("providers", "providerId", provider as fn(&Value) -> bool),
        ("claims", "claimHash", claim),
        ("assertions", "assertionHash", assertion),
        ("evidenceBundles", "bundleHash", evidence_bundle),
        ("policyEvaluations", "evaluationHash", evaluation),
    ] {
        if !list(&capsule[field], validate) || !ordered_array(&capsule[field], Some(key)) {
            return false;
        }
    }
    [
        ("claims", "claimId"),
        ("assertions", "assertionId"),
        ("evidenceBundles", "bundleId"),
    ]
    .iter()
    .all(|(field, key)| unique(capsule[field].as_array().unwrap(), key))
        && replay::validate_edges(capsule).ok() == Some(true)
        && evaluation_links(capsule)
        && verdict_and_reasons(capsule)
}

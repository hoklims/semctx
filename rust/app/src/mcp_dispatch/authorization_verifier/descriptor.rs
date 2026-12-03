use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

const ROOTS_DOMAIN: &[u8] = b"SEMCTX_CHANGE_AUTHORIZATION_TRUST_ROOT_SET_V1\0";
const RULES_DOMAIN: &[u8] = b"SEMCTX_CHANGE_AUTHORIZATION_POLICY_RULE_SET_V1\0";
const DESCRIPTOR_DOMAIN: &[u8] = b"SEMCTX_CHANGE_AUTHORIZATION_AUTHORITY_DESCRIPTOR_V1\0";

pub fn validate<'a>(descriptor: &'a Value, rules: &Value) -> Option<&'a str> {
    let descriptor = strict_v1(
        descriptor,
        &[
            "policy",
            "policyRulesHash",
            "trustPolicy",
            "trustRootIds",
            "trustedRootSetHash",
            "descriptorDigest",
        ],
        &[],
    )?;
    let policy = strict_v1(
        &descriptor["policy"],
        &["policyId", "policyVersion", "policyUri"],
        &[],
    )?;
    let trust_policy = strict_v1(
        &descriptor["trustPolicy"],
        &["trustPolicyId", "trustPolicyVersion"],
        &[],
    )?;
    for (record, fields) in [
        (policy, &["policyId", "policyVersion", "policyUri"][..]),
        (trust_policy, &["trustPolicyId", "trustPolicyVersion"][..]),
    ] {
        for field in fields {
            nonempty(&record[*field])?;
        }
    }

    ordered_strings(&descriptor["trustRootIds"], |value| !value.is_empty())?;
    if domain_hash(ROOTS_DOMAIN, &descriptor["trustRootIds"])?
        != hash_text(&descriptor["trustedRootSetHash"])?
    {
        return None;
    }

    let rules_array = rules.as_array().filter(|rules| !rules.is_empty())?;
    let identifiers = rules_array
        .iter()
        .map(validate_rule)
        .collect::<Option<Vec<_>>>()?;
    if !ordered_unique(&identifiers)
        || domain_hash(RULES_DOMAIN, rules)? != hash_text(&descriptor["policyRulesHash"])?
    {
        return None;
    }

    let digest = hash_text(&descriptor["descriptorDigest"])?;
    let mut payload = descriptor.clone();
    payload.remove("descriptorDigest");
    (domain_hash(DESCRIPTOR_DOMAIN, &Value::Object(payload))? == digest).then_some(digest)
}

fn strict_v1<'a>(
    value: &'a Value,
    required: &[&str],
    optional: &[&str],
) -> Option<&'a Map<String, Value>> {
    let object = value.as_object()?;
    (object.get("schemaVersion").and_then(Value::as_f64) == Some(1.0)
        && required.iter().all(|key| object.contains_key(*key))
        && object.keys().all(|key| {
            key == "schemaVersion"
                || required.contains(&key.as_str())
                || optional.contains(&key.as_str())
        }))
    .then_some(object)
}

fn validate_rule(value: &Value) -> Option<&str> {
    let rule = strict_v1(
        value,
        &[
            "ruleId",
            "description",
            "requiredClaimHash",
            "allowedModalities",
        ],
        &["scopeCoordinateIds", "requiredCapability"],
    )?;
    nonempty(&rule["description"])?;
    hash_text(&rule["requiredClaimHash"])?;
    if ordered_strings(&rule["allowedModalities"], |modality| {
        matches!(
            modality,
            "FORMALLY_PROVED"
                | "STATICALLY_VERIFIED"
                | "TEST_OBSERVED"
                | "RUNTIME_OBSERVED"
                | "HUMAN_APPROVED"
                | "ATTESTED"
        )
    })?
    .is_empty()
    {
        return None;
    }
    if let Some(scope) = rule.get("scopeCoordinateIds")
        && ordered_strings(scope, coordinate)?.is_empty()
    {
        return None;
    }
    if let Some(capability) = rule.get("requiredCapability") {
        nonempty(capability)?;
    }
    nonempty(&rule["ruleId"])
}

fn coordinate(value: &str) -> bool {
    value
        .strip_prefix("repo:")
        .or_else(|| value.strip_prefix("semantic:"))
        .is_some_and(|id| !id.is_empty() && !id.contains(['\n', '\r', '\u{2028}', '\u{2029}']))
}

fn ordered_strings(value: &Value, accepts: impl Fn(&str) -> bool) -> Option<Vec<&str>> {
    let strings = value
        .as_array()?
        .iter()
        .map(|value| value.as_str().filter(|text| accepts(text)))
        .collect::<Option<Vec<_>>>()?;
    ordered_unique(&strings).then_some(strings)
}

fn ordered_unique(values: &[&str]) -> bool {
    values
        .windows(2)
        .all(|pair| pair[0].encode_utf16().lt(pair[1].encode_utf16()))
}

fn nonempty(value: &Value) -> Option<&str> {
    value.as_str().filter(|text| !text.is_empty())
}

fn hash_text(value: &Value) -> Option<&str> {
    let value = value.as_str()?;
    let hex = value.strip_prefix("sha256:")?;
    (hex.len() == 64
        && hex
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')))
    .then_some(value)
}

fn domain_hash(domain: &[u8], value: &Value) -> Option<String> {
    let bytes = serde_json_canonicalizer::to_vec(value).ok()?;
    let mut digest = Sha256::new();
    digest.update(domain);
    digest.update(bytes);
    Some(format!("sha256:{:x}", digest.finalize()))
}

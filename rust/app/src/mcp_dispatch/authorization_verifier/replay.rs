use super::rules;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
fn values(value: &Value) -> Result<&[Value], rules::Failure> {
    Ok(value
        .as_array()
        .ok_or("validated input must contain an array")?)
}

fn text(value: &Value) -> Result<&str, rules::Failure> {
    Ok(value
        .as_str()
        .ok_or("validated input must contain a string")?)
}

fn keys<'a>(items: &'a [Value], key: &str) -> Result<BTreeSet<&'a str>, rules::Failure> {
    items.iter().map(|item| text(&item[key])).collect()
}

pub(crate) fn validate_edges(input: &Value) -> Result<bool, rules::Failure> {
    let assertions = values(&input["assertions"])?;
    let hashes = keys(assertions, "assertionHash")?;
    if hashes.len() != assertions.len() {
        return Ok(false);
    }
    let claims = keys(values(&input["claims"])?, "claimHash")?;
    let providers = keys(values(&input["providers"])?, "providerId")?;
    let rules = keys(values(&input["policyRules"])?, "ruleId")?;
    let mut remaining = BTreeMap::new();
    let mut dependents = BTreeMap::<&str, Vec<&str>>::new();
    for assertion in assertions {
        let hash = text(&assertion["assertionHash"])?;
        let dependencies = values(&assertion["dependsOnAssertionHashes"])?;
        let contradictions = values(&assertion["contradicts"])?;
        if !claims.contains(text(&assertion["claimHash"])?)
            || !providers.contains(text(&assertion["providerId"])?)
            || dependencies.iter().chain(contradictions).any(|link| {
                link.as_str()
                    .is_none_or(|link| link == hash || !hashes.contains(link))
            })
        {
            return Ok(false);
        }
        remaining.insert(hash, dependencies.len());
        for dependency in dependencies {
            dependents.entry(text(dependency)?).or_default().push(hash);
        }
    }

    let mut ready: VecDeque<_> = remaining
        .iter()
        .filter(|(_, count)| **count == 0)
        .map(|(key, _)| *key)
        .collect();
    let mut visited = 0;
    while let Some(node) = ready.pop_front() {
        visited += 1;
        for dependent in dependents.get(node).into_iter().flatten() {
            let count = remaining.get_mut(dependent).unwrap();
            *count -= 1;
            if *count == 0 {
                ready.push_back(dependent);
            }
        }
    }

    let policy_linked = values(&input["policyRules"])?.iter().all(|rule| {
        rule["requiredClaimHash"]
            .as_str()
            .is_some_and(|id| claims.contains(id))
    });
    let bundles = values(&input["evidenceBundles"])?;
    let bundle_rule_ids = keys(bundles, "ruleId")?;
    let bundle_linked = bundle_rule_ids.len() == bundles.len()
        && bundle_rule_ids.is_subset(&rules)
        && bundles.iter().all(|bundle| {
            bundle["assertionHashes"].as_array().is_some_and(|links| {
                links
                    .iter()
                    .all(|link| link.as_str().is_some_and(|hash| hashes.contains(hash)))
            })
        });
    Ok(hashes.len() == assertions.len()
        && visited == assertions.len()
        && policy_linked
        && bundle_linked)
}

fn digest(domain: &[u8], data: &Value) -> Result<String, rules::Failure> {
    let mut hasher = Sha256::new();
    hasher.update(domain);
    hasher.update(serde_json_canonicalizer::to_vec(data)?);
    Ok(format!("sha256:{:x}", hasher.finalize()))
}

fn derive(input: &Value, evaluated_at: &Value) -> Result<Value, rules::Failure> {
    let mut raw = input.clone();
    raw["evaluatedAt"] = evaluated_at.clone();
    let parsed = serde_json::from_value(raw)?;
    Ok(serde_json::to_value(rules::derive(&parsed)?)?)
}

pub(crate) fn independently_replay(input: &Value) -> Result<Value, rules::Failure> {
    if !validate_edges(input)? {
        return Ok(json!({"admission":"unresolved_evidence_graph"}));
    }
    let mut roots = values(&input["trustRootIds"])?.to_vec();
    roots.sort_by(|left, right| {
        left.as_str()
            .unwrap_or_default()
            .encode_utf16()
            .cmp(right.as_str().unwrap_or_default().encode_utf16())
    });
    roots.dedup();
    let mut sorted_rules = values(&input["policyRules"])?.to_vec();
    sorted_rules.sort_by(|left, right| {
        left["ruleId"]
            .as_str()
            .unwrap_or_default()
            .encode_utf16()
            .cmp(right["ruleId"].as_str().unwrap_or_default().encode_utf16())
    });
    let mut authority = json!({
        "schemaVersion":1, "policy": input["policyDescriptor"],
        "policyRulesHash": digest(b"SEMCTX_CHANGE_AUTHORIZATION_POLICY_RULE_SET_V1\0", &json!(sorted_rules))?,
        "trustPolicy": input["trustPolicyDescriptor"], "trustRootIds": roots,
        "trustedRootSetHash": digest(b"SEMCTX_CHANGE_AUTHORIZATION_TRUST_ROOT_SET_V1\0", &json!(roots))?,
    });
    let descriptor = digest(
        b"SEMCTX_CHANGE_AUTHORIZATION_AUTHORITY_DESCRIPTOR_V1\0",
        &authority,
    )?;
    authority["descriptorDigest"] = json!(descriptor);
    let mut universe = json!({"schemaVersion":1,
        "assertionHashes": keys(values(&input["assertions"])?, "assertionHash")?,
        "bundleHashes": keys(values(&input["evidenceBundles"])?, "bundleHash")?,
    });
    universe["universeHash"] = json!(digest(
        b"SEMCTX_CHANGE_AUTHORIZATION_EVIDENCE_UNIVERSE_V1\0",
        &universe
    )?);
    let pin = match input["expectedDigest"].as_str() {
        None => "UNKNOWN",
        Some(pin) if pin == descriptor => "MATCHED",
        Some(_) => "MISMATCHED",
    };
    Ok(
        json!({"admission":"replayed", "authority":authority, "universe":universe, "pin":pin,
            "historical":derive(input,&input["historicalAt"])?, "current":derive(input,&input["verifiedAt"])?
        }),
    )
}

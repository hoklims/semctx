use super::primitives::{hash, list, member, nonempty, one, optional, ordered_fields, strict};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

const REQUIRED: &[&str] = &[
    "schemaVersion",
    "requirementId",
    "origin",
    "required",
    "evidenceId",
    "acceptedAttestationDigests",
    "planningCommit",
    "observedDiffHash",
    "semanticModelHash",
    "provenance",
    "result",
];
const OPTIONAL: &[&str] = &[
    "semanticEvidenceDigest",
    "attestationSetHash",
    "observationAnalysisHash",
];
const ORIGINS: &[&str] = &[
    "change_contract",
    "semantic_expectation",
    "repository_edit_expectation",
    "proof_obligation",
];
const PROVENANCE: &[&str] = &[
    "plane_b_authored",
    "plane_a_observed",
    "canonical_attestation",
];

fn satisfied(proof: &Value, capsule: &Value) -> bool {
    if !strict(proof, REQUIRED, OPTIONAL)
        || !one(&proof["schemaVersion"])
        || !nonempty(&proof["requirementId"])
        || !member(&proof["origin"], ORIGINS)
        || !proof["required"].is_boolean()
        || !nonempty(&proof["evidenceId"])
        || !nonempty(&proof["planningCommit"])
        || !hash(&proof["observedDiffHash"])
        || !hash(&proof["semanticModelHash"])
        || !hash(&proof["observationAnalysisHash"])
        || !optional(proof, "semanticEvidenceDigest", hash)
        || !optional(proof, "attestationSetHash", hash)
        || !list(&proof["acceptedAttestationDigests"], hash)
        || !list(&proof["provenance"], |source| member(source, PROVENANCE))
        || proof["result"] != "satisfied"
        || !ordered_fields(proof, &["acceptedAttestationDigests", "provenance"])
    {
        return false;
    }
    let attestations = !proof["acceptedAttestationDigests"]
        .as_array()
        .unwrap()
        .is_empty();
    let provenance = proof["provenance"].as_array().unwrap();
    let semantic_evidence = proof.get("semanticEvidenceDigest").is_some();
    let source = |kind| provenance.iter().any(|entry| entry == kind);
    attestations == source("canonical_attestation")
        && attestations == proof.get("attestationSetHash").is_some()
        && source("plane_b_authored")
        && (semantic_evidence || attestations)
        && (!semantic_evidence || source("plane_a_observed"))
        && proof["planningCommit"] == capsule["planningCommit"]
        && proof["observedDiffHash"] == capsule["observedWorkingDiffHash"]
        && proof["observationAnalysisHash"] == capsule["seals"]["observationAnalysisHash"]
}

fn sealed(capsule: &Value) -> Result<bool, String> {
    let Some(mut payload) = capsule.as_object().cloned() else {
        return Ok(false);
    };
    let Some(expected) = payload.remove("capsuleHash") else {
        return Ok(false);
    };
    let serialized = semctx_canonical::canonical_json(&Value::Object(payload))?;
    let mut digest = Sha256::new();
    digest.update(b"SEMCTX_CONTROL_HANDOFF_CAPSULE_V2\0");
    digest.update(serialized.as_bytes());
    Ok(expected == format!("sha256:{:x}", digest.finalize()))
}

pub fn covers_receipt(capsule: &Value) -> Result<bool, String> {
    let Some(proofs) = capsule["proofsObtained"].as_array() else {
        return Ok(false);
    };
    let Some(receipt) = capsule["progress"]["satisfiedEvidenceRequirementIds"].as_array() else {
        return Ok(false);
    };
    if capsule["executionAuthority"] != "none"
        || !sealed(capsule)?
        || !proofs.iter().all(|proof| satisfied(proof, capsule))
    {
        return Ok(false);
    }
    let keys: Vec<_> = proofs
        .iter()
        .map(|proof| {
            format!(
                "{}\0{}",
                proof["requirementId"].as_str().unwrap(),
                proof["origin"].as_str().unwrap()
            )
        })
        .collect();
    if !keys
        .windows(2)
        .all(|pair| pair[0].encode_utf16().lt(pair[1].encode_utf16()))
    {
        return Ok(false);
    }
    let satisfied_ids: BTreeSet<_> = proofs
        .iter()
        .map(|proof| proof["requirementId"].as_str().unwrap())
        .collect();
    Ok(receipt
        .iter()
        .all(|id| id.as_str().is_some_and(|id| satisfied_ids.contains(id))))
}

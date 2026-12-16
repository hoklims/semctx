//! Per-observation lookups over the already shape-checked sidecar.
//! Digests narrow the search only. Every match still compares scope and
//! producer in full, and multiple rows remain visible to cardinality checks.
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

type Rows<'a> = BTreeMap<&'a str, Vec<&'a Value>>;

pub(super) struct Lookup<'a> {
    results: Rows<'a>,
    batches: Rows<'a>,
    profiles: Rows<'a>,
    by_id: Rows<'a>,
}

fn scope_key(row: &Value) -> &str {
    row["scope"]["selectedPathSetDigest"]
        .as_str()
        .unwrap_or_default()
}

fn group<'a>(rows: &'a [Value], key: impl Fn(&'a Value) -> &'a str) -> Rows<'a> {
    let mut groups = Rows::new();
    for row in rows {
        groups.entry(key(row)).or_default().push(row);
    }
    groups
}

fn matching<'a, 'b>(rows: &'b Rows<'a>, entry: &'b Value) -> impl Iterator<Item = &'a Value> + 'b {
    let producer = &entry["selectedProducer"];
    rows.get(scope_key(entry))
        .into_iter()
        .flatten()
        .copied()
        .filter(move |row| {
            !producer.is_null() && row["scope"] == entry["scope"] && row["producer"] == *producer
        })
}

impl<'a> Lookup<'a> {
    pub(super) fn checked(sidecar: &'a Value) -> Option<Self> {
        let profiles = sidecar["capabilityProfiles"].as_array()?;
        let lookup = Self {
            results: group(sidecar["producerResults"].as_array()?, scope_key),
            batches: group(sidecar["factBatches"].as_array()?, scope_key),
            profiles: group(profiles, scope_key),
            by_id: group(profiles, |row| {
                row["profileId"].as_str().unwrap_or_default()
            }),
        };
        for entry in sidecar["discoveryLedger"].as_array()? {
            if entry["analysisOutcome"] != "analyzed" {
                continue;
            }
            let mut results = lookup.results(entry);
            let mut batches = lookup.batches(entry);
            let result = results.next()?;
            if result["status"] != "completed"
                || results.next().is_some()
                || batches.next()?["batchId"] != result["factBatchId"]
                || batches.next().is_some()
            {
                return None;
            }
        }
        Some(lookup)
    }

    pub(super) fn results<'b>(&'b self, entry: &'b Value) -> impl Iterator<Item = &'a Value> + 'b {
        matching(&self.results, entry)
    }

    pub(super) fn batches<'b>(&'b self, entry: &'b Value) -> impl Iterator<Item = &'a Value> + 'b {
        matching(&self.batches, entry)
    }

    pub(super) fn eligible(&self, entry: &Value) -> bool {
        let mut profiles = matching(&self.profiles, entry).peekable();
        profiles.peek().is_some() && profiles.all(|p| p["negativeEvidenceEligible"] == true)
    }

    pub(super) fn profiles_for(&self, batch: &Value, kind: &str) -> Vec<&'a Value> {
        // The original scan used membership, so a repeated reference counts
        // once but two actual profiles with the same ID must count twice.
        let ids = batch["capabilityProfileIds"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect::<BTreeSet<_>>();
        ids.into_iter()
            .filter_map(|id| self.by_id.get(id))
            .flatten()
            .copied()
            .filter(|profile| profile["factKind"] == kind)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_matching_digest_never_hides_a_scope_producer_or_cardinality_error() {
        let scope = json!({"selectedPathSetDigest":"same", "selectedPaths":["a.ts"]});
        let entry = json!({"scope":scope, "selectedProducer":"src", "analysisOutcome":"analyzed"});
        let result =
            json!({"scope":scope, "producer":"src", "status":"completed", "factBatchId":"b"});
        let batch = json!({"scope":scope, "producer":"src", "batchId":"b", "capabilityProfileIds":["p","p"]});
        let profile = json!({"scope":scope, "producer":"src", "factKind":"node", "profileId":"p", "negativeEvidenceEligible":true});
        let good = json!({"discoveryLedger":[entry],"producerResults":[result],
            "factBatches":[batch], "capabilityProfiles":[profile]});
        let lookup = Lookup::checked(&good).unwrap();
        assert!(lookup.eligible(&entry));
        assert_eq!(lookup.profiles_for(&batch, "node").len(), 1);
        for key in ["producerResults", "factBatches"] {
            let mut bad = good.clone();
            bad[key][0]["scope"]["selectedPaths"] = json!(["different.ts"]);
            assert!(Lookup::checked(&bad).is_none());
            bad[key][0]["producer"] = json!("other");
            bad[key].as_array_mut().unwrap().push(good[key][0].clone());
            assert!(Lookup::checked(&bad).is_some());
            bad[key][0]["scope"] = scope.clone();
            assert!(Lookup::checked(&bad).is_some());
            bad[key][0]["producer"] = json!("src");
            assert!(Lookup::checked(&bad).is_none());
        }
        let mut different = good.clone();
        different["factBatches"][0]["batchId"] = json!("foreign");
        assert!(Lookup::checked(&different).is_none());
        different = good.clone();
        different["producerResults"][0]["status"] = json!("failed");
        assert!(Lookup::checked(&different).is_none());
        let mut duplicate = good.clone();
        duplicate["capabilityProfiles"]
            .as_array_mut()
            .unwrap()
            .push(profile);
        duplicate["capabilityProfiles"][1]["negativeEvidenceEligible"] = json!(false);
        let lookup = Lookup::checked(&duplicate).unwrap();
        assert_eq!(lookup.profiles_for(&batch, "node").len(), 2);
        assert!(!lookup.eligible(&entry));
        duplicate["capabilityProfiles"][1]["scope"]["selectedPaths"] = json!(["other.ts"]);
        let lookup = Lookup::checked(&duplicate).unwrap();
        assert!(lookup.eligible(&entry));
        assert_eq!(lookup.profiles_for(&batch, "node").len(), 2);
    }
}

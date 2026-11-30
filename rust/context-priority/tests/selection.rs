use context_priority::{PriorityBatch, evaluate_pack_priority, select_pack_priority};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
struct SelectionInput {
    claims: Vec<Claim>,
    explanations: Vec<Explanation>,
}

#[derive(Deserialize)]
struct Claim {
    id: String,
    kind: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Explanation {
    target_id: String,
    eligible: bool,
    score: f64,
}

#[test]
fn replays_context_pack_claim_selection() {
    let cases = include_str!("fixtures/selection-cases.jsonl");
    let metadata: Value =
        serde_json::from_str(include_str!("fixtures/selection-recorded-from.json")).unwrap();
    assert_eq!(
        Some(cases.lines().count() as u64),
        metadata["cases"].as_u64()
    );
    for (index, line) in cases.lines().enumerate() {
        let case: Value = serde_json::from_str(line).unwrap();
        assert_eq!(case["fn"], "selectPackPriority");
        let value = serde_json::from_str::<Value>(case["args"][0].as_str().unwrap());
        if case["error_type"] == "SyntaxError" {
            assert!(value.is_err(), "case {}", index + 1);
            continue;
        }
        let input = serde_json::from_value::<SelectionInput>(value.unwrap());
        if case["error_type"] == "TypeError" {
            assert!(input.is_err(), "case {}", index + 1);
            continue;
        }
        let input = input.unwrap();
        let selection = select_pack_priority(
            input
                .claims
                .iter()
                .map(|claim| (claim.id.as_str(), claim.kind == "invariant")),
            input.explanations.iter().map(|explanation| {
                (
                    explanation.target_id.as_str(),
                    explanation.eligible,
                    explanation.score,
                )
            }),
        );
        assert_eq!(
            serde_json::to_string(&selection).unwrap(),
            serde_json::to_string(&case["ok"]).unwrap(),
            "case {}",
            index + 1,
        );
    }
}

#[test]
fn selects_an_eligible_ranked_invariant() {
    let batch: PriorityBatch = serde_json::from_value(json!({
        "claims": [{
            "id":"invariant:a",
            "kind":"invariant",
            "verificationStatus":"tested",
            "subjectNodeIds":["subject"],
            "authority":1,
            "freshness":1
        }],
        "nodes": [{"id":"subject","kind":"function","boundedContext":"a"}],
        "taskFrame":{"boundedContexts":["a"]},
        "policy":{"questionKind":"business_rule","preferredClaimKinds":["invariant"]},
        "entrypoints":["subject"],
        "reachable":[["subject",0]],
        "contradictedClaimIds":[]
    }))
    .unwrap();
    let (evaluations, selection) = evaluate_pack_priority(&batch).unwrap();
    assert!(evaluations[0].eligible);
    assert_eq!(selection.eligible_claims, vec![0]);
    assert_eq!(selection.hard_constraints, vec![0]);
    assert!(selection.authoritative_claims.is_empty());
    assert_eq!(selection.ordered_explanations, vec![0]);
}

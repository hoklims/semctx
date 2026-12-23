use semctx_index_publication::{SealError, SealInput, assemble_seal};
use serde_json::Value;

fn recorded_sql_input() -> Value {
    let record: Value = serde_json::from_str(
        include_str!("../fixtures/seals.jsonl")
            .lines()
            .next()
            .unwrap(),
    )
    .unwrap();
    serde_json::from_str(record["stdin"].as_str().unwrap()).unwrap()
}

#[test]
fn rejects_legacy_or_unbound_index_inputs() {
    let mut legacy: SealInput = serde_json::from_value(recorded_sql_input()).unwrap();
    legacy.indexed.schema_version = 1;
    assert_eq!(assemble_seal(&legacy), Err(SealError::UnsupportedEvidence));

    let mut unbound = recorded_sql_input();
    unbound["indexed"]
        .as_object_mut()
        .unwrap()
        .remove("planeAIndexSnapshotHash");
    assert!(serde_json::from_value::<SealInput>(unbound).is_err());
}

#[test]
fn rejects_malformed_digest_or_unsupported_head() {
    let mut unbound: SealInput = serde_json::from_value(recorded_sql_input()).unwrap();
    unbound.current.plane_a_index_snapshot_hash = "sha256:unknown".into();
    assert_eq!(assemble_seal(&unbound), Err(SealError::UnsupportedEvidence));

    let mut invalid: SealInput = serde_json::from_value(recorded_sql_input()).unwrap();
    invalid.current.head_commit = Some("not-a-commit".into());
    assert_eq!(assemble_seal(&invalid), Err(SealError::UnsupportedEvidence));
}

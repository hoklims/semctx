use semctx_canonical::canonical_json;
use semctx_index_publication::{SealInput, assemble_seal};
use serde::Deserialize;

#[derive(Deserialize)]
struct RecordedCase<'a> {
    name: &'a str,
    stdin: String,
    stdout: String,
}

#[test]
fn replays_seals_observed_by_bun_on_indexed_sql_repositories() {
    for case in include_str!("fixtures/seals.jsonl").lines() {
        let recorded: RecordedCase<'_> = serde_json::from_str(case).unwrap();
        let input: Option<SealInput> = serde_json::from_str(&recorded.stdin).unwrap();
        let actual = match input {
            Some(input) => canonical_json(&assemble_seal(&input).unwrap()).unwrap(),
            None => "unavailable".into(),
        };
        assert_eq!(format!("{actual}\n"), recorded.stdout, "{}", recorded.name);
    }
}

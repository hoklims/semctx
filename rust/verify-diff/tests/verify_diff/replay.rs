use semctx_co_change::{CoChange, CoChangedFile};
use semctx_verify_diff::verify_legacy_diff;
use serde_json::Value;

#[test]
fn matches_recorded_bun_reports() {
    for (input, expected) in [
        (
            include_str!("../fixtures/tracked-sql.stdin"),
            include_str!("../fixtures/tracked-sql.stdout"),
        ),
        (
            include_str!("../fixtures/empty-diff.stdin"),
            include_str!("../fixtures/empty-diff.stdout"),
        ),
        (
            include_str!("../fixtures/rule-backed-sql.stdin"),
            include_str!("../fixtures/rule-backed-sql.stdout"),
        ),
        (
            include_str!("../fixtures/two-tier-rule-report.stdin"),
            include_str!("../fixtures/two-tier-rule-report.stdout"),
        ),
    ] {
        let input: Value = serde_json::from_str(input).unwrap();
        let co_changes: Vec<_> = input["coChanges"]
            .as_array()
            .unwrap()
            .iter()
            .map(|change| CoChange {
                file: change["file"].as_str().unwrap().into(),
                co_changed: change["coChanged"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|other| CoChangedFile {
                        file: other["file"].as_str().unwrap().into(),
                        commits: other["commits"].as_u64().unwrap().try_into().unwrap(),
                    })
                    .collect(),
            })
            .collect();
        let report = verify_legacy_diff(
            input["patch"].as_str().unwrap().as_bytes(),
            &input["rows"],
            &input["config"],
            &co_changes,
        )
        .unwrap();
        assert_eq!(format!("{report}\n"), expected);
    }
}

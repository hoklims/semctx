use semctx_canonical::canonical_json;
use semctx_index_publication::{
    PublicationInput, SealError, SealInput, assemble_seal, prepare_publication,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::{fs, path::Path};

#[derive(Deserialize)]
struct RecordedCase<'a> {
    name: &'a str,
    stdin: String,
    stdout: String,
}

#[test]
fn replays_seals_observed_by_bun_on_indexed_sql_repositories() {
    for case in include_str!("../fixtures/seals.jsonl").lines() {
        let recorded: RecordedCase<'_> = serde_json::from_str(case).unwrap();
        let input: Option<SealInput> = serde_json::from_str(&recorded.stdin).unwrap();
        let actual = match input {
            Some(input) => canonical_json(&assemble_seal(&input).unwrap()).unwrap(),
            None => "unavailable".into(),
        };
        assert_eq!(format!("{actual}\n"), recorded.stdout, "{}", recorded.name);
    }
}

#[derive(Deserialize)]
struct RecordedWorkingDiff {
    name: String,
    input: WorkingDiffFixture,
    expected: Value,
}

#[derive(Deserialize)]
struct WorkingDiffFixture {
    status: String,
    patch: String,
    files: BTreeMap<String, String>,
}

#[test]
fn replays_working_diff_and_raw_hunk_bindings_observed_by_bun() {
    for line in include_str!("../fixtures/working-diff.jsonl").lines() {
        let RecordedWorkingDiff {
            name,
            input,
            expected,
        } = serde_json::from_str(line).unwrap();
        let root = tempfile::tempdir().unwrap();
        for directory in [".git", ".semctx"] {
            fs::create_dir(root.path().join(directory)).unwrap();
        }
        for (path, content) in &input.files {
            let parent = Path::new(path).parent().unwrap();
            fs::create_dir_all(root.path().join(parent)).unwrap();
            fs::write(root.path().join(path), content).unwrap();
        }
        let publication_input = || {
            let digest = format!("sha256:{}", "a".repeat(64));
            PublicationInput {
                captured_at: "2020-01-02T03:04:05.000Z".to_owned(),
                repository_identity: "repo:fixture".to_owned(),
                git_status: input.status.as_bytes().to_vec(),
                tracked_patch: input.patch.as_bytes().to_vec(),
                repository_graph_hash: digest.clone(),
                analysis_input_hash: digest.clone(),
                plane_a_index_snapshot_hash: digest,
                store_schema_version: 1,
                tool_version: "fixture".to_owned(),
                attestation_absent: true,
            }
        };
        let published = prepare_publication(root.path(), publication_input())
            .unwrap_or_else(|error| panic!("{name}: {error:?}"));
        let control: Value =
            serde_json::from_str(&published.metadata["control_index_snapshot_v1"]).unwrap();
        let hunks: Value =
            serde_json::from_str(&published.metadata["control_observed_hunks_v1"]).unwrap();
        let actual = json!({
            "headCommit": control["headCommit"],
            "workingDiffHash": control["workingDiffHash"],
            "hunkIndex": hunks,
        });
        assert_eq!(actual, expected, "{name}");
        assert_eq!(
            published.metadata["control_observed_hunks_v1"],
            serde_json::to_string(&expected["hunkIndex"]).unwrap(),
            "{name}"
        );
        assert_eq!(
            published.seal["workingDiffHash"], actual["workingDiffHash"],
            "{name}"
        );
        assert_eq!(
            control["observedHunkIndexHash"], actual["hunkIndex"]["indexHash"],
            "{name}"
        );

        let mut staged = publication_input();
        staged.git_status = input.status.replace("1 .M N...", "1 M. N...").into_bytes();
        assert!(
            matches!(
                prepare_publication(root.path(), staged),
                Err(SealError::UnsupportedEvidence)
            ),
            "{name}"
        );

        let changed_path = expected["hunkIndex"]["hunks"][0]["normalizedPath"]
            .as_str()
            .unwrap();
        fs::write(
            root.path().join(changed_path),
            "changed after observation\n",
        )
        .unwrap();
        assert!(
            matches!(
                prepare_publication(root.path(), publication_input()),
                Err(SealError::UnsupportedEvidence)
            ),
            "{name}"
        );
    }
}

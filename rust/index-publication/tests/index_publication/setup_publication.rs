use semctx_index_publication::{
    PublicationInput, SealError, prepare_publication, prepare_setup_publication,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

#[derive(Deserialize)]
struct RecordedSetup {
    files: BTreeMap<String, String>,
    cases: Vec<RecordedCase>,
}

#[derive(Deserialize)]
struct RecordedCase {
    name: String,
    input: GitObservations,
    expected: Value,
}

#[derive(Deserialize)]
struct GitObservations {
    status: String,
    patch: String,
}

fn observed_input(case: &RecordedCase) -> PublicationInput {
    let digest = format!("sha256:{}", "a".repeat(64));
    PublicationInput {
        captured_at: "2020-01-02T03:04:05.000Z".to_owned(),
        repository_identity: "repo:fixture".to_owned(),
        git_status: case.input.status.as_bytes().to_vec(),
        tracked_patch: case.input.patch.as_bytes().to_vec(),
        repository_graph_hash: digest.clone(),
        analysis_input_hash: digest.clone(),
        plane_a_index_snapshot_hash: digest,
        store_schema_version: 1,
        tool_version: "fixture".to_owned(),
        attestation_absent: true,
    }
}

#[test]
fn matches_the_initial_setup_diff_and_never_admits_it_as_an_ordinary_publication() {
    let observed: RecordedSetup =
        serde_json::from_str(include_str!("../fixtures/setup-publication.json")).unwrap();
    for case in observed.cases {
        let root = tempfile::tempdir().unwrap();
        for directory in [".git", ".semctx/working", ".semctx/semantic/changes"] {
            fs::create_dir_all(root.path().join(directory)).unwrap();
        }
        for (path, body) in &observed.files {
            assert!(Path::new(path).is_relative());
            fs::write(root.path().join(path), body).unwrap();
        }
        assert!(matches!(
            prepare_publication(root.path(), observed_input(&case)),
            Err(SealError::UnsupportedEvidence)
        ));
        let publication = prepare_setup_publication(root.path(), observed_input(&case))
            .unwrap_or_else(|error| panic!("{}: {error:?}", case.name));
        let control: Value =
            serde_json::from_str(&publication.metadata["control_index_snapshot_v1"]).unwrap();
        let hunks: Value =
            serde_json::from_str(&publication.metadata["control_observed_hunks_v1"]).unwrap();
        assert_eq!(
            json!({
                "headCommit": control["headCommit"],
                "workingDiffHash": control["workingDiffHash"],
                "hunkIndex": hunks,
            }),
            case.expected,
            "{}",
            case.name,
        );
        assert_eq!(
            publication.metadata["control_observed_hunks_v1"],
            serde_json::to_string(&case.expected["hunkIndex"]).unwrap(),
            "{}",
            case.name,
        );

        fs::write(
            root.path().join("unrelated.ts"),
            "export const unrelated = 1;\n",
        )
        .unwrap();
        let mut unrelated = observed_input(&case);
        unrelated.git_status.extend_from_slice(b"? unrelated.ts\0");
        assert!(matches!(
            prepare_setup_publication(root.path(), unrelated),
            Err(SealError::UnsupportedEvidence)
        ));

        fs::write(
            root.path().join(".semctx/semantic/goals.sem"),
            "# altered generated scaffold\n",
        )
        .unwrap();
        assert!(matches!(
            prepare_setup_publication(root.path(), observed_input(&case)),
            Err(SealError::UnsupportedEvidence)
        ));
    }
}

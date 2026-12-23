use std::fs;

use semctx_index_publication::{
    PublicationInput, SealError, canonical_repository_path, observe_empty_model,
    prepare_publication,
};

#[test]
fn seals_the_native_repository_path_in_control_and_freshness_metadata() {
    let root = tempfile::tempdir().unwrap();
    fs::create_dir(root.path().join(".git")).unwrap();
    fs::create_dir(root.path().join(".semctx")).unwrap();
    let canonical = canonical_repository_path(root.path()).unwrap();
    assert_eq!(
        canonical.canonicalize().unwrap(),
        root.path().canonicalize().unwrap()
    );
    let native = canonical.to_str().unwrap();
    assert!(!native.starts_with(r"\\?\"));

    let digest = format!("sha256:{}", "a".repeat(64));
    let publication = prepare_publication(
        root.path(),
        PublicationInput {
            captured_at: "2026-09-10T00:00:00.000Z".to_owned(),
            repository_identity: "repo:fixture".to_owned(),
            git_status: format!("# branch.oid {}\0# branch.head main\0", "b".repeat(40))
                .into_bytes(),
            repository_graph_hash: digest.clone(),
            analysis_input_hash: digest.clone(),
            tracked_patch: Vec::new(),
            plane_a_index_snapshot_hash: digest,
            store_schema_version: 1,
            tool_version: "fixture".to_owned(),
            attestation_absent: true,
        },
    )
    .unwrap();
    let control: serde_json::Value =
        serde_json::from_str(&publication.metadata["control_index_snapshot_v1"]).unwrap();
    let portable = native.replace('\\', "/");
    assert_eq!(control["repositoryRoot"], portable);
    assert_eq!(publication.seal["repositoryRoot"], portable);
    assert_eq!(publication.seal["indexedRepositoryRoot"], portable);
    assert!(canonical_repository_path(&root.path().join("missing")).is_err());
}

#[test]
fn accepts_absent_semantic_and_working_entries_only() {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join(".semctx");
    assert_eq!(
        observe_empty_model(root.path()),
        Err(SealError::UnsupportedEvidence)
    );
    fs::create_dir(&workspace).unwrap();
    assert!(observe_empty_model(root.path()).is_ok());
    fs::create_dir(workspace.join("semantic")).unwrap();
    assert_eq!(
        observe_empty_model(root.path()),
        Err(SealError::UnsupportedEvidence)
    );
    fs::remove_dir(workspace.join("semantic")).unwrap();
    fs::write(workspace.join("working"), "").unwrap();
    assert_eq!(
        observe_empty_model(root.path()),
        Err(SealError::UnsupportedEvidence)
    );
}

#[cfg(unix)]
#[test]
fn refuses_a_dangling_semantic_link() {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join(".semctx");
    fs::create_dir(&workspace).unwrap();
    std::os::unix::fs::symlink(root.path().join("missing"), workspace.join("semantic")).unwrap();
    assert_eq!(
        observe_empty_model(root.path()),
        Err(SealError::UnsupportedEvidence)
    );
}

#[test]
fn accepts_only_empty_committed_git_status() {
    use semctx_index_publication::observe_clean_status;
    let head = "b".repeat(40);
    let status = format!("# branch.oid {head}\0# branch.head main\0");
    assert_eq!(observe_clean_status(status.as_bytes()).unwrap(), head);
    let partial = format!("# branch.oid {head}\0");
    assert_eq!(
        observe_clean_status(partial.as_bytes()),
        Err(SealError::UnsupportedEvidence)
    );
    let remote = format!("{status}# branch.upstream origin/main\0# branch.ab +0 -0\0");
    assert_eq!(observe_clean_status(remote.as_bytes()).unwrap(), head);
    let dirty = format!("{status}? extra.sql\0");
    assert_eq!(
        observe_clean_status(dirty.as_bytes()),
        Err(SealError::UnsupportedEvidence)
    );
    let detached = format!("# branch.oid {head}\0# branch.head (detached)\0");
    assert_eq!(observe_clean_status(detached.as_bytes()).unwrap(), head);
    assert_eq!(
        observe_clean_status(b"# branch.oid (initial)\0# branch.head main\0"),
        Err(SealError::UnsupportedEvidence)
    );
    assert_eq!(
        observe_clean_status(b"# branch.head main\0"),
        Err(SealError::UnsupportedEvidence)
    );
    assert_eq!(
        observe_clean_status(&status.as_bytes()[..status.len() - 1]),
        Err(SealError::UnsupportedEvidence)
    );
}

#[test]
fn markdown_observation_rebinds_prior_bytes_to_the_git_blob() {
    use semctx_index_publication::{observe_markdown_publication_git, observe_publication_git};

    let root = tempfile::tempdir().unwrap();
    let path = "README.md";
    fs::write(root.path().join(path), "# Current docs\n").unwrap();
    let old = "1b48e07ff911b5099bbe8e991b7e18e39ae40f20";
    let new = "656331f7a3fcdd9aba02aa67fcd0438febc062aa";
    let status = format!(
        "# branch.oid {}\0# branch.head main\01 .M N... 100644 100644 100644 {old} {old} {path}\0",
        "b".repeat(40),
    );
    let patch = format!(
        "diff --git a/{path} b/{path}\nindex {old}..{new} 100644\n--- a/{path}\n+++ b/{path}\n@@ -1 +1 @@\n-# Prior docs\n+# Current docs\n"
    );
    let input = |read| {
        observe_markdown_publication_git(root.path(), status.as_bytes(), patch.as_bytes(), read)
    };
    assert!(matches!(
        observe_publication_git(root.path(), status.as_bytes(), patch.as_bytes()),
        Err(SealError::UnsupportedEvidence)
    ));
    assert!(matches!(
        input((|_, _| None) as fn(&str, &str) -> Option<Vec<u8>>),
        Err(SealError::UnsupportedEvidence)
    ));
    assert!(matches!(
        input(
            (|_, _| Some(b"# Different prior docs\n".to_vec()))
                as fn(&str, &str) -> Option<Vec<u8>>
        ),
        Err(SealError::UnsupportedEvidence)
    ));
    assert!(
        input(
            (|path, object| {
                assert_eq!(path, "README.md");
                assert_eq!(object, "1b48e07ff911b5099bbe8e991b7e18e39ae40f20");
                Some(b"# Prior docs\n".to_vec())
            }) as fn(&str, &str) -> Option<Vec<u8>>
        )
        .is_ok()
    );
}

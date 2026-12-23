use std::fs;
use std::io;
use std::process::Command;

#[test]
fn checks_simple_semantic_documents_without_bun() -> io::Result<()> {
    for (name, source, report, exit) in [
        (
            "goals.sem",
            &include_bytes!(
                "../../../app-cases/semantic-check-authored-goal.in/fixture-repo/.semctx/semantic/goals.sem"
            )[..],
            &include_bytes!("../../../app-cases/semantic-check-authored-goal.stdout")[..],
            0,
        ),
        (
            "broken.sem",
            &include_bytes!(
                "../../../app-cases/semantic-check-invalid-declaration.in/fixture-repo/.semctx/semantic/broken.sem"
            )[..],
            &include_bytes!("../../../app-cases/semantic-check-invalid-declaration.stdout")[..],
            1,
        ),
        (
            "fixture.sem",
            &include_bytes!(
                "../../../app-cases/semantic-check-native-crlf-warning.in/fixture-repo/.semctx/semantic/fixture.sem"
            )[..],
            &include_bytes!("../../../app-cases/semantic-check-native-crlf-warning.stdout")[..],
            0,
        ),
        (
            "fixture.sem",
            &include_bytes!(
                "../../../app-cases/semantic-check-native-mixed-diagnostics.in/fixture-repo/.semctx/semantic/fixture.sem"
            )[..],
            &include_bytes!("../../../app-cases/semantic-check-native-mixed-diagnostics.stdout")[..],
            1,
        ),
    ] {
        let root = tempfile::tempdir()?;
        let directory = root.path().join(".semctx/semantic");
        fs::create_dir_all(&directory)?;
        fs::write(directory.join(name), source)?;

        let output = Command::new(env!("CARGO_BIN_EXE_semctx"))
            .args(["semantic", "check", "--json"])
            .current_dir(root.path())
            .env("PATH", root.path())
            .output()?;
        assert_eq!(output.status.code(), Some(exit), "{output:?}");
        assert_eq!(output.stdout, report);
        assert!(output.stderr.is_empty());
        assert_eq!(fs::read(directory.join(name))?, source);
    }
    Ok(())
}

#[test]
fn reports_semantic_and_configuration_failures_without_effects() -> io::Result<()> {
    for (name, source, reason) in [
        ("semctx.db", "an index", None),
        (
            "semantic/goals.sem",
            "goal goal.one\n  requires: evidence.two\n",
            Some("DANGLING_SEMANTIC_REFERENCE"),
        ),
        (
            "semantic/goals.sem",
            "relation rel.example\n  broken\n",
            Some("SEMANTIC_DSL_INVALID"),
        ),
        (
            "working/active-change.sem",
            "a pointer",
            Some("ACTIVE_CHANGE_POINTER_INVALID"),
        ),
    ] {
        let root = tempfile::tempdir()?;
        let workspace = root.path().join(".semctx");
        let entry = workspace.join(name);
        fs::create_dir_all(workspace.join("semantic"))?;
        fs::create_dir_all(workspace.join("working"))?;
        fs::write(&entry, source)?;

        let output = Command::new(env!("CARGO_BIN_EXE_semctx"))
            .args(["semantic", "check", "--json", "--root", "."])
            .current_dir(root.path())
            .env("PATH", root.path())
            .output()?;
        if cfg!(all(feature = "native-only", any(unix, windows))) {
            assert_eq!(output.status.code(), Some(1), "{output:?}");
            if let Some(reason) = reason {
                assert!(output.stderr.is_empty(), "{output:?}");
                let report: serde_json::Value = serde_json::from_slice(&output.stdout)?;
                assert_eq!(report["ok"], false);
                assert!(
                    report["reasonCodes"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|code| code == reason),
                    "{report}"
                );
            } else {
                assert!(output.stdout.is_empty());
                assert!(String::from_utf8_lossy(&output.stderr).contains("CONFIG_NOT_FOUND"));
            }
        } else {
            assert_eq!(output.status.code(), Some(2), "{output:?}");
            assert!(output.stdout.is_empty());
        }
        assert_eq!(fs::read_to_string(entry)?, source);
    }
    Ok(())
}

#[test]
fn merges_goals_and_rejects_duplicate_ids_without_bun() -> io::Result<()> {
    assert_native_cases(&[
        ("semantic-check-native-several-documents", 0),
        ("semantic-check-native-duplicates-across-documents", 1),
        ("semantic-check-native-duplicates-in-one-document", 1),
        ("semantic-check-native-combined-diagnostics", 1),
    ])
}

#[test]
fn checks_authored_ids_and_references_without_bun() -> io::Result<()> {
    assert_native_cases(&[
        ("semantic-check-native-resolved-references", 0),
        ("semantic-check-native-dangling-references", 1),
        ("semantic-check-native-references-in-replaced-node", 1),
        ("semantic-check-native-invalid-identifiers", 1),
    ])
}

#[test]
fn checks_legacy_change_bindings_lists_and_refinement_diagnostics_without_bun() -> io::Result<()> {
    assert_native_cases(&[
        ("dsl-scan-valid-target", 0),
        ("dsl-scan-list-values", 0),
        ("dsl-scan-duplicate-target", 1),
        ("dsl-scan-invalid-revision", 1),
        ("dsl-scan-refinement-diagnostic", 1),
    ])
}

#[test]
fn checks_nested_declarations_and_absent_active_pointer_without_bun() -> io::Result<()> {
    for (reference, report, exit) in [
        (
            "goal.checkout",
            include_bytes!("../fixtures/semantic/nested-declarations.stdout").as_slice(),
            0,
        ),
        (
            "goal.unavailable",
            include_bytes!("../fixtures/semantic/nested-dangling-change.stdout").as_slice(),
            1,
        ),
    ] {
        let root = tempfile::tempdir()?;
        let semctx = root.path().join(".semctx");
        let fixtures = [
            (
                "semantic/goals.sem",
                "goal goal.checkout\n  statement: Keep checkout consistent\n".to_owned(),
            ),
            (
                "semantic/changes/change.checkout.sem",
                format!(
                    "change change.checkout\n  statement: Define wire shape\n  status: active\n  serves: {reference}\n"
                ),
            ),
            (
                "semantic/targets/checkout/r1.target.json",
                "{}\n".to_owned(),
            ),
            ("working/handoff.md", "Operator context\n".to_owned()),
        ];
        for (name, contents) in &fixtures {
            let path = semctx.join(name);
            fs::create_dir_all(path.parent().expect("fixture has a directory"))?;
            fs::write(path, contents)?;
        }
        let output = Command::new(env!("CARGO_BIN_EXE_semctx"))
            .args(["semantic", "check", "--json"])
            .current_dir(root.path())
            .env("PATH", root.path())
            .output()?;
        assert_eq!(output.status.code(), Some(exit), "{output:?}");
        assert_eq!(output.stdout, report);
        assert!(output.stderr.is_empty());
        for (name, contents) in &fixtures {
            assert_eq!(fs::read_to_string(semctx.join(name))?, *contents);
        }
        assert_eq!(fs::read_dir(semctx.join("working"))?.count(), 1);
    }
    Ok(())
}

fn assert_native_cases(cases: &[(&str, i32)]) -> io::Result<()> {
    let corpus = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../app-cases");
    for &(case, exit) in cases {
        let root = tempfile::tempdir()?;
        let destination = root.path().join(".semctx/semantic");
        fs::create_dir_all(&destination)?;
        let source = corpus.join(format!("{case}.in/fixture-repo/.semctx/semantic"));
        let mut files: Vec<_> = fs::read_dir(&source)?.collect::<io::Result<_>>()?;
        files.sort_by_key(|file| std::cmp::Reverse(file.file_name()));
        for file in &files {
            fs::copy(file.path(), destination.join(file.file_name()))?;
        }

        let output = Command::new(env!("CARGO_BIN_EXE_semctx"))
            .args(["semantic", "check", "--json"])
            .current_dir(root.path())
            .env("PATH", root.path())
            .output()?;
        assert_eq!(output.status.code(), Some(exit), "{case}: {output:?}");
        assert_eq!(
            output.stdout,
            fs::read(corpus.join(format!("{case}.stdout")))?
        );
        assert!(output.stderr.is_empty());
        for file in files {
            assert_eq!(
                fs::read(file.path())?,
                fs::read(destination.join(file.file_name()))?
            );
        }
        assert_eq!(
            fs::read_dir(&destination)?.count(),
            fs::read_dir(&source)?.count()
        );
        assert_eq!(fs::read_dir(root.path().join(".semctx"))?.count(), 1);
    }
    Ok(())
}

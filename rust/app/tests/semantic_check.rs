use std::fs;
use std::io;
use std::process::Command;

#[test]
fn checks_simple_semantic_documents_without_bun() -> io::Result<()> {
    for (name, source, report, exit) in [
        (
            "goals.sem",
            &include_bytes!(
                "../../app-cases/semantic-check-authored-goal.in/fixture-repo/.semctx/semantic/goals.sem"
            )[..],
            &include_bytes!("../../app-cases/semantic-check-authored-goal.stdout")[..],
            0,
        ),
        (
            "broken.sem",
            &include_bytes!(
                "../../app-cases/semantic-check-invalid-declaration.in/fixture-repo/.semctx/semantic/broken.sem"
            )[..],
            &include_bytes!("../../app-cases/semantic-check-invalid-declaration.stdout")[..],
            1,
        ),
        (
            "fixture.sem",
            &include_bytes!(
                "../../app-cases/semantic-check-native-crlf-warning.in/fixture-repo/.semctx/semantic/fixture.sem"
            )[..],
            &include_bytes!("../../app-cases/semantic-check-native-crlf-warning.stdout")[..],
            0,
        ),
        (
            "fixture.sem",
            &include_bytes!(
                "../../app-cases/semantic-check-native-mixed-diagnostics.in/fixture-repo/.semctx/semantic/fixture.sem"
            )[..],
            &include_bytes!("../../app-cases/semantic-check-native-mixed-diagnostics.stdout")[..],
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
fn leaves_indexed_and_model_dependent_checks_to_bun() -> io::Result<()> {
    for (name, source) in [
        ("semctx.db", "an index"),
        (
            "semantic/goals.sem",
            "goal goal.one\n  requires: evidence.two\n",
        ),
        ("semantic/goals.sem", "relation rel.example\n  broken\n"),
        ("working/active-change.sem", "a pointer"),
    ] {
        let root = tempfile::tempdir()?;
        let workspace = root.path().join(".semctx");
        let entry = workspace.join(name);
        fs::create_dir_all(workspace.join("semantic"))?;
        fs::create_dir_all(workspace.join("working"))?;
        fs::write(entry, source)?;

        let output = Command::new(env!("CARGO_BIN_EXE_semctx"))
            .args(["semantic", "check", "--json", "--root", "."])
            .current_dir(root.path())
            .env("PATH", root.path())
            .output()?;
        assert_eq!(output.status.code(), Some(127), "{output:?}");
        assert!(output.stdout.is_empty());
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

fn assert_native_cases(cases: &[(&str, i32)]) -> io::Result<()> {
    let corpus = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../app-cases");
    for &(case, exit) in cases {
        let root = tempfile::tempdir()?;
        let destination = root.path().join(".semctx/semantic");
        fs::create_dir_all(&destination)?;
        let source = corpus.join(format!("{case}.in/fixture-repo/.semctx/semantic"));
        let mut files: Vec<_> = fs::read_dir(source)?.collect::<io::Result<_>>()?;
        files.sort_by_key(|file| std::cmp::Reverse(file.file_name()));
        for file in files {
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
    }
    Ok(())
}

use std::fs;
use std::io;
use std::path::Path;
use std::process::{Command, Output};

use serde_json::{Value, json};

const MODEL: &str = "invariant inv:reservation\n  rule: Reservations are bounded\n  tag: critical\n  link: sym:reserve\n";

fn slice(root: &Path) -> io::Result<Output> {
    Command::new(env!("CARGO_BIN_EXE_semctx"))
        .args([
            "semantic",
            "slice",
            "--symbol",
            "sym:reserve",
            "--format",
            "json",
        ])
        .current_dir(root)
        .env("PATH", root)
        .output()
}

#[test]
fn renders_explicit_authored_scope_without_bun() -> io::Result<()> {
    let root = tempfile::tempdir()?;
    let directory = root.path().join(".semctx/semantic");
    fs::create_dir_all(&directory)?;
    let source = directory.join("invariants.sem");
    fs::write(&source, MODEL)?;

    let result = slice(root.path())?;
    assert!(result.status.success(), "{result:?}");
    assert!(result.stderr.is_empty());
    let invariant = json!({
        "id":"inv:reservation",
        "kind":"invariant",
        "statement":"Reservations are bounded",
        "status":"declared",
        "provenance":"author",
        "sourceRefs":[{"file":".semctx/semantic/invariants.sem","line":1}],
        "repositoryLinks":[{"kind":"symbol","ref":"sym:reserve"}],
        "relations":[],
        "tags":["critical"]
    });
    let expected = json!({
        "scope":{"symbolRef":"sym:reserve","maxNodes":60},
        "truncated":false,
        "intentions":[],
        "invariants":[invariant],
        "decisions":[],
        "assumptions":[],
        "changes":[],
        "linkedRepository":[{"kind":"symbol","ref":"sym:reserve"}],
        "evidence":[],
        "openUnknowns":[],
        "safetyConstraints":[invariant],
        "nextProofs":[]
    });
    assert_eq!(serde_json::from_slice::<Value>(&result.stdout)?, expected);
    assert_eq!(fs::read_to_string(source)?, MODEL);
    Ok(())
}

#[cfg(unix)]
#[test]
fn refuses_a_linked_semantic_ancestor_without_reading_the_target() -> io::Result<()> {
    use std::os::unix::fs::symlink;

    let root = tempfile::tempdir()?;
    let outside = tempfile::tempdir()?;
    let document = outside.path().join("semantic/invariants.sem");
    fs::create_dir_all(document.parent().unwrap())?;
    fs::write(&document, MODEL)?;
    symlink(outside.path(), root.path().join(".semctx"))?;

    let result = slice(root.path())?;
    assert!(!result.status.success(), "{result:?}");
    assert!(result.stdout.is_empty());
    assert_eq!(fs::read_to_string(document)?, MODEL);
    Ok(())
}

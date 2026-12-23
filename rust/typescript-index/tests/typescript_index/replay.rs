use std::io::Write;
use std::process::{Command, Output, Stdio};

fn project(input: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_semctx-typescript-index"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start Rust TypeScript projection");
    child
        .stdin
        .take()
        .expect("piped stdin")
        .write_all(input.as_bytes())
        .expect("send captured native batch");
    child.wait_with_output().expect("projection output")
}

#[test]
fn matches_index_rows_recorded_from_the_bun_reference() {
    for (name, input, expected) in [
        (
            "aliased re-export",
            include_str!("../fixtures/aliased-reexport.stdin"),
            include_str!("../fixtures/aliased-reexport.stdout"),
        ),
        (
            "exported types",
            include_str!("../fixtures/exported-types.stdin"),
            include_str!("../fixtures/exported-types.stdout"),
        ),
        (
            "test coverage",
            include_str!("../fixtures/test-coverage.stdin"),
            include_str!("../fixtures/test-coverage.stdout"),
        ),
        (
            "star chain",
            include_str!("../fixtures/star-chain.stdin"),
            include_str!("../fixtures/star-chain.stdout"),
        ),
        (
            "namespace import",
            include_str!("../fixtures/namespace-import.stdin"),
            include_str!("../fixtures/namespace-import.stdout"),
        ),
        (
            "repeated calls",
            include_str!("../fixtures/repeated-calls.stdin"),
            include_str!("../fixtures/repeated-calls.stdout"),
        ),
        (
            "legacy excluded files",
            include_str!("../fixtures/excluded-legacy.stdin"),
            include_str!("../fixtures/excluded-legacy.stdout"),
        ),
        (
            "qualification fixture",
            include_str!("../fixtures/qualification-fixture.stdin"),
            include_str!("../fixtures/qualification-fixture.stdout"),
        ),
    ] {
        let output = project(input);
        assert!(output.status.success(), "{name}: {:?}", output.stderr);
        assert!(output.stderr.is_empty(), "{name}: {:?}", output.stderr);
        assert_eq!(String::from_utf8_lossy(&output.stdout), expected, "{name}");
    }
}

#[test]
fn an_unsupported_marker_yields_no_candidate_rows() {
    let output = project(include_str!("../fixtures/unsupported-marker.stdin"));
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8_lossy(&output.stderr).contains("unsupported node kind invariant"));
}

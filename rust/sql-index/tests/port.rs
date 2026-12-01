use serde::Deserialize;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::Command;

#[derive(Deserialize)]
struct Input {
    name: String,
    #[serde(default)]
    files: BTreeMap<String, String>,
    #[serde(default)]
    remove: Vec<String>,
}

fn fixture_stream(input: &Input, extension: &str) -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(format!("{}.{extension}", input.name));
    match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => panic!("cannot read {} {extension}: {error}", input.name),
    }
}

#[test]
fn replays_recorded_legacy_sql_facts() -> Result<(), Box<dyn std::error::Error>> {
    for case in include_str!("fixtures/inputs.jsonl").lines() {
        let input: Input = serde_json::from_str(case)?;
        let temporary = tempfile::tempdir()?;
        let root = temporary.path().join("fixture");
        let migrations = root.join("migrations");
        fs::create_dir_all(&migrations)?;
        fs::write(
            migrations.join("001.sql"),
            include_bytes!("fixtures/001.sql"),
        )?;
        for (path, contents) in &input.files {
            let path = temporary.path().join(path);
            fs::create_dir_all(path.parent().expect("fixture file has parent"))?;
            fs::write(path, contents)?;
        }
        for path in &input.remove {
            fs::remove_file(temporary.path().join(path))?;
        }
        let result = Command::new(env!("CARGO_BIN_EXE_semctx-sql-index"))
            .arg("facts")
            .arg(&root)
            .output()?;
        let expected = if input.name == "invariant-identity-conflict" {
            1
        } else {
            0
        };
        assert_eq!(result.status.code(), Some(expected), "{}", input.name);
        assert_eq!(
            result.stdout,
            fixture_stream(&input, "stdout"),
            "{}",
            input.name
        );
        assert_eq!(
            result.stderr,
            fixture_stream(&input, "stderr"),
            "{}",
            input.name
        );
    }
    Ok(())
}

#[test]
fn real_cli_reads_rust_written_sql_index() -> Result<(), Box<dyn std::error::Error>> {
    let package_root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let checkout = package_root
        .ancestors()
        .nth(2)
        .expect("crate is under rust/");
    let output = Command::new("bun")
        .arg(package_root.join("tests/cli-witness.ts"))
        .arg(checkout)
        .arg(env!("CARGO_BIN_EXE_semctx-sql-index"))
        .output()?;
    assert!(
        output.status.success(),
        "SQL index oracle failed:\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(())
}

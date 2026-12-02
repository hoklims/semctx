use serde_json::{Value, json};
use std::fs;
use std::io;
use std::path::Path;
use std::process::Command;

fn assert_refusal(root: &Path, args: &[&str], stderr: &str, details: Value) -> io::Result<()> {
    let output = Command::new(env!("CARGO_BIN_EXE_semctx"))
        .args(args)
        .arg("--root")
        .arg(root)
        .current_dir(root)
        .env("PATH", root)
        .output()?;
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert_eq!(output.stderr, stderr.as_bytes());
    assert_eq!(output.stdout, format!("{details:#}\n").as_bytes());
    Ok(())
}

#[test]
fn verify_reports_the_absent_database_before_parsing_configuration() -> io::Result<()> {
    let fixture = tempfile::tempdir()?;
    let root = fixture.path();
    let workspace = root.join(".semctx");
    fs::create_dir(&workspace)?;
    let config = workspace.join("config.json");
    let bytes = b"{ invalid json";
    fs::write(&config, bytes)?;

    for arguments in [
        &["verify", "diff", "--json"][..],
        &["verify", "diff", "--format", "text", "--strict"],
        &["verify", "diff", "--format", "github", "--fail-on", "none"],
    ] {
        assert_refusal(
            root,
            arguments,
            &format!(
                "ERROR [REPO_NOT_INDEXED] repository index is absent at {}; run MCP semctx_setup (confirm:true) or 'semctx setup' first\n",
                root.display()
            ),
            json!({"root": root}),
        )?;
    }
    assert_eq!(fs::read(config)?, bytes);
    assert_eq!(workspace.read_dir()?.count(), 1);
    Ok(())
}

#[test]
fn index_reports_invalid_json_without_writing_the_workspace() -> io::Result<()> {
    let fixture = tempfile::tempdir()?;
    let root = fixture.path();
    let workspace = root.join(".semctx");
    fs::create_dir(&workspace)?;
    let config = workspace.join("config.json");
    let state = workspace.join("verification-state.json");
    fs::write(&state, b"preserve baseline")?;
    for (bytes, message) in [
        ("{ invalid json", "Expected '}'"),
        ("\t{ newScopedProperty: true}", "Expected '}'"),
        (" \n\t", "Unexpected EOF"),
    ] {
        fs::write(&config, bytes)?;
        assert_refusal(
            root,
            &["index"],
            "ERROR [CONFIG_INVALID] config.json is not valid JSON\n",
            json!({"path":config,"cause":format!("SyntaxError: JSON Parse error: {message}")}),
        )?;
        assert_eq!(fs::read(&config)?, bytes.as_bytes());
        assert_eq!(fs::read(&state)?, b"preserve baseline");
        assert_eq!(workspace.read_dir()?.count(), 2);
    }
    Ok(())
}

#[test]
fn invalid_entry_type_takes_precedence_over_refusal_for_missing_or_malformed_data() -> io::Result<()>
{
    let fixture = tempfile::tempdir()?;
    let root = fixture.path();
    let workspace = root.join(".semctx");
    fs::create_dir(&workspace)?;
    let config = workspace.join("config.json");
    fs::write(&config, "{ invalid json")?;
    let database = workspace.join("semctx.db");
    fs::create_dir(&database)?;
    let expected = json!({"path":database,"expected":"file"});
    let error = "ERROR [CONFIG_INVALID] workspace entry must be a file\n";

    assert_refusal(root, &["verify", "diff", "--json"], error, expected.clone())?;
    assert_refusal(root, &["index", "--json"], error, expected)?;
    assert_eq!(fs::read(config)?, b"{ invalid json");
    assert!(database.is_dir());
    assert_eq!(workspace.read_dir()?.count(), 2);
    Ok(())
}

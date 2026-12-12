#![cfg(all(unix, feature = "native-only"))]

use std::fs;
use std::io;
use std::os::unix::fs::symlink;
use std::path::Path;
use std::process::{Command, Output};

use serde_json::{Value, json};

fn feedback(root: &Path, args: &[&str]) -> io::Result<Output> {
    Command::new(env!("CARGO_BIN_EXE_semctx"))
        .arg("feedback")
        .args(args)
        .current_dir(root)
        .env("PATH", root)
        .env("NO_COLOR", "1")
        .output()
}

fn record(index: u64) -> Value {
    let report = json!({"schemaVersion":1,"contentDigest":format!("sha256:{}","a".repeat(64))});
    let finding =
        json!({"index":index,"rule":"fixture","digest":format!("sha256:{}","b".repeat(64))});
    let source = json!({"base":null,"head":"fictitious","range":null});
    let identity = semctx_canonical::digest_canonical(
        &json!({"report":report,"finding":finding,"source":source}),
    )
    .unwrap();
    json!({
        "schemaVersion":1,"recordId":identity.replace("sha256:","fb:"),
        "report":report,"finding":finding,"source":source,"outcome":"useful",
        "note":"Fictitious note", "recordedAt":"2026-04-04T07:15:00.123900Z","updatedAt":"2026-04-04T07:15:00.123400Z",
    })
}

#[test]
fn feedback_reader_validates_the_complete_store_and_never_touches_files() -> io::Result<()> {
    let temporary = tempfile::tempdir()?;
    let root = temporary.path().canonicalize()?;
    let absent = feedback(&root, &["list", "--json"])?;
    assert!(absent.status.success());
    assert_eq!(absent.stdout, b"{\n  \"records\": []\n}\n");
    assert_eq!(fs::read_dir(&root)?.count(), 0);
    let workspace = root.join(".semctx/feedback");
    fs::create_dir_all(&workspace)?;
    let file = workspace.join("records.json");
    let lock = workspace.join("records.json.lock");
    fs::write(&lock, b"fake owner")?;
    let first = record(1);
    let second = record(2);
    let mut store = json!({"schemaVersion":1,"records":[first,second]});
    let valid = serde_json::to_vec(&store)?;
    fs::write(&file, &valid)?;
    let id = first["recordId"].as_str().unwrap();
    let shown = feedback(&root, &["show", id, "--json"])?;
    assert!(shown.status.success(), "{shown:?}");
    assert_eq!(
        serde_json::from_slice::<Value>(&shown.stdout)?,
        json!({"record":first})
    );
    assert_eq!(fs::read(&file)?, valid);

    store["records"][1]["finding"]["rule"] = json!("FAKE_PRIVATE_CORRUPT_FIELD");
    let invalid = serde_json::to_vec(&store)?;
    fs::write(&file, &invalid)?;
    let text = feedback(&root, &["list"])?;
    assert_eq!(text.status.code(), Some(1), "{text:?}");
    assert!(text.stdout.is_empty(), "{text:?}");
    assert!(
        String::from_utf8_lossy(&text.stderr)
            .starts_with("ERROR [STORE_ERROR] feedback store is malformed at ")
    );
    let listed = feedback(&root, &["list", "--json"])?;
    assert_eq!(listed.status.code(), Some(1), "{listed:?}");
    assert_eq!(
        serde_json::from_slice::<Value>(&listed.stdout)?,
        json!({"path": &file})
    );
    let refused = feedback(&root, &["show", id, "--json"])?;
    assert_eq!(refused.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.starts_with("ERROR [STORE_ERROR] feedback store is malformed at "));
    assert!(!stderr.contains("FAKE_PRIVATE_CORRUPT_FIELD"));
    assert!(!String::from_utf8_lossy(&refused.stdout).contains("FAKE_PRIVATE_CORRUPT_FIELD"));
    assert_eq!(fs::read(&file)?, invalid);
    assert_eq!(fs::read(lock)?, b"fake owner");
    Ok(())
}

#[test]
fn feedback_reader_refuses_a_link_to_another_store_without_exposing_its_contents() -> io::Result<()>
{
    let root = tempfile::tempdir()?;
    let outside = tempfile::tempdir()?;
    let workspace = root.path().join(".semctx");
    fs::create_dir(&workspace)?;
    let path = outside.path().join("records.json");
    let source = serde_json::to_vec(&json!({"schemaVersion":1,"records":[record(1)]}))?;
    fs::write(&path, &source)?;
    symlink(outside.path(), workspace.join("feedback"))?;
    let refused = feedback(root.path(), &["list", "--json"])?;
    assert_eq!(refused.status.code(), Some(1));
    assert_eq!(
        refused.stderr,
        b"ERROR [STORE_ERROR] feedback directory must not be a symlink\n"
    );
    assert!(!String::from_utf8_lossy(&refused.stdout).contains("Fictitious note"));
    assert_eq!(fs::read(path)?, source);
    Ok(())
}

#[test]
fn feedback_remove_refuses_unmatched_and_corrupt_before_the_lock() -> io::Result<()> {
    let temporary = tempfile::tempdir()?;
    let root = temporary.path().canonicalize()?;
    let directory = root.join(".semctx/feedback");
    fs::create_dir_all(&directory)?;
    let records_path = directory.join("records.json");
    let lock_path = directory.join("records.json.lock");
    let store = json!({"schemaVersion":1,"records":[record(1)]});
    let valid = serde_json::to_vec(&store)?;
    fs::write(&records_path, &valid)?;
    symlink(directory.join("nonexistent"), &lock_path)?;

    let result = feedback(&root, &["remove", "absent", "--json"])?;
    assert_eq!(result.status.code(), Some(1));
    assert_eq!(
        result.stderr,
        b"ERROR [INVALID_TASK_INPUT] feedback record was not found\n"
    );
    assert!(result.stdout.is_empty());
    assert_eq!(fs::read(&records_path)?, valid);

    let id = store["records"][0]["recordId"].as_str().unwrap();
    let result = feedback(&root, &["remove", id, "--json"])?;
    assert_eq!(result.status.code(), Some(2));
    assert!(result.stdout.is_empty());
    assert_eq!(fs::read(&records_path)?, valid);
    assert_eq!(fs::read_link(&lock_path)?, directory.join("nonexistent"));

    let invalid = b"{FAKE_PRIVATE_CORRUPT";
    fs::write(&records_path, invalid)?;
    let result = feedback(&root, &["remove", "absent", "--json"])?;
    assert_eq!(result.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&result.stderr)
            .starts_with("ERROR [STORE_ERROR] feedback store is malformed")
    );
    assert!(!String::from_utf8_lossy(&result.stderr).contains("FAKE_PRIVATE_CORRUPT"));
    assert_eq!(fs::read(&records_path)?, invalid);
    assert_eq!(fs::read_link(lock_path)?, directory.join("nonexistent"));
    Ok(())
}

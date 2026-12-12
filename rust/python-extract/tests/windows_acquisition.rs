#![cfg(windows)]

use semctx_python_extract::python_sidecar;
use serde_json::Value;
use std::io;
use std::path::Path;
use std::process::Command;

const CONFIG: &str = r#"{"version":2,"selectionMode":"globs-v1","languages":{"python":"on"},"include":["**/*.py"],"exclude":[],"docsDirs":[],"migrationsDirs":[],"testGlobs":[],"semanticProvider":"none","blockingRules":[]}"#;

fn repository(root: &Path) -> io::Result<()> {
    std::fs::create_dir_all(root.join(".git"))?;
    std::fs::create_dir(root.join(".semctx"))?;
    std::fs::write(root.join(".semctx/config.json"), CONFIG)?;
    std::fs::create_dir(root.join("src"))?;
    std::fs::write(
        root.join("src/service.py"),
        "def service():\r\n    return 1\r\n",
    )
}

fn make_junction(path: &Path, target: &Path) -> io::Result<()> {
    let output = Command::new("cmd")
        .args(["/d", "/c", "mklink", "/J"])
        .arg(path)
        .arg(target)
        .output()?;
    if output.status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "creating fixture junction: {} {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )))
    }
}

#[test]
fn captures_ordinary_local_python_sources_and_paths() -> Result<(), Box<dyn std::error::Error>> {
    let temporary = tempfile::tempdir()?;
    let root = temporary.path().join("windows-python");
    repository(&root)?;
    let analysis = python_sidecar(&root)?;
    assert_eq!(
        analysis["sidecar"]["scope"]["selectedPaths"],
        serde_json::json!(["src/service.py"])
    );
    let batches = analysis["sidecar"]["factBatches"]
        .as_array()
        .ok_or("missing producer batches")?;
    let repository_fact = batches
        .iter()
        .find(|batch| batch["scope"]["language"] == "repository")
        .ok_or("missing repository batch")?;
    let path = repository_fact["facts"][0]["metadata"]["root"]
        .as_str()
        .ok_or("missing repository path")?;
    assert_eq!(Path::new(path).canonicalize()?, root.canonicalize()?);
    assert!(!path.starts_with(r"\\?\"));
    assert!(
        analysis["sidecar"]["capabilityProfiles"]
            .as_array()
            .ok_or("missing profiles")?
            .iter()
            .all(|profile| profile.get("negativeEvidenceEligible") == Some(&Value::Bool(false)))
    );
    Ok(())
}

#[test]
fn refuses_junctions_in_the_selected_tree_and_root_ancestry()
-> Result<(), Box<dyn std::error::Error>> {
    let temporary = tempfile::tempdir()?;
    let root = temporary.path().join("windows-python");
    repository(&root)?;
    let outside = temporary.path().join("outside");
    std::fs::create_dir(&outside)?;
    std::fs::write(outside.join("should-not-read.py"), "import outside\n")?;
    let junction = root.join("src").join("junction");
    make_junction(&junction, &outside)?;
    assert!(python_sidecar(&root).is_err());
    std::fs::remove_dir(&junction)?;

    let alias = temporary.path().join("windows-alias");
    make_junction(&alias, temporary.path())?;
    assert!(python_sidecar(&alias.join("windows-python")).is_err());
    std::fs::remove_dir(alias)?;

    std::fs::rename(root.join(".semctx"), outside.join("workspace"))?;
    make_junction(&root.join(".semctx"), &outside.join("workspace"))?;
    assert!(python_sidecar(&root).is_err());
    std::fs::remove_dir(root.join(".semctx"))?;
    Ok(())
}

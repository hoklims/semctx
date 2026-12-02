use crate::facts::{Refusal, discover_sql_facts};
use crate::{acquire, publication_metadata, sidecar, snapshot};
use semctx_canonical::{canonical_json, digest_canonical};
use serde_json::json;
use std::collections::BTreeMap;
use std::io;
use std::path::Path;
use std::process::ExitCode;

fn run() -> Result<ExitCode, Box<dyn std::error::Error>> {
    let mut args = std::env::args_os().skip(1);
    let command = args.next().ok_or("command is required")?;
    match command.to_str() {
        Some("sidecar") if args.next().is_none() => {
            let capture = serde_json::from_reader(io::stdin().lock())?;
            let sidecar = sidecar::build(capture)?;
            let digest = digest_canonical(&sidecar)?;
            println!(
                "{}",
                canonical_json(&json!({"sidecar": sidecar,"sidecarDigest": digest}))?
            );
            return Ok(ExitCode::SUCCESS);
        }
        Some("metadata") if args.next().is_none() => {
            let capture = serde_json::from_reader(io::stdin().lock())?;
            let metadata = publication_metadata::build(capture)?;
            println!("{}", canonical_json(&metadata)?);
            return Ok(ExitCode::SUCCESS);
        }
        _ => {}
    }
    let root = args.next().ok_or("repository root is required")?;
    match command.to_str() {
        Some("acquire") if args.next().is_none() => {
            println!("{}", canonical_json(&acquire::capture(Path::new(&root))?)?);
        }
        Some("facts") if args.next().is_none() => match discover_sql_facts(Path::new(&root)) {
            Ok(facts) => println!("{}", canonical_json(&facts)?),
            Err(Refusal::Conflict(id)) => {
                eprintln!(
                    "{}",
                    canonical_json(&json!({
                        "code": "FACT_ID_CONFLICT",
                        "details": { "id": id, "existingKind": "invariant", "incomingKind": "invariant" }
                    }))?
                );
                return Ok(ExitCode::FAILURE);
            }
            Err(Refusal::Unsupported) => {
                return Err("repository outside native SQL fixture scope".into());
            }
            Err(Refusal::File(error)) => return Err(error.into()),
        },
        Some("snapshot") => {
            let root = root.to_str().ok_or("repository root must be UTF-8")?;
            let analysis = serde_json::from_reader(io::stdin().lock())?;
            let rows = snapshot::assemble(root, analysis)?;
            match (args.next(), args.next(), args.next()) {
                (None, None, None) => {}
                (Some(destination), Some(metadata_path), None) => {
                    let metadata: BTreeMap<String, String> =
                        serde_json::from_reader(std::fs::File::open(metadata_path)?)?;
                    let mut snapshot = rows.clone();
                    snapshot["metadata"] = serde_json::to_value(metadata)?;
                    let snapshot = serde_json::from_value(snapshot)?;
                    semctx_index_write::write_fresh_index(Path::new(&destination), &snapshot)?;
                }
                _ => return Err("expected new destination and reference metadata path".into()),
            }
            println!("{}", canonical_json(&rows)?);
        }
        _ => return Err("unsupported SQL index prototype command".into()),
    }
    Ok(ExitCode::SUCCESS)
}

pub fn run_prototype() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

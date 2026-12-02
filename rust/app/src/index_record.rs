use semctx_index_snapshot::{decode_sql_facts, read_checkpointed_index_health_snapshot};
use semctx_index_write::{SCHEMA_VERSION, write_initial_index};
use semctx_sql_index::{PreparedIndex, analysis_input_hash, capture, prepare_index};
use semctx_verification_state_native::{capture_clean_git_state, publish_first};
use serde_json::{Map, Value, json};
use std::error::Error;
use std::ffi::OsString;
use std::io::{ErrorKind, IsTerminal};
use std::path::{Path, PathBuf};

const APP_SERVICES: &str = include_str!("../../../packages/app-services/package.json");
const STATE_PATH: &str = ".semctx/verification-state.json";
const DATABASE_PATH: &str = ".semctx/semctx.db";
const ISO_MILLISECONDS: &[time::format_description::BorrowedFormatItem<'static>] = time::macros::format_description!(
    "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z"
);

pub(crate) enum Outcome {
    Recorded {
        payload: Value,
        destination: PathBuf,
        json: bool,
    },
    Rebuilt(String),
}

impl Outcome {
    pub(crate) fn write(self) -> i32 {
        match self {
            Self::Recorded {
                payload,
                destination,
                json,
            } => {
                if json {
                    println!("{payload:#}");
                } else {
                    print_text(&payload, &destination);
                }
                0
            }
            Self::Rebuilt(message) => {
                eprintln!(
                    "{} [STORE_ERROR] index rebuilt but evidence was not recorded: {message}",
                    paint("ERROR", 31)
                );
                println!(
                    "{:#}",
                    json!({"indexRebuilt": true, "evidenceRecorded": false, "cause": message})
                );
                1
            }
        }
    }
}

pub(crate) fn run(args: &[OsString]) -> Option<Outcome> {
    let args: Vec<_> = args.iter().map(|arg| arg.to_str()).collect::<Option<_>>()?;
    let parsed = semctx_cli_args::parse_args(&args);
    if parsed.positionals() != ["index"]
        || !parsed.flag_bool("record")
        || !parsed.duplicate_flags().is_empty()
        || parsed
            .flags()
            .iter()
            .any(|(name, _)| !matches!(*name, "record" | "root" | "json" | "workers"))
    {
        return None;
    }
    let root_path = match parsed.flag_string("root") {
        Some(root) if !root.is_empty() && !root.starts_with('-') => PathBuf::from(root),
        None => std::env::current_dir().ok()?,
        _ => return None,
    };
    let root = root_path.as_path();
    let workers = match parsed.flag_string("workers") {
        Some("auto") => json!("auto"),
        Some(value) => json!(
            value
                .parse::<u8>()
                .ok()
                .filter(|n| (1..=8).contains(n) && value.len() == 1)?
        ),
        None if parsed.flags().iter().any(|(name, _)| *name == "workers") => return None,
        None => json!(1),
    };
    if !missing(&root.join(STATE_PATH)) {
        return None;
    }
    let destination = root.join(STATE_PATH);
    let app: Value = serde_json::from_str(APP_SERVICES).ok()?;
    let version = format!("{}@{}", app["name"].as_str()?, app["version"].as_str()?);
    let recorded_at = time::OffsetDateTime::now_utc()
        .format(ISO_MILLISECONDS)
        .ok()?;
    let before = capture_clean_git_state(root).ok()?;
    let capture_before = capture(root).ok()?;
    let prepared = prepare_index(root, &capture_before, &recorded_at, &version).ok()?;
    let mut snapshot = prepared.rows.clone();
    snapshot["metadata"] = json!(prepared.metadata);
    let snapshot = serde_json::from_value(snapshot).ok()?;
    if capture(root).ok()? != capture_before
        || capture_clean_git_state(root).ok()? != before
        || !missing(&root.join(STATE_PATH))
    {
        return None;
    }
    write_initial_index(&root.join(DATABASE_PATH), &snapshot).ok()?;
    let result = verify_rebuilt_index(root, &prepared, &before, &capture_before, &recorded_at)
        .and_then(|report| index_payload(prepared, workers, report));
    Some(match result {
        Ok(payload) => Outcome::Recorded {
            payload,
            destination,
            json: parsed.flag_bool("json"),
        },
        Err(error) => Outcome::Rebuilt(error.to_string()),
    })
}

fn paint(text: &str, code: u8) -> String {
    if std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none() {
        format!("\x1b[{code}m{text}\x1b[0m")
    } else {
        text.to_owned()
    }
}

fn print_text(payload: &Value, destination: &Path) {
    let number = |name| paint(&payload[name].to_string(), 1);
    println!(
        "{} indexed {} nodes, {} edges, {} claims",
        paint("OK", 32),
        number("nodes"),
        number("edges"),
        number("claims")
    );
    let seal = payload["freshnessSeal"]["sealHash"]
        .as_str()
        .unwrap_or_default();
    println!("{}", paint(&format!("seal {seal}"), 2));
    println!("{}", paint("TypeScript analysis: 1 worker(s), single", 2));
    for (heading, field) in [
        ("Nodes by kind", "nodeKinds"),
        ("Claims by kind", "claimKinds"),
    ] {
        println!("\n{}", paint(heading, 1));
        if let Some(counts) = payload[field].as_object() {
            let sorted: std::collections::BTreeMap<_, _> = counts.iter().collect();
            for (kind, count) in sorted {
                println!("  {kind:18} {count}");
            }
        }
    }
    println!(
        "\n{}\n  verdict: {}",
        paint("Recovery verification", 1),
        paint("PASS", 32)
    );
    println!(
        "\n{}\n  {} No changes detected in the diff.",
        paint("Unknowns", 1),
        paint("?", 2)
    );
    println!(
        "\n{}",
        paint(
            &format!("recorded verification state -> {}", destination.display()),
            2
        )
    );
    println!(
        "{} evidence recorded — no blocking violations",
        paint("OK", 32)
    );
}

fn missing(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_err_and(|error| error.kind() == ErrorKind::NotFound)
}

fn check_rebuilt_index(root: &Path, prepared: &PreparedIndex) -> Result<(), Box<dyn Error>> {
    let snapshot = read_checkpointed_index_health_snapshot(root)
        .map_err(|error| format!("cannot read rebuilt index: {error:?}"))?;
    let bindings = [
        (
            "control_index_snapshot_v1",
            &snapshot.control_index_snapshot,
        ),
        ("control_observed_hunks_v1", &snapshot.observed_hunk_index),
        (
            "plane_a_index_snapshot_v1",
            &snapshot.plane_a_index_snapshot,
        ),
        (
            "plane_a_unresolved_reference_index_v1",
            &snapshot.unresolved_reference_index,
        ),
    ];
    if snapshot.attestation_index.is_some()
        || snapshot.schema_version.as_deref() != Some(SCHEMA_VERSION)
        || bindings
            .iter()
            .any(|(key, value)| value.as_ref() != prepared.metadata.get(*key))
        || semctx_sql_index::repository_facts_hash(&decode_sql_facts(snapshot)?)?
            != prepared.seal["repositoryGraphHash"]
    {
        return Err("the analyzed index changed while recovery verification was running".into());
    }
    Ok(())
}

fn verify_rebuilt_index(
    root: &Path,
    prepared: &PreparedIndex,
    before: &Value,
    capture_before: &Value,
    recorded_at: &str,
) -> Result<Value, Box<dyn Error>> {
    check_rebuilt_index(root, prepared)?;
    let analyzed = capture_clean_git_state(root)?;
    let current_capture = capture(root)?;
    if &analyzed != before
        || analyzed["headCommit"] != prepared.seal["indexedHeadCommit"]
        || analysis_input_hash(&current_capture)? != prepared.seal["indexedAnalysisInputHash"]
        || &current_capture != capture_before
        || !missing(&root.join(STATE_PATH))
    {
        return Err("the rebuilt index inputs changed during recovery".into());
    }
    let current = prepare_index(
        root,
        &current_capture,
        recorded_at,
        prepared.seal["toolVersion"]
            .as_str()
            .ok_or("missing tool version")?,
    )?;
    if current.seal != prepared.seal || current.metadata != prepared.metadata {
        return Err("semantic or evidence inputs changed during recovery verification".into());
    }
    let report = empty_diff_report();
    let after = capture_clean_git_state(root)?;
    let capture_after = capture(root)?;
    let final_index = prepare_index(
        root,
        &capture_after,
        recorded_at,
        prepared.seal["toolVersion"]
            .as_str()
            .ok_or("missing tool version")?,
    )?;
    if &capture_after != capture_before
        || final_index.seal != prepared.seal
        || final_index.metadata != prepared.metadata
        || !missing(&root.join(STATE_PATH))
    {
        return Err("semantic or evidence inputs changed during recovery verification".into());
    }
    check_rebuilt_index(root, prepared)?;
    publish_first(
        root,
        &json!({
            "before": before, "after": after, "analyzedSourceHash": analyzed["analyzedSourceHash"],
            "verdict": report["verdict"], "recordedAt": recorded_at,
        })
        .to_string(),
    )?;
    Ok(report)
}

pub(crate) fn empty_diff_report() -> Value {
    json!({
        "schemaVersion": 1, "verdict": "PASS",
        "base": null, "head": "HEAD", "mergeBase": null, "range": null,
        "changedFiles": [], "changedSymbols": [], "impactedContracts": [], "impactedInvariants": [],
        "recommendedTests": [], "contradictions": [], "unknowns": ["No changes detected in the diff."],
        "findings": [], "summary": {"blockCount": 0, "warnCount": 0}
    })
}

fn count_by_kind(entries: &[Value]) -> Result<Map<String, Value>, Box<dyn Error>> {
    let mut counts = Map::new();
    for entry in entries {
        let kind = entry["kind"]
            .as_str()
            .ok_or("invalid kind in indexed facts")?;
        let count = counts.entry(kind).or_insert(json!(0));
        *count = json!(count.as_u64().ok_or("invalid kind count")? + 1);
    }
    Ok(counts)
}

fn index_payload(
    prepared: PreparedIndex,
    workers: Value,
    report: Value,
) -> Result<Value, Box<dyn Error>> {
    let rows = prepared.rows;
    let nodes = rows["graph"]["nodes"].as_array().ok_or("missing nodes")?;
    let claims = rows["claims"].as_array().ok_or("missing claims")?;
    let edges = rows["graph"]["edges"].as_array().ok_or("missing edges")?;
    let evidence = rows["evidence"].as_array().ok_or("missing evidence")?;
    Ok(json!({
        "indexed": true, "nodes": nodes.len(), "edges": edges.len(), "evidence": evidence.len(), "claims": claims.len(),
        "nodeKinds": count_by_kind(nodes)?, "claimKinds": count_by_kind(claims)?, "unresolvedReferences": [],
        "freshnessSeal": prepared.seal, "parallelism": {"requested": workers, "used": 1, "mode": "single"},
        "verification": {"recorded": true, "report": report}
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, process::Command};

    #[test]
    fn refuses_changed_rows_with_original_metadata_and_changed_semantic_inputs() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().canonicalize().unwrap();
        let config = include_str!(
            "../../app-cases/status-configured-but-unindexed.in/fixture-repo/.semctx/config.json"
        );
        fs::create_dir(root.join(".semctx")).unwrap();
        fs::write(root.join(".semctx/config.json"), config).unwrap();
        fs::write(root.join(".gitignore"), ".semctx/\n").unwrap();
        fs::write(
            root.join("schema.sql"),
            "-- @constraint unique-account: account is unique\n",
        )
        .unwrap();
        for args in [
            &["init", "-q"][..],
            &["config", "core.autocrlf", "false"],
            &["add", ".gitignore", "schema.sql"],
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.test",
                "commit",
                "-qm",
                "schema",
            ],
        ] {
            let result = Command::new("git")
                .current_dir(&root)
                .args(args)
                .output()
                .unwrap();
            assert!(result.status.success(), "{result:?}");
        }
        let evidence = capture_clean_git_state(&root).unwrap();
        let inputs = capture(&root).unwrap();
        let time = "2026-01-01T00:00:00.000Z";
        let prepared = prepare_index(&root, &inputs, time, "semctx-test").unwrap();
        let mut rows = prepared.rows.clone();
        rows["metadata"] = json!(prepared.metadata);
        let database = root.join(DATABASE_PATH);

        let mut tampered = rows.clone();
        tampered["claims"][0]["statement"] = json!("changed claim");
        write_initial_index(&database, &serde_json::from_value(tampered).unwrap()).unwrap();
        let error = verify_rebuilt_index(&root, &prepared, &evidence, &inputs, time).unwrap_err();
        assert!(
            error.to_string().contains("analyzed index changed"),
            "{error}"
        );
        assert!(missing(&root.join(STATE_PATH)));
        fs::remove_file(&database).unwrap();

        write_initial_index(&database, &serde_json::from_value(rows).unwrap()).unwrap();
        fs::create_dir(root.join(".semctx/semantic")).unwrap();
        fs::write(
            root.join(".semctx/semantic/goals.sem"),
            "invalid semantic file\n",
        )
        .unwrap();
        assert!(verify_rebuilt_index(&root, &prepared, &evidence, &inputs, time).is_err());
        assert!(missing(&root.join(STATE_PATH)));
    }
}

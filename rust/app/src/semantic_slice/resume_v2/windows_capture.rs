use std::cell::Cell;
use std::io::{self, Read};
use std::path::Path;

use semctx_mcp_stdio::Cancellation;
use serde_json::{Value, json};

use crate::anchored_local_read::windows::{HeldRegular, resume_database::HeldDatabase};
use crate::report_output::{OutputParent, hold_published};

use super::{CaptureError, capture_result, contract, derive_capture, record_shape, state_token};

const WORKSPACE: &[&str] = &[".semctx"];
const DESTINATION: &[&str] = &[".semctx", "working", "handoffs", "v2"];
const LIMIT: u64 = 1024 * 1024;
const INVALID: &str = "HANDOFF_RECORD_INVALID";
const CHANGED: &str = "CAPTURE_STATE_CHANGED";
const FAILED: &str = "HANDOFF_PERSISTENCE_FAILED";

pub(crate) fn capture(
    root: &Path,
    request: &Value,
    cancellation: &Cancellation,
) -> Option<Result<Value, CaptureError>> {
    capture_after_observation(root, request, Some(cancellation), || {})
}

#[cfg(all(
    target_arch = "x86_64",
    feature = "windows-control-handoff-capture-cli-preview"
))]
pub(crate) fn capture_for_cli(root: &Path, request: &Value) -> Option<Result<Value, CaptureError>> {
    use std::os::windows::fs::MetadataExt;

    if request["progress"]["state"] != "not_started"
        || !contract::valid_capture_plan(&request["planningBundle"])
        || record_shape()?
            .validate(request, "/properties/request")
            .is_err()
    {
        return None;
    }
    let ordinary_entry = |path: &Path, directory: bool| match path.symlink_metadata() {
        Ok(metadata)
            if metadata.file_attributes() & 0x400 == 0
                && if directory {
                    metadata.is_dir()
                } else {
                    metadata.is_file()
                } =>
        {
            Some(true)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Some(false),
        _ => None,
    };
    let no_op = || {
        Some(Ok(capture_result(
            "NO_OP",
            Some("NON_SEMCTX_REPOSITORY"),
            Value::Null,
        )))
    };
    let workspace = root.join(".semctx");
    if !ordinary_entry(&workspace, true)? {
        return no_op();
    }
    let _workspace = OutputParent::open(&workspace).ok()?;
    let config = ordinary_entry(&workspace.join("config.json"), false)?;
    let semantic = ordinary_entry(&workspace.join("semantic"), true)?;
    if !config && !semantic {
        return no_op();
    }
    if !config || !ordinary_entry(&workspace.join("semctx.db"), false)? {
        return refused("SEMCTX_REPOSITORY_UNREADY");
    }
    capture_after_observation(root, request, None, || {})
}

fn capture_after_observation(
    root: &Path,
    request: &Value,
    cancellation: Option<&Cancellation>,
    after_observation: impl Fn(),
) -> Option<Result<Value, CaptureError>> {
    let cancelled = || cancellation.is_some_and(Cancellation::is_cancelled);
    let progress = &request["progress"];
    if progress["state"] != "not_started"
        || cancelled()
        || !contract::valid_capture_plan(&request["planningBundle"])
    {
        return None;
    }
    let schema = record_shape()?;
    if schema.validate(request, "/properties/request").is_err() {
        return None;
    }
    let destination = ensure_handoff_directory(root)?;
    let parent = OutputParent::open(&destination).ok()?;
    let baseline_absent = || {
        root.join(".semctx/verification-state.json")
            .symlink_metadata()
            .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
    };
    if !baseline_absent() {
        return None;
    }
    let config = HeldRegular::open(root, WORKSPACE, "config.json").ok()?;
    let database = HeldDatabase::open(root).ok()?;
    let config_bytes = read_repository(root, WORKSPACE, "config.json", LIMIT).ok()??;
    let coordinate = progress["currentCoordinateId"].as_str()?;
    let derive = || Ok(derive_capture(root, &request["planningBundle"], coordinate));
    let (token, capsule) = match database.read(root, derive).ok()?? {
        Ok(facts) => facts,
        Err(reason) => return refused(reason),
    };
    let state_matches = |after_final_git: &dyn Fn()| {
        database
            .read(root, || {
                let current = state_token::observe_with_local_validation(root, |sql, model| {
                    after_final_git();
                    super::super::handoff_capture_boundary::local_observation_holds(
                        root,
                        sql,
                        super::super::source_tree::capture(root).ok().as_ref() == Some(model),
                    )
                });
                Ok(current.as_deref() == Some(&token))
            })
            .is_ok_and(|same| same)
            && baseline_absent()
            && config.revalidate(root, WORKSPACE, "config.json").is_ok()
            && read_repository(root, WORKSPACE, "config.json", LIMIT)
                .is_ok_and(|bytes| bytes.as_ref() == Some(&config_bytes))
            && parent.revalidate().is_ok()
    };

    let record = json!({"schemaVersion":2,"kind":"control_handoff_record","request":request,"capsule":capsule});
    let hash = capsule["capsuleHash"].as_str()?;
    let digest = hash.strip_prefix("sha256:")?;
    let leaf = format!("{digest}.json");
    let target = destination.join(&leaf);
    let bytes = semctx_canonical::canonical_json(&record).ok()?;
    let valid_record = |record: &Value| {
        schema.validate(record, "").is_ok()
            && record["capsule"]["capsuleHash"] == hash
            && contract::valid(record, hash)
    };
    if bytes.len() as u64 > LIMIT
        || !valid_record(&record)
        || require_ignored(root, &target).is_err()
    {
        return refused(INVALID);
    }
    let captured = || Some(Ok(capture_result("CAPTURED", None, capsule.clone())));
    match read_repository(root, DESTINATION, &leaf, LIMIT) {
        Ok(Some(incumbent)) => {
            let held = HeldRegular::open(root, DESTINATION, &leaf).ok()?;
            let document: Value = match serde_json::from_slice(&incumbent) {
                Ok(document) => document,
                Err(_) => return refused(INVALID),
            };
            if !valid_record(&document)
                || semctx_canonical::canonical_json(&document).ok()?.as_bytes() != incumbent
            {
                return refused(INVALID);
            }
            if incumbent != bytes.as_bytes() {
                return refused("HANDOFF_HASH_MISMATCH");
            }
            if !state_matches(&|| {}) {
                return refused(CHANGED);
            }
            if held.revalidate(root, DESTINATION, &leaf).is_err()
                || !read_repository(root, DESTINATION, &leaf, LIMIT)
                    .is_ok_and(|current| current.as_deref() == Some(bytes.as_bytes()))
            {
                return refused(INVALID);
            }
            return captured();
        }
        Ok(None) => {}
        Err(_) => return refused(INVALID),
    }
    if cancelled() {
        return None;
    }
    let refusal = Cell::new(FAILED);
    let published = parent.publish_identified_with_stage_cutoff(
        &target,
        bytes.as_bytes(),
        |stage| require_ignored(root, stage).inspect_err(|_| refusal.set(INVALID)),
        || {
            state_matches(&after_observation)
                .then_some(())
                .ok_or_else(|| {
                    refusal.set(CHANGED);
                    io::Error::other(CHANGED).into()
                })
        },
        |publish| {
            if let Some(cancellation) = cancellation {
                cancellation
                    .publish_if_active(publish)
                    .unwrap_or_else(|| Err(io::Error::from(io::ErrorKind::Interrupted)))
            } else {
                publish()
            }
        },
    );
    let identity = match published {
        Ok(identity) => identity,
        Err(_) if cancelled() => return None,
        Err(_) => return refused(refusal.get()),
    };
    let readback = || -> io::Result<bool> {
        parent
            .revalidate()
            .map_err(|error| io::Error::other(format!("{error:?}")))?;
        let held = hold_published(&target, identity)?;
        let mut observed = Vec::new();
        held.take(LIMIT + 1).read_to_end(&mut observed)?;
        Ok(observed == bytes.as_bytes() && HeldRegular::open(root, DESTINATION, &leaf).is_ok())
    };
    if !readback().is_ok_and(|same| same) {
        return Some(Err(CaptureError::AfterPublication));
    }
    captured()
}

fn require_ignored(root: &Path, path: &Path) -> io::Result<()> {
    let relative = path.strip_prefix(root).map_err(io::Error::other)?;
    let relative = relative.to_str().ok_or_else(|| io::Error::other(INVALID))?;
    let coordinate = relative.replace('\\', "/");
    let output = semctx_git_observation::git_object_output(
        root,
        &["check-ignore", "--no-index", "-q", "--", &coordinate],
        1024,
    )?;
    (output.status.success() && output.stderr.is_empty() && output.stdout.is_empty())
        .then_some(())
        .ok_or_else(|| io::Error::other(INVALID))
}

fn refused(reason: &str) -> Option<Result<Value, CaptureError>> {
    Some(Ok(capture_result("REFUSED", Some(reason), Value::Null)))
}

fn read_repository(
    root: &Path,
    directories: &[&str],
    name: &str,
    limit: u64,
) -> Result<Option<Vec<u8>>, crate::anchored_local_read::windows::Refusal> {
    #[cfg(feature = "windows-change-open-preview")]
    {
        crate::anchored_local_read::windows::read_change_open_input(root, directories, name, limit)
    }
    #[cfg(not(feature = "windows-change-open-preview"))]
    {
        crate::anchored_local_read::windows::read_bounded(root, directories, name, limit)
    }
}

fn ensure_handoff_directory(root: &Path) -> Option<std::path::PathBuf> {
    use std::os::windows::fs::MetadataExt;

    let mut current = root.to_path_buf();
    for (index, component) in DESTINATION.iter().enumerate() {
        current.push(component);
        match std::fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_attributes() & 0x400 == 0 && metadata.is_dir() => {}
            Err(error) if index != 0 && error.kind() == io::ErrorKind::NotFound => {
                if let Err(create) = std::fs::create_dir(&current)
                    && create.kind() != io::ErrorKind::AlreadyExists
                {
                    return None;
                }
                let metadata = std::fs::symlink_metadata(&current).ok()?;
                if metadata.file_attributes() & 0x400 != 0 || !metadata.is_dir() {
                    return None;
                }
            }
            _ => return None,
        }
    }
    Some(current)
}

#[cfg(test)]
fn seed_capture_fixture(
    scratch: &Path,
) -> Result<(std::path::PathBuf, Value), Box<dyn std::error::Error>> {
    use std::{fs, process::Command};

    fs::create_dir_all(scratch)?;
    let git_config = scratch.join("gitconfig");
    fs::write(&git_config, "")?;
    let root = scratch.join("repository");
    let path = "src/value.sql";
    fs::create_dir_all(root.join("src"))?;
    fs::write(root.join(path), "CREATE TABLE account (id integer);\n")?;
    fs::write(root.join(".gitignore"), ".semctx/\n")?;
    let workspace = root.join(".semctx");
    fs::create_dir_all(workspace.join("semantic/changes"))?;
    fs::create_dir_all(workspace.join("working/handoffs/v2"))?;
    fs::write(
        workspace.join("config.json"),
        include_str!("../../../../../packages/core/src/config-defaults-v1.json"),
    )?;
    for file in [
        "assumptions.sem",
        "decisions.sem",
        "evidence.sem",
        "invariants.sem",
        "unknowns.sem",
    ] {
        fs::write(workspace.join("semantic").join(file), "")?;
    }
    fs::write(
        workspace.join("semantic/goals.sem"),
        "goal goal.fixture\n  statement: Keep account identity explicit\n  status: declared\n  appliesAtLevel: 2\n",
    )?;
    fs::write(
        workspace.join("semantic/changes/change.fixture.sem"),
        "change change.fixture\n  statement: Adjust SQL identity\n  status: draft\n",
    )?;
    let git = |args: &[&str]| {
        let output = Command::new("git")
            .current_dir(&root)
            .env("NO_COLOR", "1")
            .env("GIT_CONFIG_GLOBAL", &git_config)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_DATE", "2026-01-01T00:00:00Z")
            .env("GIT_COMMITTER_DATE", "2026-01-01T00:00:00Z")
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.invalid",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    };
    git(&["init", "-q"]);
    git(&["config", "core.autocrlf", "false"]);
    git(&["config", "core.excludesFile", git_config.to_str().unwrap()]);
    git(&[
        "add",
        "-f",
        ".gitignore",
        ".semctx/config.json",
        ".semctx/semantic",
        "src",
    ]);
    git(&["commit", "-qm", "workspace"]);

    let root = semctx_index_publication::canonical_repository_path(&root)?;
    let capture = semctx_sql_index::capture(&root)?;
    let (_, model) = crate::semantic_slice::indexing::IndexingSemantics::read_with_model(&root)?;
    let prepared = semctx_sql_index::reconstruct_authored_clean_index(
        &root,
        &capture,
        "2026-03-04T05:06:07.000Z",
        crate::index_v2_shared::tool_version()
            .ok_or("missing tool version")?
            .as_str(),
        &model,
    )?;
    let snapshot = semctx_index_write::IndexSnapshot {
        graph: serde_json::from_value(prepared.rows["graph"].clone())?,
        evidence: serde_json::from_value(prepared.rows["evidence"].clone())?,
        claims: serde_json::from_value(prepared.rows["claims"].clone())?,
        metadata: prepared.metadata,
    };
    let db_path = root.join(".semctx/semctx.db");
    semctx_index_write::write_initial_index(&db_path, &snapshot)?;
    let generation = semctx_index_write::capture_index_generation(&db_path)?;
    let frame = json!({
        "id": "task.fixture",
        "rawTask": "Adjust SQL identity",
        "mode": "bugfix",
        "capabilities": [],
        "observedBehavior": [],
        "expectedBehavior": [],
        "boundedContexts": [],
        "hardInvariants": [],
        "softConstraints": [],
        "acceptanceEvidence": [],
        "nonGoals": [],
        "riskSurfaces": [],
        "hypotheses": [],
        "createdAt": "2026-03-04T05:06:07.000Z"
    });
    semctx_index_write::save_index_task_frame(&db_path, &generation, &frame)?;
    let command = json!({
        "schemaVersion": 1,
        "taskFrameId": "task.fixture",
        "changeId": "change.fixture",
        "rollbackDescription": "Restore the account definition",
        "explicitDiscoveries": [{
            "coordinateId": format!("repo:mig:{path}"),
            "repositoryPath": path,
            "evidenceId": "discovery:account",
            "evidenceProvenance": "test",
            "scope": { "kind": "file", "path": path }
        }],
        "semanticExpectations": [{
            "schemaVersion": 1,
            "expectationId": "expectation.account",
            "kind": "goal",
            "level": 2,
            "required": true,
            "subjectId": "goal.fixture",
            "statement": "Preserve account identity",
            "acceptanceEvidenceIds": []
        }],
        "repositoryEditExpectations": [{
            "schemaVersion": 1,
            "editId": "edit.account",
            "kind": "modify",
            "path": path,
            "coordinateIds": [format!("repo:mig:{path}")],
            "required": true,
            "expectedLiftedExpectationIds": ["expectation.account"],
            "acceptanceEvidenceIds": []
        }]
    });
    let planning_bundle =
        crate::semantic_slice::verify::reconciliation::plan_change::report(&root, &command)
            .ok_or("planning bundle failed")?;
    assert!(
        planning_bundle["bundleHash"].is_string(),
        "{planning_bundle}"
    );
    let request = json!({
        "schemaVersion": 2,
        "planningBundle": planning_bundle,
        "progress": {
            "state": "not_started",
            "currentCoordinateId": "semantic:goal.fixture"
        }
    });
    Ok((root, request))
}

#[test]
fn windows_capture_refuses_source_changes_at_final_observation_boundary()
-> Result<(), Box<dyn std::error::Error>> {
    use std::{fs, io::Write};

    let scratch = tempfile::tempdir()?;
    for case in [
        "control",
        "tracked-source",
        "ignored-new-source",
        "missing-destination",
    ] {
        let (root_path, request_value) = seed_capture_fixture(&scratch.path().join(case))?;
        let root = root_path.as_path();
        let request = &request_value;
        let workspace = root.join(".semctx");
        let destination = DESTINATION
            .iter()
            .fold(root.to_path_buf(), |path, part| path.join(part));
        let changed = match case {
            "control" | "missing-destination" => None,
            "tracked-source" => Some(root.join("src").join("value.sql")),
            _ => Some(root.join("late.sql")),
        };
        if case == "missing-destination" {
            fs::remove_dir_all(root.join(".semctx").join("working").join("handoffs"))?;
        }
        fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(root.join(".git").join("info").join("exclude"))?
            .write_all(b"\nlate.sql\n")?;
        if case == "missing-destination" {
            assert!(fs::symlink_metadata(&destination).is_err(), "{case}");
        } else {
            assert_eq!(fs::read_dir(&destination)?.count(), 0, "{case}");
        }
        let index = fs::read(root.join(".git").join("index"))?;
        let database = fs::read(workspace.join("semctx.db"))?;
        let config = fs::read(workspace.join("config.json"))?;
        let reached = Cell::new(false);
        let result = capture_after_observation(root, request, None, || {
            assert_eq!(fs::read_dir(&destination).unwrap().count(), 1, "{case}");
            assert!(!reached.replace(true), "{case} final observation repeated");
            if let Some(changed) = &changed {
                fs::write(changed, "CREATE TABLE late (id integer);\n").unwrap();
            }
        });
        let report = match result {
            Some(Ok(report)) => report,
            Some(Err(CaptureError::AfterPublication)) => {
                panic!("{case} failed post-publication readback")
            }
            None => panic!("{case} declined before reporting"),
        };
        assert!(
            reached.get(),
            "{case} final staged observation did not run: {report}"
        );
        if let Some(changed) = &changed {
            assert_eq!(report["status"], "REFUSED", "{case}: {report}");
            assert_eq!(
                report["reasonCodes"],
                json!(["CAPTURE_STATE_CHANGED"]),
                "{case}"
            );
            assert_eq!(fs::read_dir(&destination)?.count(), 0, "{case}");
            assert_eq!(
                fs::read(changed)?,
                b"CREATE TABLE late (id integer);\n",
                "{case}"
            );
        } else {
            assert_eq!(report["status"], "CAPTURED", "{report}");
            let digest = report["capsule"]["capsuleHash"]
                .as_str()
                .and_then(|value| value.strip_prefix("sha256:"))
                .ok_or("missing capsule digest")?;
            assert!(destination.join(format!("{digest}.json")).is_file());
            assert_eq!(fs::read_dir(&destination)?.count(), 1);
        }
        assert_eq!(fs::read(root.join(".git").join("index"))?, index, "{case}");
        assert_eq!(fs::read(workspace.join("semctx.db"))?, database, "{case}");
        assert_eq!(fs::read(workspace.join("config.json"))?, config, "{case}");
        assert!(
            !workspace.join("verification-state.json").exists(),
            "{case}"
        );
    }
    Ok(())
}

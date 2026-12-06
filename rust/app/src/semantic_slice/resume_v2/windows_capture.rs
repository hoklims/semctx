use std::cell::Cell;
use std::io::{self, Read};
use std::path::Path;

use semctx_mcp_stdio::Cancellation;
use serde_json::{Value, json};

use crate::anchored_local_read::windows::{
    HeldRegular, read_bounded, resume_database::HeldDatabase,
};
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
    let destination = DESTINATION
        .iter()
        .fold(root.to_path_buf(), |path, part| path.join(part));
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
    let config_bytes = read_bounded(root, WORKSPACE, "config.json", LIMIT).ok()??;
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
                    semctx_sql_index::revalidate_ordinary_local(root, sql).is_ok()
                        && super::super::source_tree::capture(root).ok().as_ref() == Some(model)
                });
                Ok(current.as_deref() == Some(&token))
            })
            .is_ok_and(|same| same)
            && baseline_absent()
            && config.revalidate(root, WORKSPACE, "config.json").is_ok()
            && read_bounded(root, WORKSPACE, "config.json", LIMIT)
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
    match read_bounded(root, DESTINATION, &leaf, LIMIT) {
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
                || !read_bounded(root, DESTINATION, &leaf, LIMIT)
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

#[test]
fn windows_capture_refuses_source_changes_at_final_observation_boundary()
-> Result<(), Box<dyn std::error::Error>> {
    use std::{fs, process::Command};

    let scratch = tempfile::tempdir()?;
    let witness = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../packages/mcp-server/test/control-resume-v2-witness.ts");
    let seed = Command::new("bun")
        .arg(witness)
        .args(["legacy", "seed-capture"])
        .env(
            "SEMCTX_CONTROL_RESUME_V2_FIXTURE",
            scratch.path().join("seed"),
        )
        .output()?;
    assert!(
        seed.status.success(),
        "Bun fixture: {}",
        String::from_utf8_lossy(&seed.stderr)
    );
    let seed: Value = serde_json::from_slice(&seed.stdout)?;
    let root = Path::new(seed["root"].as_str().ok_or("missing fixture root")?);
    let request = &seed["request"];
    let workspace = root.join(".semctx");
    let destination = DESTINATION
        .iter()
        .fold(root.to_path_buf(), |path, part| path.join(part));
    let source = root.join("src").join("value.sql");
    let original = fs::read(&source)?;
    let ignored = root.join("late.sql");
    fs::write(root.join(".git").join("info").join("exclude"), "late.sql\n")?;
    let index = fs::read(root.join(".git").join("index"))?;
    let database = fs::read(workspace.join("semctx.db"))?;
    let config = fs::read(workspace.join("config.json"))?;
    let control = capture_after_observation(root, request, None, || {});
    let Some(Ok(control)) = control else {
        panic!("no clean control report")
    };
    assert_eq!(control["status"], "CAPTURED", "{control}");
    let digest = control["capsule"]["capsuleHash"]
        .as_str()
        .and_then(|value| value.strip_prefix("sha256:"))
        .ok_or("missing capsule digest")?;
    fs::remove_file(destination.join(format!("{digest}.json")))?;
    assert_eq!(fs::read_dir(&destination)?.count(), 0);

    for changed in [&source, &ignored] {
        let reached = Cell::new(false);
        let result = capture_after_observation(root, request, None, || {
            assert_eq!(fs::read_dir(&destination).unwrap().count(), 1);
            reached.set(true);
            fs::write(changed, "CREATE TABLE late (id integer);\n").unwrap();
        });
        assert!(reached.get(), "final staged observation did not run");
        let Some(Ok(report)) = result else {
            panic!("no refusal report")
        };
        assert_eq!(report["status"], "REFUSED", "{report}");
        assert_eq!(report["reasonCodes"], json!(["CAPTURE_STATE_CHANGED"]));
        assert_eq!(fs::read_dir(&destination)?.count(), 0);
        assert_eq!(fs::read(changed)?, b"CREATE TABLE late (id integer);\n");
        assert_eq!(fs::read(root.join(".git").join("index"))?, index);
        assert_eq!(fs::read(workspace.join("semctx.db"))?, database);
        assert_eq!(fs::read(workspace.join("config.json"))?, config);
        assert!(!workspace.join("verification-state.json").exists());
        if changed == &source {
            fs::write(&source, &original)?;
        } else {
            fs::remove_file(changed)?;
        }
    }
    Ok(())
}

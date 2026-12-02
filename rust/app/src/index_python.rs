use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::ffi::OsString;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use semctx_index_publication::{
    PublicationInput, observe_clean_status, observe_empty_model, prepare_plane_a,
    prepare_publication,
};
use semctx_index_write::{
    FirstIndexWorkspace, IndexSnapshot, SCHEMA_VERSION, capture_index_generation,
};
use semctx_python_extract::{python_index_config, python_index_inputs};
use semctx_sql_index::PreparedIndex;
use semctx_verification_state_native::capture_clean_git_state;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const FORMAT: &[time::format_description::BorrowedFormatItem<'static>] = time::macros::format_description!(
    "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z"
);

pub(crate) fn run(args: &[OsString]) -> Option<i32> {
    let args: Vec<_> = args.iter().map(|arg| arg.to_str()).collect::<Option<_>>()?;
    let parsed = semctx_cli_args::parse_args(&args);
    if parsed.positionals() != ["index"]
        || !parsed.duplicate_flags().is_empty()
        || parsed
            .flags()
            .iter()
            .any(|(name, _)| !matches!(*name, "root" | "json" | "workers" | "record"))
    {
        return None;
    }
    let anchor = match parsed.flag_string("root") {
        Some(root) if !root.is_empty() && !root.starts_with('-') => {
            FirstIndexWorkspace::from_root(Path::new(root))
        }
        None if !parsed.flags().iter().any(|(name, _)| *name == "root") => {
            FirstIndexWorkspace::from_current_dir()
        }
        _ => return None,
    }
    .ok()?;
    let root = anchor.root_path();
    let config = python_index_config(root).ok()?;
    if !strict_config(&config) {
        return None;
    }
    #[cfg(all(unix, feature = "python-index-first-record-preview"))]
    if parsed.flag_bool("record") && !parsed.flags().iter().any(|(name, _)| *name == "workers") {
        return Some(recover_first(&anchor, parsed.flag_bool("json")));
    }
    if parsed.flags().iter().any(|(name, _)| *name == "record") {
        return Some(refuse(
            "verification recording is outside the Python index preview",
        ));
    }
    if parsed.flags().iter().any(|(name, _)| *name == "workers")
        && parsed.flag_string("workers") != Some("1")
    {
        return Some(refuse("the Python index preview supports one worker"));
    }
    let json = parsed.flag_bool("json");
    let default_base = if json {
        String::new()
    } else {
        super::index_record::default_branch_base(root)?
    };
    let existing = match fs::symlink_metadata(root.join(".semctx/semctx.db")) {
        Ok(_) => true,
        Err(error) if error.kind() == ErrorKind::NotFound => false,
        Err(error) => return Some(refuse(&error.to_string())),
    };
    let result = if existing {
        rewrite(&anchor)
    } else {
        write(&anchor).map(|payload| (payload, false))
    };
    Some(match result {
        Ok((payload, stale_baseline)) => super::index_record::Outcome::Indexed {
            payload,
            json,
            stale_baseline,
            default_base,
        }
        .write(),
        Err(error) => refuse(&error.to_string()),
    })
}

#[cfg(all(unix, feature = "python-index-first-record-preview"))]
fn recover_first(anchor: &FirstIndexWorkspace, json: bool) -> i32 {
    let root = anchor.root_path();
    let before = match semctx_verification_state_native::capture_recordable_git_observation(root) {
        Ok(before) if before.1.is_empty() => before,
        Ok(_) => return refuse("first Python evidence requires a clean working tree"),
        Err(error) => return refuse(&error.to_string()),
    };
    let mut payload = match write(anchor) {
        Ok(payload) => payload,
        Err(error) => return refuse(&error.to_string()),
    };
    match super::verify_clean::record_first_python_verification(
        anchor,
        &before,
        Some(&payload["freshnessSeal"]),
    ) {
        Ok(computation) => {
            payload["verification"] = json!({"recorded":true, "report":computation.report});
            super::index_record::Outcome::Recorded {
                payload,
                destination: root.join(".semctx/verification-state.json"),
                json,
            }
            .write()
        }
        Err(error) => super::index_record::Outcome::Rebuilt(error.to_string()).write(),
    }
}

fn refuse(message: &str) -> i32 {
    eprintln!("semctx: [PYTHON_INDEX_PREVIEW_REFUSED] {message}");
    1
}

fn layout(root: &Path, staging: Option<&Path>) -> Result<(), Box<dyn Error>> {
    let workspace = root.join(".semctx");
    if !fs::symlink_metadata(&workspace)?.is_dir() {
        return Err("unsupported workspace".into());
    }
    let names = fs::read_dir(workspace)?
        .filter_map(|entry| match entry {
            Ok(entry) if Some(entry.path().as_path()) == staging => None,
            Ok(entry) => Some(Ok(entry.file_name())),
            Err(error) => Some(Err(error)),
        })
        .collect::<Result<Vec<_>, _>>()?;
    if !matches!(names.as_slice(), [name] if name == "config.json") {
        return Err("first Python index requires workspace containing only config.json".into());
    }
    if !fs::symlink_metadata(root.join(".gitmodules"))
        .is_err_and(|error| error.kind() == ErrorKind::NotFound)
    {
        return Err("submodules unsupported".into());
    }
    Ok(())
}

fn git_bytes(root: &Path, args: &[&str]) -> Result<Vec<u8>, Box<dyn Error>> {
    let args: Vec<_> = ["-c", "core.fsmonitor=false"]
        .into_iter()
        .chain(args.iter().copied())
        .collect();
    let output = semctx_git_observation::git_object_output(root, &args, 1024 * 1024)?;
    if !output.status.success() || !output.stderr.is_empty() {
        return Err("Git observation unavailable".into());
    }
    Ok(output.stdout)
}

fn git_status(root: &Path) -> Result<Vec<u8>, Box<dyn Error>> {
    git_bytes(
        root,
        &[
            "status",
            "--porcelain=v2",
            "--branch",
            "-z",
            "--untracked-files=all",
            "--ignore-submodules=none",
            "--",
            ".",
        ],
    )
}

fn bound_claimless_inputs(root: &Path, head: &str, input: &Value) -> Result<(), Box<dyn Error>> {
    let tree = git_bytes(root, &["ls-tree", "-r", "-z", "--full-tree", head])?;
    let listing = std::str::from_utf8(&tree)?
        .strip_suffix('\0')
        .ok_or("missing committed source paths")?;
    let paths = listing
        .split('\0')
        .map(|entry| {
            let (header, path) = entry
                .split_once('\t')
                .ok_or("invalid committed Python source path")?;
            let mut parts = header.split(' ');
            let mode = parts.next();
            let kind = parts.next();
            let oid = parts.next().ok_or("missing committed Python object ID")?;
            if !matches!(mode, Some("100644" | "100755"))
                || kind != Some("blob")
                || oid.len() != head.len()
                || !oid
                    .bytes()
                    .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
                || parts.next().is_some()
            {
                return Err("unsupported committed Python tree entry");
            }
            Ok((path, oid))
        })
        .collect::<Result<BTreeMap<_, _>, _>>()?;
    if paths.len() > 65 {
        return Err("too many committed paths for bounded Python source checks".into());
    }
    let tracked = paths.keys().copied().collect::<BTreeSet<_>>();
    let candidates = input["sidecar"]["discoveryLedger"]
        .as_array()
        .ok_or("missing candidate ledger")?;
    let analyzed = candidates
        .iter()
        .map(|candidate| {
            let paths = candidate["scope"]["selectedPaths"]
                .as_array()
                .ok_or("missing candidate path")?;
            let [path] = paths.as_slice() else {
                return Err("expected single-file Python scope");
            };
            let path = path.as_str().ok_or("invalid candidate path")?;
            if path == ".gitignore" && candidate["selectionDecision"] == "excluded"
                || path.ends_with(".py")
                    && candidate["scope"]["language"] == "python"
                    && candidate["analysisOutcome"] == "analyzed"
            {
                Ok(path)
            } else {
                Err("candidate outside clean Python publication slice")
            }
        })
        .collect::<Result<BTreeSet<_>, _>>()?;
    if tracked != analyzed
        || candidates.len() != analyzed.len()
        || !tracked.contains(".gitignore")
        || tracked.len() < 2
    {
        return Err("Git and producer discovery disagree on Python fixture inputs".into());
    }

    let captured = input["sourceDigests"]
        .as_object()
        .ok_or("missing captured Python source digests")?;
    if captured.len() + 1 != paths.len() {
        return Err("captured Python sources differ from the committed tree".into());
    }
    for (path, oid) in paths.into_iter().filter(|(path, _)| *path != ".gitignore") {
        let blob = semctx_git_observation::read_local_git_blob(root, oid, 1024 * 1024 + 1)?;
        let digest = format!("{:x}", Sha256::digest(blob));
        if captured.get(path).and_then(Value::as_str) != Some(&digest) {
            return Err("captured Python source differs from its committed blob".into());
        }
    }

    let nodes = input["rows"]["graph"]["nodes"]
        .as_array()
        .ok_or("missing nodes")?;
    let edges = input["rows"]["graph"]["edges"]
        .as_array()
        .ok_or("missing edges")?;
    let ids = nodes
        .iter()
        .map(|node| {
            if !matches!(
                node["kind"].as_str(),
                Some("repository" | "module" | "function" | "class")
            ) {
                return Err("node may contribute unsupported Python claims");
            }
            node["id"].as_str().ok_or("missing node id")
        })
        .collect::<Result<BTreeSet<_>, _>>()?;
    let edge_ids = edges
        .iter()
        .map(|edge| {
            if !matches!(
                edge["kind"].as_str(),
                Some("belongs_to" | "declares" | "imports")
            ) || !edge["from"].as_str().is_some_and(|id| ids.contains(id))
                || !edge["to"].as_str().is_some_and(|id| ids.contains(id))
            {
                return Err(
                    "edge may contribute unsupported Python claims or unresolved references",
                );
            }
            edge["id"].as_str().ok_or("missing edge id")
        })
        .collect::<Result<BTreeSet<_>, _>>()?;
    if ids.len() != nodes.len() || edge_ids.len() != edges.len() {
        return Err("duplicate Python fact IDs".into());
    }
    Ok(())
}

pub(crate) fn strict_config(text: &str) -> bool {
    serde_json::from_str::<Value>(text).is_ok_and(|config| config == json!({
        "version":2, "selectionMode":"globs-v1", "languages":{"python":"on"}, "include":["**/*.py"],
        "exclude":[], "docsDirs":[], "migrationsDirs":[], "testGlobs":[], "semanticProvider":"none",
        "blockingRules":[],
    }))
}

#[derive(PartialEq)]
pub(crate) struct InputObservation {
    pub(crate) git: Value,
    status: Vec<u8>,
    semantic: String,
    analyzed: Value,
}

impl InputObservation {
    pub(crate) fn configuration(&self) -> Result<Value, Box<dyn Error>> {
        let raw = self.analyzed["rawConfig"]
            .as_str()
            .ok_or("missing captured Python configuration")?;
        Ok(serde_json::from_str(raw)?)
    }

    pub(crate) fn revalidate(&self, root: &Path) -> Result<(), Box<dyn Error>> {
        if git_status(root)? != self.status || capture_clean_git_state(root)? != self.git {
            return Err("Git changed during Python index observation".into());
        }
        let head = self.git["headCommit"]
            .as_str()
            .ok_or("missing committed head")?;
        bound_claimless_inputs(root, head, &self.analyzed)?;
        self.revalidate_local(root)
    }

    pub(crate) fn revalidate_local(&self, root: &Path) -> Result<(), Box<dyn Error>> {
        if python_index_inputs(root)? != self.analyzed
            || observe_empty_model(root).map_err(|_| "unsupported semantic inputs")?
                != self.semantic
        {
            return Err("Python repository changed during index observation".into());
        }
        Ok(())
    }
}

pub(crate) fn reconstruct(
    root: &Path,
    captured_at: &str,
    tool_version: &str,
) -> Result<(PreparedIndex, InputObservation), Box<dyn Error>> {
    let git = capture_clean_git_state(root)?;
    let status = git_status(root)?;
    let head = observe_clean_status(&status).map_err(|_| "expected clean Git status")?;
    if git["headCommit"] != head {
        return Err("Git head changed".into());
    }
    let semantic = observe_empty_model(root).map_err(|_| "expected empty semantic inputs")?;
    let analyzed = python_index_inputs(root)?;
    bound_claimless_inputs(root, head, &analyzed)?;
    let config_file = analyzed["rawConfig"]
        .as_str()
        .ok_or("missing captured Python configuration")?;
    if !strict_config(config_file) {
        return Err("unsupported strict Python configuration".into());
    }
    let plane = prepare_plane_a(
        &analyzed["rows"],
        &analyzed["sidecar"],
        &analyzed["workspace"],
        &json!([]),
        captured_at,
        head,
    )?;
    let publication = prepare_publication(
        root,
        PublicationInput {
            captured_at: captured_at.to_owned(),
            repository_identity: analyzed["workspace"]["repositoryId"]
                .as_str()
                .ok_or("missing identity")?
                .to_owned(),
            git_status: status.clone(),
            repository_graph_hash: plane.graph_hash,
            analysis_input_hash: analyzed["analysisInputHash"]
                .as_str()
                .ok_or("missing input hash")?
                .to_owned(),
            tracked_patch: Vec::new(),
            plane_a_index_snapshot_hash: plane.snapshot_hash,
            store_schema_version: SCHEMA_VERSION.parse()?,
            tool_version: tool_version.to_owned(),
            attestation_absent: true,
        },
    )
    .map_err(|error| format!("unsupported control publication: {error:?}"))?;
    let mut metadata = plane.metadata;
    metadata.extend(publication.metadata);
    let prepared = PreparedIndex {
        rows: analyzed["rows"].clone(),
        metadata,
        seal: publication.seal,
    };
    let observed = InputObservation {
        git,
        status,
        semantic,
        analyzed,
    };
    Ok((prepared, observed))
}

fn write(anchor: &FirstIndexWorkspace) -> Result<Value, Box<dyn Error>> {
    let root = anchor.root_path();
    layout(root, None)?;
    let (observed, report, snapshot) = prepare(root)?;
    anchor.publish_first_if(&snapshot, |staging| {
        observed.revalidate(root)?;
        layout(root, Some(staging))
    })?;
    Ok(report)
}

fn rewrite(anchor: &FirstIndexWorkspace) -> Result<(Value, bool), Box<dyn Error>> {
    let root = anchor.root_path();
    let baseline = super::index_record::Baseline::capture(root)
        .ok_or("verification baseline is outside the Python preview")?;
    let before = semctx_verification_state_native::capture_recordable_git_observation(root)?;
    if !before.1.is_empty() {
        return Err("Python re-index requires a clean working tree".into());
    }
    let database = semctx_index_snapshot::checkpointed_database_path(root)
        .map_err(|error| format!("existing Python index is unavailable: {error:?}"))?;
    let prior = capture_index_generation(&database)?;
    if prior
        .metadata()
        .contains_key("control_attestation_index_v1")
    {
        return Err("attestations are outside the Python re-index preview".into());
    }
    let (observed, report, snapshot) = prepare(root)?;
    if observed.git != before.0 {
        return Err("Git changed before Python index replacement".into());
    }
    let metadata = prior.metadata();
    let required = ["schema_version", "node_count", "edge_count"];
    if metadata.len() != snapshot.metadata.len() + required.len()
        || !required.iter().all(|key| metadata.contains_key(*key))
        || !snapshot
            .metadata
            .keys()
            .all(|key| metadata.contains_key(key))
    {
        return Err("existing Python index metadata is outside the preview".into());
    }
    anchor.replace_existing_if(&prior, &snapshot, || {
        observed.revalidate(root)?;
        if semctx_verification_state_native::capture_recordable_git_observation(root)? != before {
            return Err("Git changed before Python index replacement".into());
        }
        observed.revalidate_local(root)?;
        if !baseline.still_matches(root) {
            return Err("verification baseline changed before Python index replacement".into());
        }
        Ok(())
    })?;
    Ok((report, baseline.is_stale(&before.0)))
}

fn prepare(root: &Path) -> Result<(InputObservation, Value, IndexSnapshot), Box<dyn Error>> {
    let captured_at = time::OffsetDateTime::now_utc().format(FORMAT)?;
    let app: Value =
        serde_json::from_str(include_str!("../../../packages/app-services/package.json"))?;
    let tool_version = format!(
        "{}@{}",
        app["name"].as_str().ok_or("missing app name")?,
        app["version"].as_str().ok_or("missing app version")?
    );
    let (prepared, observed) = reconstruct(root, &captured_at, &tool_version)?;
    let report = super::index_record::index_payload(&prepared, json!(1))?;
    let mut serialized = prepared.rows;
    serialized["metadata"] = serde_json::to_value(prepared.metadata)?;
    let snapshot = serde_json::from_value(serialized)?;
    Ok((observed, report, snapshot))
}

#[cfg(test)]
mod tests {
    use super::*;
    use semctx_index_write::{IndexSnapshot, initialize_pristine_index};

    #[test]
    fn concurrent_pristine_database_is_preserved_and_staging_is_removed() {
        let directory = tempfile::tempdir().unwrap();
        let workspace = directory.path().join(".semctx");
        fs::create_dir(&workspace).unwrap();
        let db_path = workspace.join("semctx.db");
        let anchor = FirstIndexWorkspace::from_root(directory.path()).unwrap();
        let candidate: IndexSnapshot = serde_json::from_value(json!({
            "graph": {"nodes": [], "edges": []}, "claims": [], "evidence": [],
            "metadata": {"sentinel": "candidate"}
        }))
        .unwrap();
        let mut incumbent = Vec::new();
        let result = anchor.publish_first_if(&candidate, |staging| {
            #[cfg(unix)]
            assert!(staging.join("semctx.db").is_file());
            #[cfg(windows)]
            assert!(staging.is_file());
            incumbent = std::thread::scope(|scope| {
                scope
                    .spawn(|| {
                        initialize_pristine_index(&db_path).unwrap();
                        fs::read(&db_path).unwrap()
                    })
                    .join()
                    .unwrap()
            });
            Ok(())
        });
        assert!(result.is_err());
        assert_eq!(fs::read(&db_path).unwrap(), incumbent);
        assert_eq!(fs::read_dir(workspace).unwrap().count(), 1);
    }
    #[cfg(unix)]
    #[test]
    fn ancestor_replacement_leaves_incumbent_and_foreign_staging_intact() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("root");
        let retired = directory.path().join("retired");
        let outside = directory.path().join("outside");
        fs::create_dir_all(root.join(".semctx")).unwrap();
        fs::create_dir_all(outside.join(".semctx")).unwrap();
        let anchor = FirstIndexWorkspace::from_root(&root).unwrap();
        let outside_index = outside.join(".semctx/semctx.db");
        initialize_pristine_index(&outside_index).unwrap();
        let incumbent = fs::read(&outside_index).unwrap();
        let candidate: IndexSnapshot = serde_json::from_value(json!({
            "graph": {"nodes": [], "edges": []}, "claims": [], "evidence": [],
            "metadata": {"sentinel": "candidate"}
        }))
        .unwrap();
        let mut foreign_stage = None;
        let result = anchor.publish_first_if(&candidate, |staging| {
            assert!(staging.join("semctx.db").is_file());
            let sibling = outside.join(".semctx").join(staging.file_name().unwrap());
            fs::create_dir(&sibling).unwrap();
            fs::write(sibling.join("semctx.db"), b"foreign temporary file").unwrap();
            foreign_stage = Some(sibling);
            fs::rename(&root, &retired).unwrap();
            std::os::unix::fs::symlink(&outside, &root).unwrap();
            Ok(())
        });
        assert!(result.is_err());
        assert_eq!(fs::read(&outside_index).unwrap(), incumbent);
        assert_eq!(
            fs::read(foreign_stage.unwrap().join("semctx.db")).unwrap(),
            b"foreign temporary file"
        );
        assert_eq!(fs::read_dir(retired.join(".semctx")).unwrap().count(), 0);
    }
}

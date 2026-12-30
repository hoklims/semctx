use super::{Outcome, Source};
use crate::index_repository;
use crate::index_v2_shared::CLEAN_WORKING_DIFF;
use crate::verify_clean::range::{require_local_history, resolve};
use semctx_canonical::digest_canonical;
use semctx_cli_args::ParsedArgs;
use semctx_git_observation::{git_object_output, git_output, read_local_git_blob};
use semctx_index_publication::repository_facts_hash;
use semctx_index_snapshot::{
    IndexHealthSnapshot, decode_repository_facts, read_checkpointed_index_health_snapshot,
};
use semctx_observed_diff::{ParsedDiffChanges, parse_unified_diff_changes};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

const MAX_DISTANCE: usize = 4;
const MAX_TARGETS: usize = 250;
const MAX_DIFF_BYTES: usize = 64 * 1024 * 1024;
const MAX_BLOB_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug)]
pub(super) struct ImpactError {
    pub(super) code: &'static str,
    pub(super) message: String,
}

impl ImpactError {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

pub(crate) fn is_v2_rust_repo(root: &Path) -> bool {
    let Some(config) = index_repository::load_config_json(root) else {
        return false;
    };
    config["version"] == 2 && config["languages"]["rust"] == "on"
}

pub(crate) fn run_cli(args: &ParsedArgs<'_>) -> Option<i32> {
    if args.positionals().first().copied() != Some("impact") {
        return None;
    }
    match args.positionals().get(1).copied() {
        Some("diff") => Some(run_impact_diff_cli(args)),
        None => {
            println!("Usage: semctx impact diff [options]");
            Some(0)
        }
        Some(other) => {
            eprintln!("ERROR [INVALID_TASK_INPUT] unknown 'impact' subcommand: {other}");
            Some(2)
        }
    }
}

fn run_impact_diff_cli(args: &ParsedArgs<'_>) -> i32 {
    if args.flag_string("from-file").is_some() || args.flag_bool("from-file") {
        eprintln!(
            "ERROR [INVALID_TASK_INPUT] --from-file is not supported for impact diff; a diff semctx did not compute cannot be bound"
        );
        return 2;
    }
    if !args.duplicate_flags().is_empty()
        || args.flags().iter().any(|(name, _)| {
            !matches!(
                *name,
                "json" | "format" | "root" | "output" | "base" | "head" | "staged" | "surfaces"
            )
        })
    {
        eprintln!("ERROR [INVALID_TASK_INPUT] invalid impact diff flags");
        return 2;
    }
    let has = |name| args.flags().iter().any(|(key, _)| *key == name);
    let base = args.flag_string("base");
    let head = args.flag_string("head");
    let staged = args.flag_bool("staged");
    if (has("base") && base.is_none())
        || (has("head") && head.is_none())
        || (has("staged") && (!staged || base.is_some()))
    {
        eprintln!("ERROR [INVALID_TASK_INPUT] invalid impact diff source flags");
        return 2;
    }
    let as_json = match args.flag_string("format") {
        Some("json") => true,
        Some("text") => false,
        Some(other) => {
            eprintln!("ERROR [INVALID_TASK_INPUT] unsupported format: {other}");
            return 2;
        }
        None => args.flag_bool("json"),
    };
    let root = Path::new(if has("root") {
        match args
            .flag_string("root")
            .filter(|root| !root.is_empty() && !root.starts_with('-'))
        {
            Some(path) => path,
            None => {
                eprintln!("ERROR [INVALID_TASK_INPUT] invalid --root value");
                return 2;
            }
        }
    } else {
        "."
    });
    let surfaces_path = if has("surfaces") {
        match args.flag_string("surfaces").filter(|s| !s.is_empty()) {
            Some(path) => Some(Path::new(path)),
            None => {
                eprintln!("ERROR [CONFIG_INVALID] invalid --surfaces path");
                return 2;
            }
        }
    } else {
        None
    };
    let source = Source {
        base,
        head: head.unwrap_or("HEAD"),
        staged,
    };
    let report = match observe(root, &source, surfaces_path) {
        Some(Ok(report)) => report,
        Some(Err(error)) => {
            eprintln!("ERROR [{}] {}", error.code, error.message);
            return 1;
        }
        None => {
            eprintln!("ERROR [INVALID_TASK_INPUT] impact diff is not available for this repository");
            return 1;
        }
    };
    let json = match serde_json::to_string_pretty(&report) {
        Ok(json) => json,
        Err(error) => {
            eprintln!("ERROR [STORE_ERROR] failed to serialize impact report: {error}");
            return 1;
        }
    };
    let stdout = if as_json {
        json.clone()
    } else {
        match super::render_text(&report, crate::index_read::color_enabled()) {
            Some(text) => text,
            None => {
                eprintln!("ERROR [STORE_ERROR] failed to render impact report");
                return 1;
            }
        }
    };
    if let Some(output) = args.flag_string("output") {
        let destination = match crate::report_output::absolute(Path::new(output)) {
            Ok(path) => path,
            Err(error) => {
                eprintln!("ERROR [IO_ERROR] invalid output path: {error}");
                return 1;
            }
        };
        let contents = format!("{json}\n");
        match crate::report_output::replace(root, &destination, contents.as_bytes()) {
            Ok(()) => {}
            Err(crate::report_output::OutputError::Linked(linked)) => {
                return Outcome::LinkedOutput {
                    destination,
                    linked,
                }
                .write();
            }
            Err(crate::report_output::OutputError::Io(error)) => {
                return Outcome::OutputFailed(error).write();
            }
        }
    }
    Outcome::Report(stdout).write()
}

pub(super) fn observe(
    root: &Path,
    source: &Source<'_>,
    surfaces_path: Option<&Path>,
) -> Option<Result<Value, ImpactError>> {
    if !is_v2_rust_repo(root) {
        return None;
    }
    Some(observe_inner(root, source, surfaces_path))
}

fn observe_inner(
    root: &Path,
    source: &Source<'_>,
    surfaces_path: Option<&Path>,
) -> Result<Value, ImpactError> {
    let root_buf = semctx_index_publication::canonical_repository_path(root)
        .unwrap_or_else(|_| root.to_path_buf());
    let root = root_buf.as_path();
    let config = index_repository::load_config_json(root)
        .ok_or_else(|| ImpactError::new("CONFIG_INVALID", "cannot load .semctx/config.json"))?;
    let config_hash = digest_canonical(&config)
        .map_err(|error| ImpactError::new("STORE_ERROR", format!("config digest failed: {error}")))?;
    let surface_input = match surfaces_path {
        Some(path) => Some(surface::load(root, path)?),
        None => None,
    };

    let (head_oid, merge_base_oid, revisions, diff_bytes, untracked) =
        resolve_git_diff(root, source)?;
    let diff = parse_unified_diff_changes(&diff_bytes)
        .map_err(|error| ImpactError::new("GIT_ERROR", format!("cannot parse git diff: {error}")))?;
    let diff_digest = sha256_hex(&diff_bytes);

    let mut breaks = Vec::new();
    let mut snapshot_hash = digest_canonical(&Value::Null).unwrap_or_default();
    let mut facts_hash = digest_canonical(&Value::Null).unwrap_or_default();
    let freshness = observe_freshness(root);

    let loaded = load_index_state(root);
    let mut state: Option<LoadedIndex> = None;
    match loaded {
        Ok(index) => {
            snapshot_hash = index.snapshot_hash.clone();
            facts_hash = index.facts_hash.clone();
            if index.control["repositoryGraphHash"] != index.facts_hash {
                breaks.push("REPOSITORY_FACTS_HASH_MISMATCH".to_owned());
            }
            if let Some(control_config_hash) = index.control.get("configHash")
                && control_config_hash != &Value::String(config_hash.clone())
            {
                breaks.push("CONFIG_HASH_MISMATCH".to_owned());
            }
            if let Some(producer_config_hash) =
                index.plane["sidecar"].get("producerConfigurationDigest")
                && producer_config_hash != &Value::String(config_hash.clone())
            {
                breaks.push("CONFIG_HASH_MISMATCH".to_owned());
            }
            if let Some(plane_hash) = index.plane_hash.as_deref() {
                if index.control["planeAIndexSnapshotHash"] != plane_hash {
                    breaks.push("PLANE_A_SNAPSHOT_HASH_MISMATCH".to_owned());
                }
            } else {
                breaks.push("INDEX_SNAPSHOT_INVALID".to_owned());
            }
            let indexed_head = index.control["headCommit"].as_str().unwrap_or("");
            if indexed_head != head_oid {
                breaks.push("INDEX_STALE_HEAD".to_owned());
            }
            let indexed_dirty = index.control["workingDiffHash"]
                .as_str()
                .is_some_and(|hash| hash != CLEAN_WORKING_DIFF);
            if indexed_dirty {
                breaks.push("INDEX_COORDINATES_NOT_ON_DIFF_SIDE".to_owned());
            }
            state = Some(index);
        }
        Err(reason) => {
            breaks.push(reason.to_owned());
        }
    }

    let subject = json!({
        "source": source.kind(),
        "base": source.base,
        "head": source.head,
        "headOid": head_oid,
        "mergeBaseOid": merge_base_oid,
        "diffDigest": diff_digest,
        "inputs": {
            "indexSnapshotHash": snapshot_hash,
            "repositoryFactsHash": facts_hash,
            "configHash": config_hash,
            "semanticInputHashes": [],
            "semanticModelHash": null,
            "surfaceMap": surface_input.as_ref().map(|s| json!({"path": s.label, "digest": s.digest})),
        }
    });

    if !breaks.is_empty() || state.is_none() {
        return Ok(broken_report(
            subject,
            freshness,
            breaks,
            &diff,
            &untracked,
            surface_input.as_ref().map(|s| &s.map),
        ));
    }

    let index = state.unwrap();
    let committed_side = if source.base.is_some() {
        Side::New
    } else {
        Side::Old
    };

    let core = graph::compute(
        root,
        &diff,
        &untracked,
        &revisions,
        committed_side,
        &config,
        &index,
        surface_input.as_ref().map(|s| &s.map),
    );

    if read_checkpointed_snapshot_hash(root).as_deref() != Some(index.snapshot_hash.as_str()) {
        breaks.push("INDEX_CHANGED_DURING_ANALYSIS".to_owned());
    }
    if resolve_head_oid(root).ok().as_deref() != Some(head_oid.as_str()) {
        breaks.push("WORKING_TREE_CHANGED_DURING_ANALYSIS".to_owned());
    }
    if !breaks.is_empty() {
        return Ok(broken_report(
            subject,
            freshness,
            breaks,
            &diff,
            &untracked,
            surface_input.as_ref().map(|s| &s.map),
        ));
    }

    let reach_gap = core.unresolved.iter().any(|gap| gap["affects"] == "reach");
    let confidence = if reach_gap {
        let mut reasons: Vec<String> = core
            .unresolved
            .iter()
            .filter(|gap| gap["affects"] == "reach")
            .filter_map(|gap| gap["code"].as_str().map(str::to_owned))
            .collect();
        dedup_sort_utf16(&mut reasons);
        json!({"level": "low", "reasons": reasons})
    } else {
        json!({"level": "moderate", "reasons": ["STATIC_REACH_CEILING"]})
    };

    Ok(json!({
        "schemaVersion": 1,
        "kind": "change_impact",
        "subject": subject,
        "analysis": {
            "binding": {
                "status": "bound",
                "rangeSide": committed_side.as_str(),
                "breaks": [],
                "freshness": freshness,
            },
            "confidence": confidence,
            "bounds": {"maxDistance": MAX_DISTANCE, "maxTargets": MAX_TARGETS},
            "semanticLayer": "absent",
            "limits": analysis_limits(),
            "fileCoverage": core.coverage_summary,
        },
        "changes": {"files": core.files, "units": core.units},
        "directlyAffected": core.directly_affected,
        "transitivelyAffected": core.transitively_affected,
        "possiblyAffected": core.possibly_affected,
        "explicitlyUnaffected": [],
        "exposedClaims": core.exposed_claims,
        "surfaces": core.surfaces,
        "blastRadius": core.blast_radius,
        "unresolved": core.unresolved,
        "authorityInvariants": null,
    }))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Side {
    Old,
    New,
}

impl Side {
    fn as_str(self) -> &'static str {
        match self {
            Self::Old => "old",
            Self::New => "new",
        }
    }

    fn other(self) -> Self {
        match self {
            Self::Old => Self::New,
            Self::New => Self::Old,
        }
    }
}

struct SideRevisions {
    old: String,
    new: Option<String>,
}

struct LoadedIndex {
    snapshot_hash: String,
    facts_hash: String,
    plane_hash: Option<String>,
    control: Value,
    plane: Value,
    facts: Value,
}

fn observe_freshness(root: &Path) -> Option<Value> {
    let report = index_repository::status::observe(root).ok()?;
    let verdict = report["verdict"].as_str()?;
    let reasons = report["reasons"].as_array()?;
    if !reasons.iter().all(Value::is_string) {
        return None;
    }
    Some(json!({
        "verdict": verdict,
        "reasons": reasons,
    }))
}

fn load_index_state(root: &Path) -> Result<LoadedIndex, &'static str> {
    let snapshot =
        read_checkpointed_index_health_snapshot(root).map_err(|_| "INDEX_SNAPSHOT_MISSING")?;
    let raw_control = snapshot
        .control_index_snapshot
        .clone()
        .ok_or("INDEX_SNAPSHOT_MISSING")?;
    let control: Value =
        serde_json::from_str(&raw_control).map_err(|_| "INDEX_SNAPSHOT_INVALID")?;
    let snapshot_hash =
        digest_canonical(&Value::String(raw_control)).map_err(|_| "INDEX_SNAPSHOT_INVALID")?;
    let plane_raw = snapshot
        .plane_a_index_snapshot
        .clone()
        .ok_or("INDEX_SNAPSHOT_MISSING")?;
    let plane: Value = serde_json::from_str(&plane_raw).map_err(|_| "INDEX_SNAPSHOT_INVALID")?;
    let plane_hash = digest_canonical(&plane).ok();
    let facts = decode_repository_facts(snapshot).map_err(|_| "INDEX_SNAPSHOT_INVALID")?;
    let facts_hash = repository_facts_hash(&facts).map_err(|_| "INDEX_SNAPSHOT_INVALID")?;
    Ok(LoadedIndex {
        snapshot_hash,
        facts_hash,
        plane_hash,
        control,
        plane,
        facts,
    })
}

fn read_checkpointed_snapshot_hash(root: &Path) -> Option<String> {
    let snapshot: IndexHealthSnapshot = read_checkpointed_index_health_snapshot(root).ok()?;
    let raw = snapshot.control_index_snapshot?;
    digest_canonical(&Value::String(raw)).ok()
}

fn resolve_head_oid(root: &Path) -> Result<String, ImpactError> {
    let out = git_object_output(root, &["rev-parse", "--verify", "HEAD"], 4096)
        .map_err(|error| ImpactError::new("GIT_ERROR", format!("cannot resolve HEAD: {error}")))?;
    if !out.status.success() {
        return Err(ImpactError::new("GIT_ERROR", "cannot resolve HEAD commit"));
    }
    let head = String::from_utf8(out.stdout)
        .map_err(|_| ImpactError::new("GIT_ERROR", "invalid UTF-8 HEAD oid"))?
        .trim()
        .to_owned();
    if head.is_empty() {
        return Err(ImpactError::new("GIT_ERROR", "empty HEAD oid"));
    }
    Ok(head)
}

fn resolve_git_diff(
    root: &Path,
    source: &Source<'_>,
) -> Result<(String, Option<String>, SideRevisions, Vec<u8>, Vec<String>), ImpactError> {
    if let Some(base) = source.base {
        require_local_history(root)
            .ok_or_else(|| ImpactError::new("GIT_ERROR", "local git history is required"))?;
        let base_oid = match resolve(root, base, "base") {
            Some(Ok(oid)) => oid,
            Some(Err(refusal)) => return Err(ImpactError::new(refusal.code, refusal.message)),
            None => return Err(ImpactError::new("GIT_ERROR", "cannot resolve --base")),
        };
        let head_oid = match resolve(root, source.head, "head") {
            Some(Ok(oid)) => oid,
            Some(Err(refusal)) => return Err(ImpactError::new(refusal.code, refusal.message)),
            None => return Err(ImpactError::new("GIT_ERROR", "cannot resolve --head")),
        };
        let mb = git_object_output(root, &["merge-base", &base_oid, &head_oid], 4096)
            .map_err(|error| ImpactError::new("GIT_ERROR", format!("merge-base failed: {error}")))?;
        if !mb.status.success() {
            return Err(ImpactError::new("GIT_ERROR", "cannot compute merge-base"));
        }
        let merge_base = String::from_utf8(mb.stdout)
            .map_err(|_| ImpactError::new("GIT_ERROR", "invalid UTF-8 merge-base"))?
            .trim()
            .to_owned();
        let diff = git_output(
            root,
            &[
                "diff",
                "--unified=0",
                "--no-ext-diff",
                "--no-color",
                "--no-textconv",
                "--find-renames",
                "-M",
                &merge_base,
                &head_oid,
                "--",
            ],
            MAX_DIFF_BYTES,
        )
        .map_err(|error| ImpactError::new("GIT_ERROR", format!("git diff failed: {error}")))?;
        if !diff.status.success() {
            return Err(ImpactError::new("GIT_ERROR", "git diff failed"));
        }
        return Ok((
            head_oid.clone(),
            Some(merge_base.clone()),
            SideRevisions {
                old: merge_base,
                new: Some(head_oid),
            },
            diff.stdout,
            Vec::new(),
        ));
    }

    let head_oid = resolve_head_oid(root)?;
    let args = if source.staged {
        vec![
            "diff",
            "--cached",
            "--unified=0",
            "--no-ext-diff",
            "--no-color",
            "--no-textconv",
            "--find-renames",
            "-M",
            &head_oid,
            "--",
        ]
    } else {
        vec![
            "diff",
            "--unified=0",
            "--no-ext-diff",
            "--no-color",
            "--no-textconv",
            "--find-renames",
            "-M",
            &head_oid,
            "--",
        ]
    };
    let diff = git_output(root, &args, MAX_DIFF_BYTES)
        .map_err(|error| ImpactError::new("GIT_ERROR", format!("git diff failed: {error}")))?;
    if !diff.status.success() {
        return Err(ImpactError::new("GIT_ERROR", "git diff failed"));
    }
    let untracked = if source.staged {
        Vec::new()
    } else {
        list_untracked(root)?
    };
    let revisions = SideRevisions {
        old: head_oid.clone(),
        new: if source.staged {
            Some(String::new())
        } else {
            None
        },
    };
    Ok((head_oid, None, revisions, diff.stdout, untracked))
}

fn list_untracked(root: &Path) -> Result<Vec<String>, ImpactError> {
    let out = git_output(
        root,
        &["ls-files", "--others", "--exclude-standard", "-z", "--", "."],
        16 * 1024 * 1024,
    )
    .map_err(|error| ImpactError::new("GIT_ERROR", format!("cannot list untracked: {error}")))?;
    if !out.status.success() {
        return Err(ImpactError::new("GIT_ERROR", "cannot list untracked files"));
    }
    let text = String::from_utf8(out.stdout)
        .map_err(|_| ImpactError::new("GIT_ERROR", "invalid UTF-8 untracked path"))?;
    let mut paths: Vec<String> = text
        .split('\0')
        .filter(|path| !path.is_empty() && !is_semctx_runtime_artifact(path))
        .map(|path| path.replace('\\', "/"))
        .collect();
    dedup_sort_utf16(&mut paths);
    Ok(paths)
}

fn is_semctx_runtime_artifact(path: &str) -> bool {
    let normalized = path.replace('\\', "/");
    normalized == ".semctx"
        || normalized.starts_with(".semctx/semctx.db")
        || normalized.starts_with(".semctx/context-packs/")
        || normalized == ".semctx/verification-state.json"
        || normalized.starts_with(".semctx/cache/")
}

fn read_side(root: &Path, revision: Option<&str>, path: &str) -> Option<String> {
    match revision {
        None => {
            let full = root.join(path);
            let bytes = fs::read(full).ok()?;
            String::from_utf8(bytes).ok()
        }
        Some("") => {
            let spec = format!(":./{path}");
            let out = git_object_output(root, &["cat-file", "blob", &spec], MAX_BLOB_BYTES).ok()?;
            if !out.status.success() {
                return None;
            }
            String::from_utf8(out.stdout).ok()
        }
        Some(commit) => {
            let tree = git_object_output(
                root,
                &["--literal-pathspecs", "ls-tree", "-z", commit, "--", path],
                16 * 1024,
            )
            .ok()?;
            if !tree.status.success() {
                return None;
            }
            let entry = std::str::from_utf8(&tree.stdout).ok()?.strip_suffix('\0')?;
            let (fields, file) = entry.split_once('\t')?;
            let (_, oid) = fields.split_once(" blob ")?;
            if file != path {
                return None;
            }
            let bytes = read_local_git_blob(root, oid, MAX_BLOB_BYTES).ok()?;
            String::from_utf8(bytes).ok()
        }
    }
}

fn broken_report(
    subject: Value,
    freshness: Option<Value>,
    mut breaks: Vec<String>,
    diff: &ParsedDiffChanges,
    untracked: &[String],
    surfaces: Option<&surface::SurfaceMap>,
) -> Value {
    dedup_sort_utf16(&mut breaks);
    let mut files = graph::changed_files_from_diff(diff, untracked);
    let mut reasons: BTreeMap<String, u64> = BTreeMap::new();
    for file in &mut files {
        let language = graph::language_of(&file.path);
        file.coverage = Some(json!({
            "status": "not_analyzed",
            "language": language,
            "reason": "INDEX_BINDING_BROKEN",
        }));
        *reasons.entry("INDEX_BINDING_BROKEN".to_owned()).or_insert(0) += 1;
    }
    let file_values: Vec<Value> = files.into_iter().map(|f| f.into_json()).collect();
    let count = file_values.len() as u64;
    let detail = format!(
        "the index is not bound to this diff ({}); no index-derived reach holds. Re-run `semctx index`, then retry.",
        breaks.join(", ")
    );
    let unresolved = vec![json!({
        "code": "INDEX_BINDING_BROKEN",
        "scope": "run",
        "detail": detail,
        "affects": "reach",
    })];
    let surfaces_out = surfaces.map(|map| {
        Value::Array(
            map.surfaces
                .iter()
                .map(|surface| {
                    let mut obj = Map::new();
                    obj.insert("name".to_owned(), json!(surface.name));
                    if let Some(description) = &surface.description {
                        obj.insert("description".to_owned(), json!(description));
                    }
                    obj.insert("exposure".to_owned(), json!("unknown"));
                    obj.insert(
                        "counts".to_owned(),
                        json!({"changed": 0, "direct": 0, "transitive": 0, "possible": 0}),
                    );
                    Value::Object(obj)
                })
                .collect(),
        )
    });
    json!({
        "schemaVersion": 1,
        "kind": "change_impact",
        "subject": subject,
        "analysis": {
            "binding": {
                "status": "broken",
                "rangeSide": null,
                "breaks": breaks,
                "freshness": freshness,
            },
            "confidence": {"level": "none", "reasons": ["INDEX_BINDING_BROKEN"]},
            "bounds": {"maxDistance": MAX_DISTANCE, "maxTargets": MAX_TARGETS},
            "semanticLayer": "not_computed",
            "limits": analysis_limits(),
            "fileCoverage": {
                "files": count,
                "analyzed": 0,
                "notAnalyzed": count,
                "reasons": reasons,
            },
        },
        "changes": {"files": file_values, "units": null},
        "directlyAffected": null,
        "transitivelyAffected": null,
        "possiblyAffected": null,
        "explicitlyUnaffected": [],
        "exposedClaims": null,
        "surfaces": surfaces_out,
        "blastRadius": {
            "scope": "unknown",
            "complete": false,
            "known": {"files": [], "packages": [], "surfaces": []},
            "possible": {"files": 0, "packages": [], "surfaces": [], "omitted": 0},
            "rationale": ["INDEX_BINDING_BROKEN"],
        },
        "unresolved": unresolved,
        "authorityInvariants": null,
    })
}

fn analysis_limits() -> Value {
    json!([
        {"code": "NO_NEGATIVE_EVIDENCE", "detail": "No producer is negative-evidence eligible (ADR 0010): a node absent from every tier is not shown to be unaffected."},
        {"code": "STATIC_REACH_ONLY", "detail": "Reach follows statically resolved calls, same-file references, test imports and file imports; dynamic dispatch, reflection, configuration, data and runtime state are not modeled."},
        {"code": "CALLS_UNIQUELY_RESOLVED_ONLY", "detail": "A `calls` edge exists only where the call site resolved to exactly one declaration; an ambiguous call is absent, not disproven."},
        {"code": "FUNCTION_VALUES_NOT_FOLLOWED", "detail": "A function used as a value (callback, stored reference) forms no `calls` edge: such uses are covered only as importers of the changed declarations' own files (possible tier), not for functions further along the reach."},
        {"code": "TEST_LINK_IS_IMPORT_BY_NAME", "detail": "A test is linked when it imports a symbol by name: it names the symbol, it is not shown to exercise the changed behaviour."},
        {"code": "CROSS_FILE_READS_ARE_FILE_LEVEL", "detail": "Reads of exported constants, types and values across files are only visible as file imports, reported in the possible tier."},
        {"code": "MODULE_LINKS_BY_LITERAL_PATH", "detail": "Re-exports, namespace imports, import() and require() are followed when their specifier is a relative path to an indexed file or a workspace package name; through path aliases and external packages only the imports the indexer resolved are followed, and a namespace import is not seen to read its module whole."},
    ])
}

fn sha256_hex(bytes: &[u8]) -> String {
    format!("sha256:{:x}", Sha256::digest(bytes))
}

fn cmp_utf16(a: &str, b: &str) -> std::cmp::Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

fn dedup_sort_utf16(values: &mut Vec<String>) {
    values.sort_by(|a, b| cmp_utf16(a, b));
    values.dedup();
}

mod surface {
    use super::{ImpactError, cmp_utf16, sha256_hex};
    use serde_json::Value;
    use std::collections::BTreeSet;
    use std::fs;
    use std::path::Path;

    pub(super) struct SurfaceInput {
        pub(super) map: SurfaceMap,
        pub(super) label: String,
        pub(super) digest: String,
    }

    pub(super) struct SurfaceMap {
        pub(super) surfaces: Vec<SurfaceDef>,
    }

    pub(super) struct SurfaceDef {
        pub(super) name: String,
        pub(super) description: Option<String>,
        pub(super) include: Vec<String>,
        pub(super) exclude: Vec<String>,
        pub(super) symbols: Option<Vec<String>>,
    }

    pub(super) fn load(root: &Path, path: &Path) -> Result<SurfaceInput, ImpactError> {
        let bytes = fs::read(path).map_err(|error| {
            ImpactError::new(
                "CONFIG_INVALID",
                format!("cannot read surface map \"{}\": {error}", path.display()),
            )
        })?;
        let parsed: Value = serde_json::from_slice(&bytes).map_err(|error| {
            ImpactError::new(
                "CONFIG_INVALID",
                format!("invalid surface map JSON \"{}\": {error}", path.display()),
            )
        })?;
        let map = parse_map(&parsed)?;
        let abs_root = std::path::absolute(root).ok();
        let abs_path = std::path::absolute(path).ok();
        let label = match (abs_root, abs_path) {
            (Some(r), Some(p)) => p
                .strip_prefix(&r)
                .ok()
                .map(|rel| rel.to_string_lossy().replace('\\', "/"))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| p.to_string_lossy().to_string()),
            _ => path.to_string_lossy().to_string(),
        };
        Ok(SurfaceInput {
            map,
            label,
            digest: sha256_hex(&bytes),
        })
    }

    fn parse_map(value: &Value) -> Result<SurfaceMap, ImpactError> {
        let obj = value
            .as_object()
            .ok_or_else(|| ImpactError::new("CONFIG_INVALID", "surface map must be an object"))?;
        if obj.keys().any(|k| !matches!(k.as_str(), "schemaVersion" | "surfaces"))
            || obj.get("schemaVersion") != Some(&Value::from(1))
        {
            return Err(ImpactError::new(
                "CONFIG_INVALID",
                "surface map must have schemaVersion: 1 and only known fields",
            ));
        }
        let items = obj
            .get("surfaces")
            .and_then(Value::as_array)
            .ok_or_else(|| ImpactError::new("CONFIG_INVALID", "surface map requires surfaces[]"))?;
        let mut seen = BTreeSet::new();
        let mut surfaces = Vec::new();
        for item in items {
            let entry = item.as_object().ok_or_else(|| {
                ImpactError::new("CONFIG_INVALID", "surface entry must be an object")
            })?;
            if entry.keys().any(|k| {
                !matches!(
                    k.as_str(),
                    "name" | "description" | "include" | "exclude" | "symbols"
                )
            }) {
                return Err(ImpactError::new(
                    "CONFIG_INVALID",
                    "unknown field in surface definition",
                ));
            }
            let name = entry
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| valid_slug(s))
                .ok_or_else(|| ImpactError::new("CONFIG_INVALID", "invalid surface name"))?
                .to_owned();
            if !seen.insert(name.clone()) {
                return Err(ImpactError::new(
                    "CONFIG_INVALID",
                    format!("duplicate surface name: {name}"),
                ));
            }
            let description = match entry.get("description") {
                Some(Value::String(text)) => Some(text.clone()),
                Some(_) => {
                    return Err(ImpactError::new(
                        "CONFIG_INVALID",
                        "surface description must be a string",
                    ));
                }
                None => None,
            };
            let include = string_list(entry.get("include"), true, "include")?;
            let exclude = match entry.get("exclude") {
                Some(value) => string_list(Some(value), false, "exclude")?,
                None => Vec::new(),
            };
            let symbols = match entry.get("symbols") {
                Some(value) => Some(string_list(Some(value), true, "symbols")?),
                None => None,
            };
            surfaces.push(SurfaceDef {
                name,
                description,
                include,
                exclude,
                symbols,
            });
        }
        Ok(SurfaceMap { surfaces })
    }

    fn string_list(
        value: Option<&Value>,
        non_empty: bool,
        field: &str,
    ) -> Result<Vec<String>, ImpactError> {
        let items = value.and_then(Value::as_array).ok_or_else(|| {
            ImpactError::new("CONFIG_INVALID", format!("surface {field} must be an array"))
        })?;
        if non_empty && items.is_empty() {
            return Err(ImpactError::new(
                "CONFIG_INVALID",
                format!("surface {field} must not be empty"),
            ));
        }
        items
            .iter()
            .map(|v| {
                v.as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .ok_or_else(|| {
                        ImpactError::new(
                            "CONFIG_INVALID",
                            format!("surface {field} entries must be non-empty strings"),
                        )
                    })
            })
            .collect()
    }

    fn valid_slug(s: &str) -> bool {
        let mut chars = s.chars();
        let Some(first) = chars.next() else {
            return false;
        };
        first.is_ascii_alphanumeric()
            && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    }

    pub(super) fn surfaces_for(
        map: Option<&SurfaceMap>,
        file: Option<&str>,
        names: Option<&[String]>,
    ) -> Option<Vec<String>> {
        let map = map?;
        let file = file?.replace('\\', "/");
        let mut matched: Vec<String> = map
            .surfaces
            .iter()
            .filter(|surface| {
                surface.include.iter().any(|p| glob_match(p, &file))
                    && !surface.exclude.iter().any(|p| glob_match(p, &file))
                    && match (&surface.symbols, names) {
                        (Some(patterns), Some(names)) => names
                            .iter()
                            .any(|name| patterns.iter().any(|p| glob_match(p, name))),
                        _ => true,
                    }
            })
            .map(|s| s.name.clone())
            .collect();
        matched.sort_by(|a, b| cmp_utf16(a, b));
        Some(matched)
    }

    fn glob_match(pattern: &str, text: &str) -> bool {
        let p: Vec<char> = pattern.replace('\\', "/").chars().collect();
        let t: Vec<char> = text.chars().collect();
        glob_match_at(&p, &t, 0, 0)
    }

    fn glob_match_at(p: &[char], t: &[char], mut pi: usize, mut ti: usize) -> bool {
        while pi < p.len() {
            if p[pi] == '*' {
                if pi + 1 < p.len() && p[pi + 1] == '*' {
                    pi += 2;
                    if pi < p.len() && p[pi] == '/' {
                        pi += 1;
                        if glob_match_at(p, t, pi, ti) {
                            return true;
                        }
                        while ti < t.len() {
                            if t[ti] == '/' && glob_match_at(p, t, pi, ti + 1) {
                                return true;
                            }
                            ti += 1;
                        }
                        return false;
                    }
                    for next in ti..=t.len() {
                        if glob_match_at(p, t, pi, next) {
                            return true;
                        }
                    }
                    return false;
                }
                pi += 1;
                let mut next = ti;
                loop {
                    if glob_match_at(p, t, pi, next) {
                        return true;
                    }
                    if next >= t.len() || t[next] == '/' {
                        return false;
                    }
                    next += 1;
                }
            } else if ti >= t.len() {
                return false;
            } else if p[pi] == '?' && t[ti] != '/' || p[pi] == t[ti] {
                pi += 1;
                ti += 1;
            } else {
                return false;
            }
        }
        ti == t.len()
    }
}

mod outline {
    use sha2::{Digest, Sha256};
    use std::collections::BTreeSet;

    #[derive(Clone, Debug)]
    pub(super) struct Statement {
        pub(super) kind: String,
        pub(super) start_line: u32,
        pub(super) end_line: u32,
        pub(super) leading_start_line: u32,
        pub(super) declared_names: Vec<String>,
        pub(super) exported: bool,
        pub(super) digest: String,
        pub(super) test_context: bool,
    }

    #[derive(Clone, Debug, Default)]
    pub(super) struct FileOutline {
        pub(super) statements: Vec<Statement>,
        pub(super) exported_names: BTreeSet<String>,
        pub(super) has_syntax_errors: bool,
        pub(super) marker_lines: BTreeSet<u32>,
        pub(super) directive_lines: BTreeSet<u32>,
    }

    #[derive(Clone, Debug)]
    struct Token {
        text: String,
        line: u32,
    }

    pub(super) fn outline_rust(source: &str) -> FileOutline {
        let mut outline = FileOutline::default();
        let bytes = source.as_bytes();
        let mut tokens: Vec<Token> = Vec::new();
        let mut line: u32 = 1;
        let mut i = 0;

        let mut pending_comment_start: Option<u32> = None;
        let mut last_comment_end_line: u32 = 0;
        let mut pending_attrs: Vec<(u32, String)> = Vec::new();
        let mut brace_depth: usize = 0;
        let mut paren_depth: usize = 0;
        let mut bracket_depth: usize = 0;
        let mut item_start_line: Option<u32> = None;
        let mut item_leading_start: Option<u32> = None;
        let mut item_tokens: Vec<Token> = Vec::new();
        let mut item_attrs: Vec<String> = Vec::new();
        let mut item_has_body = false;

        let flush_item = |outline: &mut FileOutline,
                          item_tokens: &mut Vec<Token>,
                          item_attrs: &mut Vec<String>,
                          start_line: u32,
                          leading_start: u32,
                          end_line: u32| {
            if item_tokens.is_empty() {
                item_attrs.clear();
                return;
            }
            let stmt = build_statement(item_tokens, item_attrs, start_line, leading_start, end_line);
            if stmt.exported {
                for name in &stmt.declared_names {
                    outline.exported_names.insert(name.clone());
                }
            }
            outline.statements.push(stmt);
            item_tokens.clear();
            item_attrs.clear();
        };

        while i < bytes.len() {
            let b = bytes[i];
            if b == b'\n' {
                line += 1;
                i += 1;
                continue;
            }
            if b.is_ascii_whitespace() {
                i += 1;
                continue;
            }
            if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
                let start = line;
                let mut end = i + 2;
                while end < bytes.len() && bytes[end] != b'\n' {
                    end += 1;
                }
                let text = String::from_utf8_lossy(&bytes[i..end]);
                if is_marker_comment(&text) {
                    outline.marker_lines.insert(start);
                }
                if brace_depth == 0 && item_start_line.is_none() && (text.starts_with("///") || text.starts_with("/**")) {
                    if pending_comment_start.is_none() || start > last_comment_end_line + 1 {
                        pending_comment_start = Some(start);
                    }
                    last_comment_end_line = start;
                }
                i = end;
                continue;
            }
            if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
                let start = line;
                let is_doc = i + 2 < bytes.len() && bytes[i + 2] == b'*';
                let mut end = i + 2;
                let mut depth = 1usize;
                while end + 1 < bytes.len() && depth > 0 {
                    if bytes[end] == b'\n' {
                        line += 1;
                    }
                    if bytes[end] == b'/' && bytes[end + 1] == b'*' {
                        depth += 1;
                        end += 2;
                    } else if bytes[end] == b'*' && bytes[end + 1] == b'/' {
                        depth -= 1;
                        end += 2;
                    } else {
                        end += 1;
                    }
                }
                if depth != 0 {
                    outline.has_syntax_errors = true;
                    return outline;
                }
                let text = String::from_utf8_lossy(&bytes[i..end]);
                for (offset, chunk) in text.split('\n').enumerate() {
                    if is_marker_comment(chunk) {
                        outline.marker_lines.insert(start + offset as u32);
                    }
                }
                if brace_depth == 0 && item_start_line.is_none() && is_doc {
                    if pending_comment_start.is_none() || start > last_comment_end_line + 1 {
                        pending_comment_start = Some(start);
                    }
                    last_comment_end_line = line;
                }
                i = end;
                continue;
            }
            if b == b'#' && i + 1 < bytes.len() && (bytes[i + 1] == b'[' || (bytes[i + 1] == b'!' && i + 2 < bytes.len() && bytes[i + 2] == b'[')) {
                let attr_start = line;
                let inner = bytes[i + 1] == b'!';
                let mut end = if inner { i + 3 } else { i + 2 };
                let mut depth = 1usize;
                while end < bytes.len() && depth > 0 {
                    let ch = bytes[end];
                    if ch == b'\n' {
                        line += 1;
                    } else if ch == b'"' {
                        end += 1;
                        while end < bytes.len() && bytes[end] != b'"' {
                            if bytes[end] == b'\\' {
                                end += 1;
                            } else if bytes[end] == b'\n' {
                                line += 1;
                            }
                            end += 1;
                        }
                    } else if ch == b'[' {
                        depth += 1;
                    } else if ch == b']' {
                        depth -= 1;
                    }
                    end += 1;
                }
                if depth != 0 {
                    outline.has_syntax_errors = true;
                    return outline;
                }
                let attr = String::from_utf8_lossy(&bytes[i..end]).to_string();
                let is_cfg = is_cfg_attr(&attr);
                if is_cfg {
                    for ln in attr_start..=line {
                        outline.directive_lines.insert(ln);
                    }
                }
                if is_marker_comment(&attr) {
                    outline.marker_lines.insert(attr_start);
                }
                if brace_depth == 0 && item_start_line.is_none() && !inner {
                    if pending_comment_start.is_none() {
                        pending_comment_start = Some(attr_start);
                    }
                    last_comment_end_line = line;
                    pending_attrs.push((attr_start, attr));
                }
                i = end;
                continue;
            }
            if b == b'r' && i + 1 < bytes.len() && (bytes[i + 1] == b'"' || bytes[i + 1] == b'#') {
                let start = line;
                let mut hashes = 0usize;
                let mut j = i + 1;
                while j < bytes.len() && bytes[j] == b'#' {
                    hashes += 1;
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == b'"' {
                    j += 1;
                    let mut closed = false;
                    while j < bytes.len() {
                        if bytes[j] == b'\n' {
                            line += 1;
                        }
                        if bytes[j] == b'"' {
                            let mut matched = 0usize;
                            while matched < hashes && j + 1 + matched < bytes.len() && bytes[j + 1 + matched] == b'#' {
                                matched += 1;
                            }
                            if matched == hashes {
                                j += 1 + hashes;
                                closed = true;
                                break;
                            }
                        }
                        j += 1;
                    }
                    if !closed {
                        outline.has_syntax_errors = true;
                        return outline;
                    }
                    let tok = Token {
                        text: String::from_utf8_lossy(&bytes[i..j]).to_string(),
                        line: start,
                    };
                    if item_start_line.is_none() {
                        item_start_line = Some(start);
                        item_leading_start = Some(pending_comment_start.take().unwrap_or(start));
                        item_attrs = pending_attrs.drain(..).map(|(_, a)| a).collect();
                    }
                    item_tokens.push(tok);
                    tokens.clear();
                    i = j;
                    continue;
                }
            }
            if b == b'"' {
                let start = line;
                let mut j = i + 1;
                let mut closed = false;
                while j < bytes.len() {
                    if bytes[j] == b'\n' {
                        line += 1;
                    }
                    if bytes[j] == b'\\' {
                        j += 2;
                        continue;
                    }
                    if bytes[j] == b'"' {
                        j += 1;
                        closed = true;
                        break;
                    }
                    j += 1;
                }
                if !closed {
                    outline.has_syntax_errors = true;
                    return outline;
                }
                let tok = Token {
                    text: String::from_utf8_lossy(&bytes[i..j]).to_string(),
                    line: start,
                };
                if item_start_line.is_none() {
                    item_start_line = Some(start);
                    item_leading_start = Some(pending_comment_start.take().unwrap_or(start));
                    item_attrs = pending_attrs.drain(..).map(|(_, a)| a).collect();
                }
                item_tokens.push(tok);
                i = j;
                continue;
            }
            if b == b'\'' {
                let start = line;
                if i + 1 < bytes.len() && (bytes[i + 1].is_ascii_alphabetic() || bytes[i + 1] == b'_') {
                    let mut j = i + 2;
                    while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_') {
                        j += 1;
                    }
                    if j < bytes.len() && bytes[j] == b'\'' {
                        j += 1;
                    }
                    if item_start_line.is_none() {
                        item_start_line = Some(start);
                        item_leading_start = Some(pending_comment_start.take().unwrap_or(start));
                        item_attrs = pending_attrs.drain(..).map(|(_, a)| a).collect();
                    }
                    item_tokens.push(Token {
                        text: String::from_utf8_lossy(&bytes[i..j]).to_string(),
                        line: start,
                    });
                    i = j;
                    continue;
                }
                let mut j = i + 1;
                while j < bytes.len() {
                    if bytes[j] == b'\\' {
                        j += 2;
                        continue;
                    }
                    if bytes[j] == b'\'' {
                        j += 1;
                        break;
                    }
                    j += 1;
                }
                if item_start_line.is_none() {
                    item_start_line = Some(start);
                    item_leading_start = Some(pending_comment_start.take().unwrap_or(start));
                    item_attrs = pending_attrs.drain(..).map(|(_, a)| a).collect();
                }
                item_tokens.push(Token {
                    text: String::from_utf8_lossy(&bytes[i..j]).to_string(),
                    line: start,
                });
                i = j;
                continue;
            }

            let tok = if b.is_ascii_alphanumeric() || b == b'_' {
                let mut j = i + 1;
                while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == b'_') {
                    j += 1;
                }
                let text = String::from_utf8_lossy(&bytes[i..j]).to_string();
                i = j;
                Token { text, line }
            } else {
                let ch = source[i..].chars().next().unwrap();
                let len = ch.len_utf8();
                i += len;
                Token {
                    text: ch.to_string(),
                    line,
                }
            };

            if item_start_line.is_none() {
                let start = tok.line;
                item_start_line = Some(start);
                item_leading_start = Some(pending_comment_start.take().unwrap_or(start));
                item_attrs = pending_attrs.drain(..).map(|(_, a)| a).collect();
                item_has_body = false;
            }
            match tok.text.as_str() {
                "(" => paren_depth += 1,
                ")" => {
                    if paren_depth == 0 {
                        outline.has_syntax_errors = true;
                        return outline;
                    }
                    paren_depth -= 1;
                }
                "[" => bracket_depth += 1,
                "]" => {
                    if bracket_depth == 0 {
                        outline.has_syntax_errors = true;
                        return outline;
                    }
                    bracket_depth -= 1;
                }
                "{" => {
                    brace_depth += 1;
                    item_has_body = true;
                }
                "}" => {
                    if brace_depth == 0 {
                        outline.has_syntax_errors = true;
                        return outline;
                    }
                    brace_depth -= 1;
                }
                _ => {}
            }
            let is_terminator = brace_depth == 0
                && paren_depth == 0
                && bracket_depth == 0
                && ((tok.text == ";" && !item_has_body) || (tok.text == "}" && item_has_body));
            item_tokens.push(tok);
            if is_terminator {
                let start = item_start_line.take().unwrap_or(line);
                let leading = item_leading_start.take().unwrap_or(start);
                flush_item(
                    &mut outline,
                    &mut item_tokens,
                    &mut item_attrs,
                    start,
                    leading,
                    line,
                );
                item_has_body = false;
            }
        }

        if brace_depth != 0 || paren_depth != 0 || bracket_depth != 0 {
            outline.has_syntax_errors = true;
            return outline;
        }
        if let Some(start) = item_start_line.take() {
            let leading = item_leading_start.take().unwrap_or(start);
            flush_item(
                &mut outline,
                &mut item_tokens,
                &mut item_attrs,
                start,
                leading,
                line,
            );
        }
        outline
    }

    fn build_statement(
        tokens: &[Token],
        attrs: &[String],
        start_line: u32,
        leading_start_line: u32,
        end_line: u32,
    ) -> Statement {
        let mut digest_hash = Sha256::new();
        for attr in attrs {
            digest_hash.update(attr.as_bytes());
            digest_hash.update([0u8]);
        }
        for token in tokens {
            digest_hash.update(token.text.as_bytes());
            digest_hash.update([0u8]);
        }
        let digest = format!("sha256:{:x}", digest_hash.finalize());

        let has_cfg = attrs.iter().any(|attr| is_cfg_attr(attr));
        let is_test = attrs.iter().any(|attr| is_test_attr(attr));

        let mut idx = 0usize;
        let mut is_pub = false;
        if tokens.get(idx).is_some_and(|t| t.text == "pub") {
            idx += 1;
            if tokens.get(idx).is_some_and(|t| t.text == "(") {
                let mut depth = 1usize;
                idx += 1;
                while idx < tokens.len() && depth > 0 {
                    if tokens[idx].text == "(" {
                        depth += 1;
                    } else if tokens[idx].text == ")" {
                        depth -= 1;
                    }
                    idx += 1;
                }
            } else {
                is_pub = true;
            }
        }
        while tokens.get(idx).is_some_and(|t| {
            matches!(t.text.as_str(), "async" | "unsafe" | "const" | "default")
        }) {
            if tokens[idx].text == "const"
                && tokens.get(idx + 1).is_some_and(|t| t.text != "fn")
            {
                break;
            }
            idx += 1;
        }
        if tokens.get(idx).is_some_and(|t| t.text == "extern") {
            idx += 1;
            if tokens.get(idx).is_some_and(|t| t.text.starts_with('"')) {
                idx += 1;
            }
        }

        let kw = tokens.get(idx).map(|t| t.text.as_str()).unwrap_or("");
        let (kind, names, has_pub_method) = match kw {
            "fn" => {
                let name = next_ident(tokens, idx + 1);
                let kind = if is_test { "test" } else { "function" };
                (kind, name.into_iter().collect(), false)
            }
            "struct" | "trait" | "type" | "union" => {
                let name = next_ident(tokens, idx + 1);
                ("type", name.into_iter().collect(), false)
            }
            "enum" => {
                let name = next_ident(tokens, idx + 1);
                ("enum", name.into_iter().collect(), false)
            }
            "mod" => {
                let name = next_ident(tokens, idx + 1);
                ("module", name.into_iter().collect(), false)
            }
            "const" | "static" => {
                let name = next_ident(tokens, idx + 1);
                ("variable", name.into_iter().collect(), false)
            }
            "use" => {
                let name = next_ident(tokens, idx + 1);
                ("import", name.into_iter().collect(), false)
            }
            "impl" => {
                let impl_name = impl_label(tokens, idx + 1);
                let pub_method = impl_has_pub_method(tokens, idx + 1);
                ("symbol", impl_name.into_iter().collect(), pub_method)
            }
            _ => ("statement", Vec::new(), false),
        };
        let exported = !is_test && !has_cfg && (is_pub || has_pub_method);
        Statement {
            kind: kind.to_owned(),
            start_line,
            end_line,
            leading_start_line,
            declared_names: names,
            exported,
            digest,
            test_context: is_test || attrs.iter().any(|a| is_cfg_test_attr(a)),
        }
    }

    fn next_ident(tokens: &[Token], idx: usize) -> Option<String> {
        let tok = tokens.get(idx)?;
        if tok.text == "mut" {
            return next_ident(tokens, idx + 1);
        }
        tok.text
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            .then(|| tok.text.clone())
    }

    fn impl_label(tokens: &[Token], mut idx: usize) -> Option<String> {
        if tokens.get(idx).is_some_and(|t| t.text == "<") {
            let mut depth = 1usize;
            idx += 1;
            while idx < tokens.len() && depth > 0 {
                if tokens[idx].text == "<" {
                    depth += 1;
                } else if tokens[idx].text == ">" {
                    depth -= 1;
                }
                idx += 1;
            }
        }
        let mut parts = Vec::new();
        while idx < tokens.len() && !matches!(tokens[idx].text.as_str(), "{" | "where" | "<") {
            parts.push(tokens[idx].text.as_str());
            idx += 1;
        }
        if parts.is_empty() {
            None
        } else {
            Some(format!("impl {}", parts.join(" ")))
        }
    }

    fn impl_has_pub_method(tokens: &[Token], start: usize) -> bool {
        let Some(open) = tokens[start..].iter().position(|t| t.text == "{") else {
            return false;
        };
        let mut depth = 1usize;
        let mut i = start + open + 1;
        while i < tokens.len() && depth > 0 {
            if tokens[i].text == "{" {
                depth += 1;
            } else if tokens[i].text == "}" {
                depth -= 1;
            } else if depth == 1 && tokens[i].text == "pub" {
                let next = tokens.get(i + 1).map(|t| t.text.as_str());
                if next != Some("(") {
                    let mut j = i + 1;
                    while tokens
                        .get(j)
                        .is_some_and(|t| matches!(t.text.as_str(), "async" | "unsafe" | "const"))
                    {
                        j += 1;
                    }
                    if tokens.get(j).is_some_and(|t| t.text == "fn") {
                        return true;
                    }
                }
            }
            i += 1;
        }
        false
    }

    fn is_cfg_attr(attr: &str) -> bool {
        let inner = attr
            .trim_start_matches("#!")
            .trim_start_matches('#')
            .trim_start()
            .trim_start_matches('[')
            .trim_start();
        inner.starts_with("cfg(")
            || inner.starts_with("cfg ")
            || inner.starts_with("cfg_attr(")
            || inner.starts_with("cfg_attr ")
    }

    fn is_cfg_test_attr(attr: &str) -> bool {
        let compact: String = attr.chars().filter(|c| !c.is_ascii_whitespace()).collect();
        compact.contains("cfg(test)") || compact.contains("cfg(all(test")
    }

    fn is_test_attr(attr: &str) -> bool {
        let compact: String = attr.chars().filter(|c| !c.is_ascii_whitespace()).collect();
        compact == "#[test]" || compact.contains("::test]") || is_cfg_test_attr(attr)
    }

    fn is_marker_comment(text: &str) -> bool {
        let lower = text.to_ascii_lowercase();
        ["@capability", "@invariant", "@contract", "@risk", "@boundedcontext", "@tag"]
            .iter()
            .any(|marker| lower.contains(marker))
    }
}

mod graph {
    use super::outline::{self, FileOutline};
    use super::surface::{self, SurfaceMap};
    use super::{
        LoadedIndex, MAX_DISTANCE, MAX_TARGETS, Side, SideRevisions, cmp_utf16, dedup_sort_utf16,
        read_side,
    };
    use semctx_observed_diff::{DiffFile, DiffHunk, DiffStatus, ParsedDiffChanges, UnscopedReason};
    use serde_json::{Map, Value, json};
    use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
    use std::path::Path;

    pub(super) struct ChangedFileEntry {
        pub(super) path: String,
        old_path: Option<String>,
        status: &'static str,
        hunks: usize,
        pub(super) coverage: Option<Value>,
    }

    impl ChangedFileEntry {
        pub(super) fn into_json(self) -> Value {
            let mut obj = Map::new();
            obj.insert("path".to_owned(), json!(self.path));
            if let Some(old_path) = self.old_path {
                obj.insert("oldPath".to_owned(), json!(old_path));
            }
            obj.insert("status".to_owned(), json!(self.status));
            obj.insert("hunks".to_owned(), json!(self.hunks));
            if let Some(coverage) = self.coverage {
                obj.insert("coverage".to_owned(), coverage);
            }
            Value::Object(obj)
        }
    }

    pub(super) struct CoreReport {
        pub(super) files: Vec<Value>,
        pub(super) coverage_summary: Value,
        pub(super) units: Vec<Value>,
        pub(super) directly_affected: Vec<Value>,
        pub(super) transitively_affected: Vec<Value>,
        pub(super) possibly_affected: Vec<Value>,
        pub(super) exposed_claims: Vec<Value>,
        pub(super) surfaces: Option<Value>,
        pub(super) blast_radius: Value,
        pub(super) unresolved: Vec<Value>,
    }

    #[derive(Clone, Debug)]
    struct Unit {
        id: String,
        kind: String,
        file: String,
        side: Side,
        lines: BTreeSet<u32>,
        names: BTreeSet<String>,
        declaration_kind: Option<String>,
        exported: Option<bool>,
        behavioral: bool,
    }

    #[derive(Clone, Debug)]
    struct Step {
        relation: &'static str,
        from: String,
        to: String,
        evidence: Option<(String, Option<u64>)>,
    }

    impl Step {
        fn to_json(&self) -> Value {
            let mut obj = Map::new();
            obj.insert("relation".to_owned(), json!(self.relation));
            obj.insert("from".to_owned(), json!(self.from));
            obj.insert("to".to_owned(), json!(self.to));
            if let Some((file, line)) = &self.evidence {
                let mut ev = Map::new();
                ev.insert("file".to_owned(), json!(file));
                if let Some(line) = line {
                    ev.insert("line".to_owned(), json!(line));
                }
                obj.insert("evidence".to_owned(), Value::Object(ev));
            }
            Value::Object(obj)
        }
    }

    #[derive(Clone, Debug)]
    struct Target {
        id: String,
        kind: String,
        name: String,
        file: Option<String>,
        distance: usize,
        reason: &'static str,
        via: Vec<Step>,
    }

    #[derive(Clone)]
    struct OutcomeInfo {
        outcome: String,
        reasons: Vec<String>,
        dialect: Option<String>,
    }

    struct PackageInfo {
        root: String,
        identity: String,
    }

    pub(super) fn language_of(path: &str) -> &'static str {
        match path.rsplit('.').next().map(|s| s.to_ascii_lowercase()).as_deref() {
            Some("rs") => "rust",
            Some("ts" | "tsx" | "mts" | "cts") => "typescript",
            Some("js" | "jsx" | "mjs" | "cjs") => "javascript",
            Some("py" | "pyi") => "python",
            Some("md" | "mdx") => "markdown",
            Some("sql") => "sql",
            _ => "unknown",
        }
    }

    pub(super) fn changed_files_from_diff(
        diff: &ParsedDiffChanges,
        untracked: &[String],
    ) -> Vec<ChangedFileEntry> {
        let mut by_path: BTreeMap<String, ChangedFileEntry> = BTreeMap::new();
        for file in &diff.files {
            by_path.insert(
                file.path.clone(),
                ChangedFileEntry {
                    path: file.path.clone(),
                    old_path: file.old_path.clone(),
                    status: match file.status {
                        DiffStatus::Added => "added",
                        DiffStatus::Deleted => "deleted",
                        DiffStatus::Modified => "modified",
                        DiffStatus::Renamed => "renamed",
                    },
                    hunks: file.hunks.len(),
                    coverage: None,
                },
            );
        }
        for block in &diff.unscoped {
            if block.reason == UnscopedReason::RenameOnly && block.paths.len() == 2 {
                by_path.insert(
                    block.paths[1].clone(),
                    ChangedFileEntry {
                        path: block.paths[1].clone(),
                        old_path: Some(block.paths[0].clone()),
                        status: "renamed",
                        hunks: 0,
                        coverage: None,
                    },
                );
                continue;
            }
            let status = match block.reason {
                UnscopedReason::Binary => "binary",
                UnscopedReason::ModeOnly => "mode_only",
                UnscopedReason::EmptyAdded => "added",
                UnscopedReason::EmptyDeleted => "deleted",
                _ => "unrecognized",
            };
            for path in &block.paths {
                by_path.entry(path.clone()).or_insert_with(|| ChangedFileEntry {
                    path: path.clone(),
                    old_path: None,
                    status,
                    hunks: 0,
                    coverage: None,
                });
            }
        }
        for path in untracked {
            by_path.entry(path.clone()).or_insert_with(|| ChangedFileEntry {
                path: path.clone(),
                old_path: None,
                status: "untracked",
                hunks: 0,
                coverage: None,
            });
        }
        let mut entries: Vec<ChangedFileEntry> = by_path.into_values().collect();
        entries.sort_by(|a, b| cmp_utf16(&a.path, &b.path));
        entries
    }

    fn is_symbol_kind(kind: &str) -> bool {
        matches!(kind, "function" | "class" | "interface" | "type" | "enum" | "symbol")
    }

    fn is_container_kind(kind: &str) -> bool {
        matches!(kind, "module" | "test" | "document" | "migration")
    }

    fn tier_rank(tier: &str) -> u8 {
        match tier {
            "changed" => 0,
            "direct" => 1,
            "transitive" => 2,
            "possible" => 3,
            _ => 4,
        }
    }

    fn strongest<'a>(a: &'a str, b: &'a str) -> &'a str {
        if tier_rank(a) <= tier_rank(b) { a } else { b }
    }

    fn parse_symbol_scope_name(id: &str) -> Option<(Vec<String>, String)> {
        let rest = id.strip_prefix("sym:")?;
        let (_, rest) = rest.split_once(':')?;
        let (_, qualified) = rest.split_once(':')?;
        let base = qualified.split('#').next().unwrap_or(qualified);
        let parts: Vec<&str> = base.split('.').collect();
        let name = (*parts.last()?).to_owned();
        let scope = parts[..parts.len() - 1]
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
        Some((scope, name))
    }

    fn is_collision(id: &str, collision_bases: &BTreeSet<String>) -> bool {
        let base = match (id.rfind('#'), id.rfind(':')) {
            (Some(hash), Some(colon)) if hash > colon => &id[..hash],
            _ => id,
        };
        collision_bases.contains(base)
    }

    fn workspace_packages(plane: &Value) -> Vec<PackageInfo> {
        let Some(nodes) = plane["workspace"]["nodes"].as_array() else {
            return Vec::new();
        };
        let mut pkgs: Vec<PackageInfo> = nodes
            .iter()
            .filter(|n| n["kind"] == "package")
            .filter_map(|n| {
                let root = n["root"].as_str()?;
                let identity = n["identity"].as_str()?;
                if root.is_empty() || root == "." {
                    return None;
                }
                Some(PackageInfo {
                    root: root.to_owned(),
                    identity: identity.to_owned(),
                })
            })
            .collect();
        pkgs.sort_by(|a, b| cmp_utf16(&a.root, &b.root));
        pkgs
    }

    fn package_of<'a>(packages: &'a [PackageInfo], file: Option<&str>) -> Option<&'a PackageInfo> {
        let file = file?;
        packages
            .iter()
            .filter(|pkg| file == pkg.root || file.starts_with(&format!("{}/", pkg.root)))
            .max_by_key(|pkg| pkg.root.len())
    }

    fn spans_of(node: &Value) -> Vec<(u32, u32)> {
        node["evidence"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|ev| {
                let start = ev["startLine"].as_u64()? as u32;
                let end = ev["endLine"].as_u64().map_or(start, |v| v as u32);
                Some((start, end))
            })
            .collect()
    }

    fn hunk_touches_span(hunk: &DiffHunk, span: (u32, u32), side: Side) -> bool {
        let range = match side {
            Side::Old => hunk.old,
            Side::New => hunk.new,
        };
        if range.lines == 0 {
            return span.0 <= range.start && range.start <= span.1;
        }
        let end = range.start.saturating_add(range.lines - 1);
        range.start <= span.1 && span.0 <= end
    }

    fn lines_to_spans(lines: &BTreeSet<u32>) -> Vec<Value> {
        let mut out = Vec::new();
        let mut iter = lines.iter().copied();
        let Some(mut start) = iter.next() else {
            return out;
        };
        let mut end = start;
        for line in iter {
            if line == end + 1 {
                end = line;
            } else {
                out.push(json!({"start": start, "end": end}));
                start = line;
                end = line;
            }
        }
        out.push(json!({"start": start, "end": end}));
        out
    }

    fn step_from_edge(relation: &'static str, from: &str, to: &str, edge: &Value) -> Step {
        let evidence = edge["evidence"].as_array().and_then(|arr| arr.first()).and_then(|ev| {
            let file = ev["filePath"].as_str()?.to_owned();
            let line = ev["startLine"].as_u64();
            Some((file, line))
        });
        Step {
            relation,
            from: from.to_owned(),
            to: to.to_owned(),
            evidence,
        }
    }

    fn insert_unit(units: &mut BTreeMap<String, Unit>, unit: Unit) {
        let key = format!("{}\0{}\0{}", unit.kind, unit.id, unit.side.as_str());
        if let Some(existing) = units.get_mut(&key) {
            existing.lines.extend(unit.lines);
            existing.names.extend(unit.names);
            existing.behavioral |= unit.behavioral;
            if unit.exported == Some(true) {
                existing.exported = Some(true);
            }
            return;
        }
        units.insert(key, unit);
    }

    fn gap(code: &str, scope: &str, file: Option<&str>, node_id: Option<&str>, detail: String, affects: &str) -> Value {
        let mut obj = Map::new();
        obj.insert("code".to_owned(), json!(code));
        obj.insert("scope".to_owned(), json!(scope));
        if let Some(file) = file {
            obj.insert("file".to_owned(), json!(file));
        }
        if let Some(node_id) = node_id {
            obj.insert("nodeId".to_owned(), json!(node_id));
        }
        obj.insert("detail".to_owned(), json!(detail));
        obj.insert("affects".to_owned(), json!(affects));
        Value::Object(obj)
    }

    fn sort_unresolved(entries: Vec<Value>) -> Vec<Value> {
        let mut seen = BTreeSet::new();
        let mut out = Vec::new();
        for entry in entries {
            let key = format!(
                "{}\0{}\0{}\0{}\0{}",
                entry["code"].as_str().unwrap_or(""),
                entry["scope"].as_str().unwrap_or(""),
                entry["file"].as_str().unwrap_or(""),
                entry["nodeId"].as_str().unwrap_or(""),
                entry["detail"].as_str().unwrap_or(""),
            );
            if seen.insert(key) {
                out.push(entry);
            }
        }
        out.sort_by(|a, b| {
            cmp_utf16(
                a["code"].as_str().unwrap_or(""),
                b["code"].as_str().unwrap_or(""),
            )
            .then_with(|| {
                cmp_utf16(
                    a["scope"].as_str().unwrap_or(""),
                    b["scope"].as_str().unwrap_or(""),
                )
            })
            .then_with(|| {
                cmp_utf16(
                    a["file"].as_str().unwrap_or(""),
                    b["file"].as_str().unwrap_or(""),
                )
            })
            .then_with(|| {
                cmp_utf16(
                    a["nodeId"].as_str().unwrap_or(""),
                    b["nodeId"].as_str().unwrap_or(""),
                )
            })
        });
        out
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn compute(
        root: &Path,
        diff: &ParsedDiffChanges,
        untracked: &[String],
        revisions: &SideRevisions,
        committed_side: Side,
        config: &Value,
        index: &LoadedIndex,
        surfaces: Option<&SurfaceMap>,
    ) -> CoreReport {
        let mut rust_outcomes: BTreeMap<String, OutcomeInfo> = BTreeMap::new();
        let mut other_outcomes: BTreeMap<String, (String, OutcomeInfo)> = BTreeMap::new();
        if let Some(ledger) = index.plane["sidecar"]["discoveryLedger"].as_array() {
            for entry in ledger {
                if entry["selectionDecision"] != "selected" {
                    continue;
                }
                let lang = entry["scope"]["language"].as_str().unwrap_or("");
                let outcome = entry["analysisOutcome"].as_str().unwrap_or("").to_owned();
                let reasons: Vec<String> = entry["analysisReasons"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect();
                let dialect = entry["scope"]["dialectVersion"].as_str().map(str::to_owned);
                let info = OutcomeInfo {
                    outcome,
                    reasons,
                    dialect,
                };
                if let Some(paths) = entry["scope"]["selectedPaths"].as_array() {
                    for path in paths.iter().filter_map(Value::as_str) {
                        if lang == "rust" {
                            rust_outcomes.insert(path.to_owned(), info.clone());
                        } else if matches!(lang, "typescript" | "javascript") {
                            other_outcomes.insert(path.to_owned(), (lang.to_owned(), info.clone()));
                        }
                    }
                }
            }
        }

        let eligible_rust = |path: &str| -> bool {
            language_of(path) == "rust"
                && config["languages"]["rust"] == "on"
                && rust_outcomes.get(path).is_some_and(|info| {
                    info.outcome == "analyzed"
                        && matches!(info.dialect.as_deref(), Some("2018" | "2021" | "2024"))
                })
        };
        let has_call_edges = |path: &str| -> bool {
            eligible_rust(path)
                && config.get("rust").is_some()
                && rust_outcomes
                    .get(path)
                    .is_some_and(|info| info.reasons.is_empty())
        };

        let mut nodes_by_id: BTreeMap<String, &Value> = BTreeMap::new();
        let mut nodes_by_file: BTreeMap<String, Vec<&Value>> = BTreeMap::new();
        let mut collision_bases: BTreeSet<String> = BTreeSet::new();
        let mut unsupported_files: BTreeSet<String> = BTreeSet::new();

        for node in index.facts["graph"]["nodes"].as_array().into_iter().flatten() {
            let Some(id) = node["id"].as_str() else {
                continue;
            };
            if let Some(path) = node["filePath"].as_str()
                && language_of(path) == "rust"
                && !eligible_rust(path)
            {
                unsupported_files.insert(path.to_owned());
                continue;
            }
            if let (Some(hash), Some(colon)) = (id.rfind('#'), id.rfind(':'))
                && hash > colon
            {
                collision_bases.insert(id[..hash].to_owned());
            }
            nodes_by_id.insert(id.to_owned(), node);
            if let Some(path) = node["filePath"].as_str() {
                nodes_by_file.entry(path.to_owned()).or_default().push(node);
            }
        }
        for (path, info) in &rust_outcomes {
            if !eligible_rust(path) || info.outcome != "analyzed" {
                unsupported_files.insert(path.clone());
            }
        }

        let mut in_edges: HashMap<(String, String), Vec<&Value>> = HashMap::new();
        let mut out_edges: HashMap<(String, String), Vec<&Value>> = HashMap::new();
        for edge in index.facts["graph"]["edges"].as_array().into_iter().flatten() {
            let (Some(from), Some(to), Some(kind)) = (
                edge["from"].as_str(),
                edge["to"].as_str(),
                edge["kind"].as_str(),
            ) else {
                continue;
            };
            if !nodes_by_id.contains_key(from) || !nodes_by_id.contains_key(to) {
                continue;
            }
            in_edges
                .entry((to.to_owned(), kind.to_owned()))
                .or_default()
                .push(edge);
            out_edges
                .entry((from.to_owned(), kind.to_owned()))
                .or_default()
                .push(edge);
        }

        let mut unresolved = Vec::new();
        let mut units: BTreeMap<String, Unit> = BTreeMap::new();
        let mut moved_or_deleted_containers: Vec<&Value> = Vec::new();
        let mut indexed_files: BTreeSet<String> = nodes_by_file.keys().cloned().collect();

        for block in &diff.unscoped {
            match block.reason {
                UnscopedReason::Binary => {
                    for path in &block.paths {
                        unresolved.push(gap(
                            "CHANGED_PATH_NOT_ANALYZED",
                            "file",
                            Some(path),
                            None,
                            "binary change: content is not analysable".to_owned(),
                            "reach",
                        ));
                    }
                }
                UnscopedReason::ModeOnly => {
                    for path in &block.paths {
                        unresolved.push(gap(
                            "METADATA_ONLY_CHANGE",
                            "file",
                            Some(path),
                            None,
                            "file mode changed without a content change".to_owned(),
                            "none",
                        ));
                    }
                }
                UnscopedReason::EmptyDeleted => {
                    for path in &block.paths {
                        if committed_side == Side::Old {
                            if let Some(container) = nodes_by_file
                                .get(path)
                                .and_then(|ns| ns.iter().copied().find(|n| is_container_kind(n["kind"].as_str().unwrap_or(""))))
                            {
                                moved_or_deleted_containers.push(container);
                            } else {
                                unresolved.push(gap(
                                    "CHANGED_PATH_NOT_ANALYZED",
                                    "file",
                                    Some(path),
                                    None,
                                    "deleted file the index holds no facts for".to_owned(),
                                    "reach",
                                ));
                            }
                        } else {
                            unresolved.push(gap(
                                "REMOVED_PATH_NOT_INDEXED",
                                "file",
                                Some(path),
                                None,
                                "deleted file: the index describes the head only".to_owned(),
                                "reach",
                            ));
                        }
                    }
                }
                UnscopedReason::RenameOnly if block.paths.len() == 2 => {
                    let from = &block.paths[0];
                    let to = &block.paths[1];
                    if committed_side == Side::Old {
                        if let Some(container) = nodes_by_file
                            .get(from)
                            .and_then(|ns| ns.iter().copied().find(|n| is_container_kind(n["kind"].as_str().unwrap_or(""))))
                        {
                            moved_or_deleted_containers.push(container);
                        }
                    } else {
                        unresolved.push(gap(
                            "RENAMED_PATH_DEPENDENTS_NOT_VISIBLE",
                            "file",
                            Some(to),
                            None,
                            format!("renamed from {from}: dependents naming the old path are not visible"),
                            "reach",
                        ));
                    }
                }
                UnscopedReason::Unrecognized => {
                    unresolved.push(gap(
                        "UNRECOGNIZED_DIFF_BLOCK",
                        if block.paths.len() == 1 { "file" } else { "run" },
                        if block.paths.len() == 1 { Some(&block.paths[0]) } else { None },
                        None,
                        "a diff block without content headers could not be classified".to_owned(),
                        "reach",
                    ));
                }
                _ => {}
            }
        }
        for path in untracked {
            unresolved.push(gap(
                "UNTRACKED_PATH_NOT_DIFFED",
                "file",
                Some(path),
                None,
                "untracked file: neither the diff nor the index describes it".to_owned(),
                "none",
            ));
        }

        let mut file_containers: BTreeMap<String, &Value> = BTreeMap::new();
        for file in &diff.files {
            attribute_file(
                root,
                file,
                revisions,
                committed_side,
                &nodes_by_file,
                &mut file_containers,
                &mut moved_or_deleted_containers,
                &mut units,
                &mut unresolved,
                &mut indexed_files,
            );
        }

        let unit_list: Vec<Unit> = units.values().cloned().collect();
        let changed_node_ids: BTreeSet<String> = unit_list
            .iter()
            .filter(|u| u.behavioral && matches!(u.kind.as_str(), "symbol" | "file" | "module_statement"))
            .map(|u| u.id.clone())
            .collect();

        let mut targets: BTreeMap<String, (String, Target)> = BTreeMap::new();
        let record_target = |targets: &mut BTreeMap<String, (String, Target)>,
                             changed: &BTreeSet<String>,
                             tier: &str,
                             draft: Target|
         -> bool {
            if changed.contains(&draft.id) {
                return false;
            }
            if let Some((existing_tier, existing)) = targets.get(&draft.id) {
                if tier_rank(tier) < tier_rank(existing_tier)
                    || (tier == existing_tier && draft.distance < existing.distance)
                {
                    targets.insert(draft.id.clone(), (tier.to_owned(), draft));
                    return true;
                }
                return false;
            }
            targets.insert(draft.id.clone(), (tier.to_owned(), draft));
            true
        };

        let mut changed_symbol_ids: Vec<String> = unit_list
            .iter()
            .filter(|u| u.kind == "symbol" && u.behavioral)
            .map(|u| u.id.clone())
            .collect();
        dedup_sort_utf16(&mut changed_symbol_ids);

        for id in &changed_symbol_ids {
            let mut callers = in_edges
                .get(&(id.clone(), "calls".to_owned()))
                .cloned()
                .unwrap_or_default();
            callers.sort_by(|a, b| cmp_utf16(a["from"].as_str().unwrap_or(""), b["from"].as_str().unwrap_or("")));
            for edge in callers {
                let Some(from_id) = edge["from"].as_str() else {
                    continue;
                };
                let Some(caller) = nodes_by_id.get(from_id) else {
                    continue;
                };
                record_target(
                    &mut targets,
                    &changed_node_ids,
                    "direct",
                    Target {
                        id: from_id.to_owned(),
                        kind: caller["kind"].as_str().unwrap_or("").to_owned(),
                        name: caller["name"].as_str().unwrap_or("").to_owned(),
                        file: caller["filePath"].as_str().map(str::to_owned),
                        distance: 1,
                        reason: "CALLS_CHANGED",
                        via: vec![step_from_edge("called_by", id, from_id, edge)],
                    },
                );
            }
            let mut tests = out_edges
                .get(&(id.clone(), "tested_by".to_owned()))
                .cloned()
                .unwrap_or_default();
            tests.sort_by(|a, b| cmp_utf16(a["to"].as_str().unwrap_or(""), b["to"].as_str().unwrap_or("")));
            for edge in tests {
                let Some(to_id) = edge["to"].as_str() else {
                    continue;
                };
                let Some(test) = nodes_by_id.get(to_id) else {
                    continue;
                };
                record_target(
                    &mut targets,
                    &changed_node_ids,
                    "direct",
                    Target {
                        id: to_id.to_owned(),
                        kind: test["kind"].as_str().unwrap_or("").to_owned(),
                        name: test["name"].as_str().unwrap_or("").to_owned(),
                        file: test["filePath"].as_str().map(str::to_owned),
                        distance: 1,
                        reason: "TEST_IMPORTS_CHANGED_BY_NAME",
                        via: vec![step_from_edge("tested_by", id, to_id, edge)],
                    },
                );
            }
        }

        let mut frontier: VecDeque<Target> = targets
            .values()
            .filter(|(_, t)| is_symbol_kind(&t.kind))
            .map(|(_, t)| t.clone())
            .collect();
        let mut frontier_sorted: Vec<Target> = frontier.drain(..).collect();
        frontier_sorted.sort_by(|a, b| cmp_utf16(&a.id, &b.id));
        frontier.extend(frontier_sorted);

        let mut truncated_by_count = 0usize;
        let mut truncated_by_depth: BTreeSet<String> = BTreeSet::new();
        while let Some(current) = frontier.pop_front() {
            let mut callers = in_edges
                .get(&(current.id.clone(), "calls".to_owned()))
                .cloned()
                .unwrap_or_default();
            callers.sort_by(|a, b| cmp_utf16(a["from"].as_str().unwrap_or(""), b["from"].as_str().unwrap_or("")));
            let mut tests = out_edges
                .get(&(current.id.clone(), "tested_by".to_owned()))
                .cloned()
                .unwrap_or_default();
            tests.sort_by(|a, b| cmp_utf16(a["to"].as_str().unwrap_or(""), b["to"].as_str().unwrap_or("")));
            let has_pending = callers
                .iter()
                .filter_map(|e| e["from"].as_str())
                .any(|id| !targets.contains_key(id) && !changed_node_ids.contains(id))
                || tests
                    .iter()
                    .filter_map(|e| e["to"].as_str())
                    .any(|id| !targets.contains_key(id) && !changed_node_ids.contains(id));
            if !has_pending {
                continue;
            }
            if current.distance >= MAX_DISTANCE {
                truncated_by_depth.insert(current.id.clone());
                continue;
            }
            for edge in callers {
                let Some(from_id) = edge["from"].as_str() else {
                    continue;
                };
                if targets.contains_key(from_id) || changed_node_ids.contains(from_id) {
                    continue;
                }
                if targets.len() >= MAX_TARGETS {
                    truncated_by_count += 1;
                    continue;
                }
                let Some(caller) = nodes_by_id.get(from_id) else {
                    continue;
                };
                let mut via = current.via.clone();
                via.push(step_from_edge("called_by", &current.id, from_id, edge));
                let draft = Target {
                    id: from_id.to_owned(),
                    kind: caller["kind"].as_str().unwrap_or("").to_owned(),
                    name: caller["name"].as_str().unwrap_or("").to_owned(),
                    file: caller["filePath"].as_str().map(str::to_owned),
                    distance: current.distance + 1,
                    reason: "CALLS_AFFECTED",
                    via,
                };
                if record_target(&mut targets, &changed_node_ids, "transitive", draft.clone())
                    && is_symbol_kind(&draft.kind)
                {
                    frontier.push_back(draft);
                }
            }
            for edge in tests {
                let Some(to_id) = edge["to"].as_str() else {
                    continue;
                };
                if targets.contains_key(to_id) || changed_node_ids.contains(to_id) {
                    continue;
                }
                if targets.len() >= MAX_TARGETS {
                    truncated_by_count += 1;
                    continue;
                }
                let Some(test) = nodes_by_id.get(to_id) else {
                    continue;
                };
                let mut via = current.via.clone();
                via.push(step_from_edge("tested_by", &current.id, to_id, edge));
                record_target(
                    &mut targets,
                    &changed_node_ids,
                    "transitive",
                    Target {
                        id: to_id.to_owned(),
                        kind: test["kind"].as_str().unwrap_or("").to_owned(),
                        name: test["name"].as_str().unwrap_or("").to_owned(),
                        file: test["filePath"].as_str().map(str::to_owned),
                        distance: current.distance + 1,
                        reason: "TEST_IMPORTS_AFFECTED_BY_NAME",
                        via,
                    },
                );
            }
        }
        if truncated_by_count > 0 {
            unresolved.push(gap(
                "TRAVERSAL_TRUNCATED",
                "run",
                None,
                None,
                format!("cause=count: {truncated_by_count} further dependents were not expanded after reaching maxTargets={MAX_TARGETS}"),
                "reach",
            ));
        }
        for id in truncated_by_depth {
            unresolved.push(gap(
                "TRAVERSAL_TRUNCATED",
                "node",
                None,
                Some(&id),
                format!("cause=depth: dependents beyond maxDistance={MAX_DISTANCE} were not expanded"),
                "reach",
            ));
        }

        let mut represented_files: BTreeSet<String> = unit_list
            .iter()
            .filter(|u| u.behavioral)
            .map(|u| u.file.clone())
            .collect();
        for (_, t) in targets.values() {
            if let Some(file) = &t.file {
                represented_files.insert(file.clone());
            }
        }

        let mut possible: BTreeMap<String, Target> = BTreeMap::new();
        let mut omitted_possible: BTreeSet<String> = BTreeSet::new();
        let container_of = |path: &str| -> Option<&Value> {
            nodes_by_file.get(path).and_then(|ns| {
                ns.iter()
                    .copied()
                    .find(|n| is_container_kind(n["kind"].as_str().unwrap_or("")))
            })
        };
        let add_importers = |possible: &mut BTreeMap<String, Target>,
                             omitted_possible: &mut BTreeSet<String>,
                             container: Option<&Value>,
                             from: &str,
                             reason: &'static str,
                             prefix: &[Step]|
         -> usize {
            let Some(container) = container else {
                return 0;
            };
            let Some(container_id) = container["id"].as_str() else {
                return 0;
            };
            let mut edges = in_edges
                .get(&(container_id.to_owned(), "imports".to_owned()))
                .cloned()
                .unwrap_or_default();
            edges.sort_by(|a, b| cmp_utf16(a["from"].as_str().unwrap_or(""), b["from"].as_str().unwrap_or("")));
            let mut count = 0usize;
            for edge in edges {
                let Some(importer_id) = edge["from"].as_str() else {
                    continue;
                };
                if importer_id == container_id {
                    continue;
                }
                let Some(importer) = nodes_by_id.get(importer_id) else {
                    continue;
                };
                count += 1;
                if changed_node_ids.contains(importer_id) || targets.contains_key(importer_id) {
                    continue;
                }
                let importer_kind = importer["kind"].as_str().unwrap_or("");
                if let Some(file) = importer["filePath"].as_str()
                    && represented_files.contains(file)
                    && !is_symbol_kind(importer_kind)
                {
                    continue;
                }
                let mut via = prefix.to_vec();
                via.push(step_from_edge("imported_by", from, importer_id, edge));
                let distance = via.len();
                if let Some(existing) = possible.get(importer_id) {
                    let prefers_moved = reason == "IMPORTS_MOVED_OR_DELETED_FILE"
                        && existing.reason != "IMPORTS_MOVED_OR_DELETED_FILE";
                    if distance < existing.distance || (distance == existing.distance && prefers_moved) {
                        possible.insert(
                            importer_id.to_owned(),
                            Target {
                                id: importer_id.to_owned(),
                                kind: importer_kind.to_owned(),
                                name: importer["name"].as_str().unwrap_or("").to_owned(),
                                file: importer["filePath"].as_str().map(str::to_owned),
                                distance,
                                reason,
                                via,
                            },
                        );
                    }
                    continue;
                }
                if possible.len() >= MAX_TARGETS {
                    omitted_possible.insert(importer_id.to_owned());
                    continue;
                }
                possible.insert(
                    importer_id.to_owned(),
                    Target {
                        id: importer_id.to_owned(),
                        kind: importer_kind.to_owned(),
                        name: importer["name"].as_str().unwrap_or("").to_owned(),
                        file: importer["filePath"].as_str().map(str::to_owned),
                        distance,
                        reason,
                        via,
                    },
                );
            }
            count
        };

        let mut sorted_units = unit_list.clone();
        sorted_units.sort_by(|a, b| cmp_utf16(&a.id, &b.id));
        for unit in &sorted_units {
            if !unit.behavioral {
                continue;
            }
            let container = container_of(&unit.file);
            match unit.kind.as_str() {
                "unclassified" => {
                    add_importers(
                        &mut possible,
                        &mut omitted_possible,
                        container,
                        &unit.id,
                        "IMPORTS_FILE_WITH_UNCLASSIFIED_CHANGE",
                        &[],
                    );
                }
                "module_statement" => {
                    let count = add_importers(
                        &mut possible,
                        &mut omitted_possible,
                        container,
                        &unit.id,
                        "IMPORTS_MODULE_EXECUTING_CHANGE",
                        &[],
                    );
                    if count > 0 {
                        unresolved.push(gap(
                            "REVERSE_REACH_NOT_MODELED",
                            "node",
                            Some(&unit.file),
                            Some(&unit.id),
                            "cause=module_initialization: importers run this module's top-level code; only its direct importers are listed (possible tier)".to_owned(),
                            "reach",
                        ));
                    }
                }
                "file" => {
                    add_importers(
                        &mut possible,
                        &mut omitted_possible,
                        container,
                        &unit.id,
                        "IMPORTS_FILE_OF_CHANGED_DECLARATION",
                        &[],
                    );
                }
                "symbol" | "declaration" | "removed_declaration" | "added_declaration" => {
                    if unit.exported == Some(false) {
                        continue;
                    }
                    let count = add_importers(
                        &mut possible,
                        &mut omitted_possible,
                        container,
                        &unit.id,
                        "IMPORTS_FILE_OF_CHANGED_DECLARATION",
                        &[],
                    );
                    let node = if unit.kind == "symbol" {
                        nodes_by_id.get(&unit.id).copied()
                    } else {
                        None
                    };
                    let has_edges = has_call_edges(&unit.file);
                    let modeled = node.is_some_and(|n| {
                        n["kind"] == "function" && has_edges && !is_collision(&unit.id, &collision_bases)
                    });
                    if !modeled && (count > 0 || !has_edges) {
                        let cause = if !has_edges {
                            "language_has_no_call_edges".to_owned()
                        } else if is_collision(&unit.id, &collision_bases) {
                            "ambiguous_identity".to_owned()
                        } else if let Some(node) = node {
                            format!("symbol_kind_{}", node["kind"].as_str().unwrap_or("unknown"))
                        } else {
                            "declaration".to_owned()
                        };
                        unresolved.push(gap(
                            "REVERSE_REACH_NOT_MODELED",
                            "node",
                            Some(&unit.file),
                            Some(&unit.id),
                            format!("cause={cause}: dependents outside this file are listed only as importers (possible tier)"),
                            "reach",
                        ));
                    }
                }
                _ => {}
            }
        }

        for container in moved_or_deleted_containers {
            let from = format!(
                "file:{}",
                container["filePath"]
                    .as_str()
                    .or_else(|| container["id"].as_str())
                    .unwrap_or("")
            );
            add_importers(
                &mut possible,
                &mut omitted_possible,
                Some(container),
                &from,
                "IMPORTS_MOVED_OR_DELETED_FILE",
                &[],
            );
        }

        for (_, target) in targets.values() {
            if !nodes_by_id.contains_key(&target.id) {
                continue;
            }
            if !is_symbol_kind(&target.kind) {
                continue;
            }
            let has_edges = target.file.as_deref().map_or(true, has_call_edges);
            let modeled = target.kind == "function"
                && has_edges
                && !is_collision(&target.id, &collision_bases);
            if modeled {
                continue;
            }
            let count = add_importers(
                &mut possible,
                &mut omitted_possible,
                target.file.as_deref().and_then(container_of),
                &target.id,
                "IMPORTS_FILE_OF_UNMODELED_DEPENDENCY",
                &target.via,
            );
            if count > 0 || !has_edges {
                let cause = if !has_edges {
                    "language_has_no_call_edges".to_owned()
                } else if is_collision(&target.id, &collision_bases) {
                    "ambiguous_identity".to_owned()
                } else {
                    format!("symbol_kind_{}", target.kind)
                };
                unresolved.push(gap(
                    "REVERSE_REACH_NOT_MODELED",
                    "node",
                    target.file.as_deref(),
                    Some(&target.id),
                    format!("cause={cause}: its dependents are listed only as importers (possible tier)"),
                    "reach",
                ));
            }
        }

        let partial_rust_files: BTreeSet<String> = rust_outcomes
            .iter()
            .filter(|(path, info)| eligible_rust(path) && !info.reasons.is_empty())
            .map(|(path, _)| path.clone())
            .collect();
        for path in &unsupported_files {
            if !partial_rust_files.contains(path) {
                unresolved.push(gap(
                    "RUST_ANALYSIS_INCOMPLETE",
                    "file",
                    Some(path),
                    None,
                    "The indexed source producer is disabled, missing, failed, or partial; no effective impact facts are admitted for this file.".to_owned(),
                    "reach",
                ));
            }
        }
        for path in &partial_rust_files {
            let reasons = rust_outcomes[path].reasons.join(", ");
            unresolved.push(gap(
                "RUST_ANALYSIS_PARTIAL",
                "file",
                Some(path),
                None,
                format!("Rust source structure is indexed with unresolved limits: {reasons}. Reverse reach is incomplete."),
                "reach",
            ));
        }
        if !omitted_possible.is_empty() {
            unresolved.push(gap(
                "POSSIBLE_TIER_TRUNCATED",
                "run",
                None,
                None,
                format!(
                    "{} possibly affected targets were omitted after reaching maxTargets={MAX_TARGETS}",
                    omitted_possible.len()
                ),
                "none",
            ));
        }

        let unresolved = sort_unresolved(unresolved);
        let complete = !unresolved.iter().any(|entry| entry["affects"] == "reach");
        let packages = workspace_packages(&index.plane);

        let decorate_target = |t: &Target| -> Value {
            let pkg = package_of(&packages, t.file.as_deref());
            let symbol_level = t.kind == "declaration" || is_symbol_kind(&t.kind);
            let names = [t.name.clone()];
            let s = surface::surfaces_for(
                surfaces,
                t.file.as_deref(),
                if symbol_level { Some(&names) } else { None },
            );
            let via: Vec<Value> = t.via.iter().map(Step::to_json).collect();
            let mut obj = Map::new();
            obj.insert("id".to_owned(), json!(t.id));
            obj.insert("kind".to_owned(), json!(t.kind));
            obj.insert("name".to_owned(), json!(t.name));
            if let Some(file) = &t.file {
                obj.insert("file".to_owned(), json!(file));
            }
            if let Some(pkg) = pkg {
                obj.insert("package".to_owned(), json!(pkg.identity));
            }
            if let Some(s) = s {
                obj.insert("surfaces".to_owned(), json!(s));
            }
            obj.insert("distance".to_owned(), json!(t.distance));
            obj.insert("reason".to_owned(), json!(t.reason));
            obj.insert("via".to_owned(), Value::Array(via));
            Value::Object(obj)
        };

        let mut direct: Vec<&Target> = targets
            .values()
            .filter(|(tier, _)| tier == "direct")
            .map(|(_, t)| t)
            .collect();
        direct.sort_by(|a, b| a.distance.cmp(&b.distance).then_with(|| cmp_utf16(&a.id, &b.id)));
        let mut transitive: Vec<&Target> = targets
            .values()
            .filter(|(tier, _)| tier == "transitive")
            .map(|(_, t)| t)
            .collect();
        transitive.sort_by(|a, b| a.distance.cmp(&b.distance).then_with(|| cmp_utf16(&a.id, &b.id)));
        let mut possible_list: Vec<&Target> = possible.values().collect();
        possible_list.sort_by(|a, b| a.distance.cmp(&b.distance).then_with(|| cmp_utf16(&a.id, &b.id)));

        let directly_affected: Vec<Value> = direct.iter().map(|t| decorate_target(t)).collect();
        let transitively_affected: Vec<Value> = transitive.iter().map(|t| decorate_target(t)).collect();
        let possibly_affected: Vec<Value> = possible_list.iter().map(|t| decorate_target(t)).collect();

        let mut unit_records: Vec<(Unit, Option<Vec<String>>)> = unit_list
            .into_iter()
            .map(|u| {
                let symbol_level = matches!(
                    u.kind.as_str(),
                    "symbol" | "declaration" | "doc_comment" | "added_declaration" | "removed_declaration"
                );
                let names_vec: Vec<String> = u.names.iter().cloned().collect();
                let s = surface::surfaces_for(
                    surfaces,
                    Some(&u.file),
                    if symbol_level && !names_vec.is_empty() {
                        Some(&names_vec)
                    } else {
                        None
                    },
                );
                (u, s)
            })
            .collect();
        unit_records.sort_by(|(a, _), (b, _)| {
            cmp_utf16(&a.file, &b.file)
                .then_with(|| cmp_utf16(&a.kind, &b.kind))
                .then_with(|| cmp_utf16(&a.id, &b.id))
        });

        let final_units: Vec<Value> = unit_records
            .iter()
            .map(|(u, s)| {
                let mut names: Vec<String> = u.names.iter().cloned().collect();
                names.sort_by(|a, b| cmp_utf16(a, b));
                let mut obj = Map::new();
                obj.insert("id".to_owned(), json!(u.id));
                obj.insert("kind".to_owned(), json!(u.kind));
                obj.insert("file".to_owned(), json!(u.file));
                obj.insert("side".to_owned(), json!(u.side.as_str()));
                obj.insert("lines".to_owned(), Value::Array(lines_to_spans(&u.lines)));
                obj.insert("names".to_owned(), json!(names));
                if let Some(dk) = &u.declaration_kind {
                    obj.insert("declarationKind".to_owned(), json!(dk));
                }
                if let Some(exported) = u.exported {
                    obj.insert("exported".to_owned(), json!(exported));
                }
                obj.insert("behavioral".to_owned(), json!(u.behavioral));
                if let Some(s) = s {
                    obj.insert("surfaces".to_owned(), json!(s));
                }
                Value::Object(obj)
            })
            .collect();

        let mut exposure: BTreeMap<String, &'static str> = BTreeMap::new();
        let expose = |map: &mut BTreeMap<String, &'static str>, id: &str, tier: &'static str| {
            let next = match map.get(id).copied() {
                Some(cur) => strongest(cur, tier),
                None => tier,
            };
            map.insert(id.to_owned(), next);
        };
        for id in &changed_node_ids {
            expose(&mut exposure, id, "changed");
        }
        for (u, _) in &unit_records {
            if u.behavioral
                && let Some(container) = file_containers.get(&u.file)
                && let Some(cid) = container["id"].as_str()
            {
                expose(&mut exposure, cid, "possible");
            }
        }
        for t in &direct {
            if nodes_by_id.contains_key(&t.id) {
                expose(&mut exposure, &t.id, "direct");
            }
        }
        for t in &transitive {
            if nodes_by_id.contains_key(&t.id) {
                expose(&mut exposure, &t.id, "transitive");
            }
        }
        for t in &possible_list {
            if nodes_by_id.contains_key(&t.id) {
                expose(&mut exposure, &t.id, "possible");
            }
        }
        for id in &omitted_possible {
            expose(&mut exposure, id, "possible");
        }

        let exposed_claims = compute_marker_claims(&nodes_by_id, &out_edges, &exposure, &unit_records);

        let surfaces_out = surfaces.map(|map| {
            let untruncated = complete && omitted_possible.is_empty();
            Value::Array(
                map.surfaces
                    .iter()
                    .map(|surface| {
                        let changed = unit_records
                            .iter()
                            .filter(|(u, s)| {
                                u.behavioral
                                    && s.as_ref().is_some_and(|list| list.contains(&surface.name))
                            })
                            .count();
                        let count_tier = |items: &[Value]| {
                            items
                                .iter()
                                .filter(|item| {
                                    item["surfaces"]
                                        .as_array()
                                        .is_some_and(|arr| arr.iter().any(|v| v == &json!(surface.name)))
                                })
                                .count()
                        };
                        let d = count_tier(&directly_affected);
                        let tr = count_tier(&transitively_affected);
                        let p = count_tier(&possibly_affected);
                        let exp = if changed > 0 {
                            "changed"
                        } else if d > 0 {
                            "direct"
                        } else if tr > 0 {
                            "transitive"
                        } else if p > 0 {
                            "possible"
                        } else if untruncated {
                            "not_reached"
                        } else {
                            "unknown"
                        };
                        let mut obj = Map::new();
                        obj.insert("name".to_owned(), json!(surface.name));
                        if let Some(description) = &surface.description {
                            obj.insert("description".to_owned(), json!(description));
                        }
                        obj.insert("exposure".to_owned(), json!(exp));
                        obj.insert(
                            "counts".to_owned(),
                            json!({"changed": changed, "direct": d, "transitive": tr, "possible": p}),
                        );
                        Value::Object(obj)
                    })
                    .collect(),
            )
        });

        let blast_radius = compute_blast_radius(
            &unit_records,
            &direct,
            &transitive,
            &possible_list,
            &directly_affected,
            &transitively_affected,
            &possibly_affected,
            omitted_possible.len(),
            &packages,
            complete,
            &unresolved,
        );

        let mut files = changed_files_from_diff(diff, untracked);
        let mut analyzed_count = 0u64;
        let mut not_analyzed_count = 0u64;
        let mut coverage_reasons: BTreeMap<String, u64> = BTreeMap::new();
        for file in &mut files {
            let language = language_of(&file.path);
            let bound_path = if committed_side == Side::Old {
                file.old_path.as_deref().unwrap_or(&file.path)
            } else {
                &file.path
            };
            let is_analyzed = if language == "rust" {
                eligible_rust(bound_path) && indexed_files.contains(bound_path)
            } else if let Some((_, info)) = other_outcomes.get(bound_path) {
                info.outcome == "analyzed" && indexed_files.contains(bound_path)
            } else {
                indexed_files.contains(bound_path)
            };
            if is_analyzed {
                analyzed_count += 1;
                file.coverage = Some(json!({
                    "status": "analyzed",
                    "language": language,
                }));
            } else {
                not_analyzed_count += 1;
                let reason = if file.status == "untracked" {
                    "UNTRACKED"
                } else if file.status == "binary" {
                    "BINARY"
                } else if file.status == "added" && committed_side == Side::Old {
                    "ADDED_NOT_INDEXED"
                } else if language == "rust" {
                    match rust_outcomes.get(bound_path).map(|i| i.outcome.as_str()) {
                        Some("disabled") => "LANGUAGE_DISABLED",
                        Some("failed") => "PRODUCER_FAILED",
                        Some("unsupported") => "LANGUAGE_UNSUPPORTED",
                        _ => "NOT_INDEXED",
                    }
                } else {
                    "NOT_INDEXED"
                };
                *coverage_reasons.entry(reason.to_owned()).or_insert(0) += 1;
                file.coverage = Some(json!({
                    "status": "not_analyzed",
                    "language": language,
                    "reason": reason,
                }));
            }
        }
        let coverage_summary = json!({
            "files": files.len(),
            "analyzed": analyzed_count,
            "notAnalyzed": not_analyzed_count,
            "reasons": coverage_reasons,
        });

        CoreReport {
            files: files.into_iter().map(|f| f.into_json()).collect(),
            coverage_summary,
            units: final_units,
            directly_affected,
            transitively_affected,
            possibly_affected,
            exposed_claims,
            surfaces: surfaces_out,
            blast_radius,
            unresolved,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn attribute_file<'a>(
        root: &Path,
        file: &DiffFile,
        revisions: &SideRevisions,
        side: Side,
        nodes_by_file: &BTreeMap<String, Vec<&'a Value>>,
        file_containers: &mut BTreeMap<String, &'a Value>,
        moved_or_deleted_containers: &mut Vec<&'a Value>,
        units: &mut BTreeMap<String, Unit>,
        unresolved: &mut Vec<Value>,
        indexed_files: &mut BTreeSet<String>,
    ) {
        let old_path = file.old_path.as_deref().unwrap_or(&file.path);
        let bound_path = if side == Side::Old { old_path } else { &file.path };
        let other_path = if side == Side::Old { &file.path } else { old_path };
        let nodes = nodes_by_file.get(bound_path).cloned().unwrap_or_default();

        if nodes.is_empty() {
            if side == Side::Old && file.status == DiffStatus::Added {
                unresolved.push(gap(
                    "ADDED_PATH_NOT_INDEXED",
                    "file",
                    Some(&file.path),
                    None,
                    "added file: the index describes the pre-change state, and no indexed edge points to it".to_owned(),
                    "none",
                ));
                if language_of(&file.path) == "rust" {
                    let rev = revisions.new.as_deref();
                    if let Some(text) = read_side(root, rev, &file.path) {
                        let out = outline::outline_rust(&text);
                        for stmt in out.statements {
                            let mut lines = BTreeSet::new();
                            for ln in stmt.start_line..=stmt.end_line {
                                lines.insert(ln);
                            }
                            let id = format!(
                                "decl:{}:{}",
                                file.path,
                                stmt.declared_names
                                    .first()
                                    .cloned()
                                    .unwrap_or_else(|| format!("{}@{}", stmt.kind, stmt.start_line))
                            );
                            insert_unit(
                                units,
                                Unit {
                                    id,
                                    kind: "added_declaration".to_owned(),
                                    file: file.path.clone(),
                                    side: Side::New,
                                    lines,
                                    names: stmt.declared_names.into_iter().collect(),
                                    declaration_kind: Some(stmt.kind),
                                    exported: Some(stmt.exported && !stmt.test_context),
                                    behavioral: true,
                                },
                            );
                        }
                    }
                }
            } else if side == Side::New && file.status == DiffStatus::Deleted {
                unresolved.push(gap(
                    "REMOVED_PATH_NOT_INDEXED",
                    "file",
                    Some(bound_path),
                    None,
                    "deleted file: the index describes the head only, so its former dependents are not visible".to_owned(),
                    "reach",
                ));
            } else {
                unresolved.push(gap(
                    "CHANGED_PATH_NOT_ANALYZED",
                    "file",
                    Some(bound_path),
                    None,
                    "the path is selected but the index holds no facts for it".to_owned(),
                    "reach",
                ));
            }
            return;
        }
        indexed_files.insert(bound_path.to_owned());
        let container = nodes
            .iter()
            .copied()
            .find(|n| is_container_kind(n["kind"].as_str().unwrap_or("")));
        if let Some(c) = container {
            file_containers.insert(bound_path.to_owned(), c);
        }
        if side == Side::Old
            && matches!(file.status, DiffStatus::Deleted | DiffStatus::Renamed)
            && let Some(c) = container
        {
            moved_or_deleted_containers.push(c);
        }
        let symbols: Vec<&Value> = nodes
            .iter()
            .copied()
            .filter(|n| is_symbol_kind(n["kind"].as_str().unwrap_or("")))
            .collect();

        let (bound_rev, other_rev) = match side {
            Side::Old => (Some(revisions.old.as_str()), revisions.new.as_deref()),
            Side::New => (revisions.new.as_deref(), Some(revisions.old.as_str())),
        };
        let bound_outline = (language_of(bound_path) == "rust")
            .then(|| read_side(root, bound_rev, bound_path))
            .flatten()
            .map(|text| outline::outline_rust(&text));
        let other_outline = (language_of(other_path) == "rust")
            .then(|| read_side(root, other_rev, other_path))
            .flatten()
            .map(|text| outline::outline_rust(&text));

        let exported_for = |node: &Value| -> Option<bool> {
            if let Some(exp) = node["exported"].as_bool() {
                return Some(exp);
            }
            let (scope, name) = parse_symbol_scope_name(node["id"].as_str()?)?;
            let outline = bound_outline.as_ref()?;
            if scope.is_empty() {
                return Some(outline.exported_names.contains(&name));
            }
            if !outline.exported_names.contains(&scope[0]) {
                return Some(false);
            }
            None
        };

        for hunk in &file.hunks {
            attribute_hunk(
                hunk,
                side,
                bound_path,
                container,
                &symbols,
                bound_outline.as_ref(),
                other_outline.as_ref(),
                &exported_for,
                units,
                unresolved,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn attribute_hunk(
        hunk: &DiffHunk,
        side: Side,
        bound_path: &str,
        container: Option<&Value>,
        symbols: &[&Value],
        bound_outline: Option<&FileOutline>,
        other_outline: Option<&FileOutline>,
        exported_for: &dyn Fn(&Value) -> Option<bool>,
        units: &mut BTreeMap<String, Unit>,
        unresolved: &mut Vec<Value>,
    ) {
        let (bound_range, other_range) = match side {
            Side::Old => (hunk.old, hunk.new),
            Side::New => (hunk.new, hunk.old),
        };
        let bound_span = if bound_range.lines == 0 {
            (bound_range.start, bound_range.start)
        } else {
            (
                bound_range.start,
                bound_range.start.saturating_add(bound_range.lines - 1),
            )
        };
        let other_span = (other_range.lines > 0).then(|| {
            (
                other_range.start,
                other_range.start.saturating_add(other_range.lines - 1),
            )
        });

        if let (Some(left), Some(right)) = (bound_outline, other_outline)
            && !left.has_syntax_errors
            && !right.has_syntax_errors
            && let Some(other_s) = other_span
        {
            let dir_hit = (bound_range.lines > 0
                && left
                    .directive_lines
                    .iter()
                    .any(|&ln| bound_span.0 <= ln && ln <= bound_span.1))
                || right
                    .directive_lines
                    .iter()
                    .any(|&ln| other_s.0 <= ln && ln <= other_s.1);
            if !dir_hit && bound_range.lines == 0 {
                let b_stmts: Vec<_> = left
                    .statements
                    .iter()
                    .filter(|s| s.leading_start_line <= bound_range.start && bound_range.start < s.end_line)
                    .collect();
                let o_stmts: Vec<_> = right
                    .statements
                    .iter()
                    .filter(|s| s.leading_start_line <= other_s.1 && other_s.0 <= s.end_line)
                    .collect();
                let same_code = !b_stmts.is_empty()
                    && b_stmts.len() == o_stmts.len()
                    && b_stmts.iter().zip(o_stmts.iter()).all(|(a, b)| {
                        let a_code = a.start_line <= bound_range.start && bound_range.start < a.end_line;
                        let b_code = b.start_line <= other_s.1 && other_s.0 <= b.end_line;
                        a.digest == b.digest
                            && a.kind == b.kind
                            && a.declared_names == b.declared_names
                            && a_code == b_code
                    });
                if same_code {
                    let mut lines = BTreeSet::new();
                    for ln in other_s.0..=other_s.1 {
                        lines.insert(ln);
                    }
                    let stmt = b_stmts[0];
                    let is_leading = stmt.leading_start_line <= bound_range.start
                        && bound_range.start < stmt.start_line;
                    let id = format!(
                        "decl:{bound_path}:{}",
                        stmt.declared_names
                            .first()
                            .cloned()
                            .unwrap_or_else(|| format!("{}@{}", stmt.kind, stmt.start_line))
                    );
                    insert_unit(
                        units,
                        Unit {
                            id,
                            kind: if is_leading { "doc_comment" } else { "trivia" }.to_owned(),
                            file: bound_path.to_owned(),
                            side: side.other(),
                            lines,
                            names: stmt.declared_names.iter().cloned().collect(),
                            declaration_kind: Some(stmt.kind.clone()),
                            exported: Some(stmt.exported),
                            behavioral: false,
                        },
                    );
                    return;
                }
            }
            if !dir_hit && bound_range.lines > 0 {
                let b_stmts: Vec<_> = left
                    .statements
                    .iter()
                    .filter(|s| s.leading_start_line <= bound_span.1 && bound_span.0 <= s.end_line)
                    .collect();
                let o_stmts: Vec<_> = right
                    .statements
                    .iter()
                    .filter(|s| s.leading_start_line <= other_s.1 && other_s.0 <= s.end_line)
                    .collect();
                let same_code = !b_stmts.is_empty()
                    && b_stmts.len() == o_stmts.len()
                    && b_stmts.iter().zip(o_stmts.iter()).all(|(a, b)| {
                        let a_code = a.start_line <= bound_span.1 && bound_span.0 <= a.end_line;
                        let b_code = b.start_line <= other_s.1 && other_s.0 <= b.end_line;
                        a.digest == b.digest
                            && a.kind == b.kind
                            && a.declared_names == b.declared_names
                            && a_code == b_code
                    });
                if same_code {
                    let mut covered = BTreeSet::new();
                    for stmt in b_stmts {
                        let mut leading = BTreeSet::new();
                        let mut body = BTreeSet::new();
                        for ln in bound_span.0..=bound_span.1 {
                            if ln >= stmt.leading_start_line && ln < stmt.start_line {
                                leading.insert(ln);
                                covered.insert(ln);
                            } else if ln >= stmt.start_line && ln <= stmt.end_line {
                                body.insert(ln);
                                covered.insert(ln);
                            }
                        }
                        let id = format!(
                            "decl:{bound_path}:{}",
                            stmt.declared_names
                                .first()
                                .cloned()
                                .unwrap_or_else(|| format!("{}@{}", stmt.kind, stmt.start_line))
                        );
                        if !leading.is_empty() {
                            insert_unit(
                                units,
                                Unit {
                                    id: id.clone(),
                                    kind: "doc_comment".to_owned(),
                                    file: bound_path.to_owned(),
                                    side,
                                    lines: leading,
                                    names: stmt.declared_names.iter().cloned().collect(),
                                    declaration_kind: Some(stmt.kind.clone()),
                                    exported: Some(stmt.exported),
                                    behavioral: false,
                                },
                            );
                        }
                        if !body.is_empty() {
                            insert_unit(
                                units,
                                Unit {
                                    id,
                                    kind: "trivia".to_owned(),
                                    file: bound_path.to_owned(),
                                    side,
                                    lines: body,
                                    names: stmt.declared_names.iter().cloned().collect(),
                                    declaration_kind: Some(stmt.kind.clone()),
                                    exported: Some(stmt.exported),
                                    behavioral: false,
                                },
                            );
                        }
                    }
                    let rest: BTreeSet<u32> = (bound_span.0..=bound_span.1)
                        .filter(|ln| !covered.contains(ln))
                        .collect();
                    if !rest.is_empty() {
                        insert_unit(
                            units,
                            Unit {
                                id: format!("trivia:{bound_path}"),
                                kind: "trivia".to_owned(),
                                file: bound_path.to_owned(),
                                side,
                                lines: rest,
                                names: BTreeSet::new(),
                                declaration_kind: None,
                                exported: None,
                                behavioral: false,
                            },
                        );
                    }
                    return;
                }
            }
        }

        let mut hunk_lines = BTreeSet::new();
        for ln in bound_span.0..=bound_span.1 {
            hunk_lines.insert(ln);
        }
        let touched: Vec<&Value> = symbols
            .iter()
            .copied()
            .filter(|node| spans_of(node).iter().any(|span| hunk_touches_span(hunk, *span, side)))
            .collect();
        for node in &touched {
            let Some(id) = node["id"].as_str() else {
                continue;
            };
            let name = node["name"].as_str().unwrap_or("");
            let kind = node["kind"].as_str().unwrap_or("symbol");
            let is_test = node["metadata"]["testKind"].is_string()
                || container.is_some_and(|c| c["kind"] == "test");
            let exported = if is_test { Some(false) } else { exported_for(node) };
            insert_unit(
                units,
                Unit {
                    id: id.to_owned(),
                    kind: "symbol".to_owned(),
                    file: bound_path.to_owned(),
                    side,
                    lines: hunk_lines.clone(),
                    names: BTreeSet::from([name.to_owned()]),
                    declaration_kind: Some(kind.to_owned()),
                    exported,
                    behavioral: true,
                },
            );
        }

        let residual: Vec<u32> = if bound_range.lines > 0 {
            let covered_spans: Vec<(u32, u32)> = touched.iter().flat_map(|n| spans_of(n)).collect();
            (bound_span.0..=bound_span.1)
                .filter(|&ln| !covered_spans.iter().any(|&(s, e)| s <= ln && ln <= e))
                .collect()
        } else if touched.is_empty() {
            vec![bound_range.start]
        } else {
            Vec::new()
        };

        if let Some(c) = container
            && matches!(c["kind"].as_str(), Some("test" | "document" | "migration"))
        {
            if !residual.is_empty() {
                insert_unit(
                    units,
                    Unit {
                        id: c["id"].as_str().unwrap_or("").to_owned(),
                        kind: "file".to_owned(),
                        file: bound_path.to_owned(),
                        side,
                        lines: residual.into_iter().collect(),
                        names: BTreeSet::new(),
                        declaration_kind: c["kind"].as_str().map(str::to_owned),
                        exported: Some(false),
                        behavioral: true,
                    },
                );
            }
            return;
        }

        let Some(left) = bound_outline else {
            if !residual.is_empty() {
                insert_unit(
                    units,
                    Unit {
                        id: format!("unclassified:{bound_path}"),
                        kind: "unclassified".to_owned(),
                        file: bound_path.to_owned(),
                        side,
                        lines: residual.into_iter().collect(),
                        names: BTreeSet::new(),
                        declaration_kind: None,
                        exported: None,
                        behavioral: true,
                    },
                );
                unresolved.push(gap(
                    "CHANGE_NOT_CLASSIFIED",
                    "file",
                    Some(bound_path),
                    None,
                    "lines outside every indexed symbol, in a language without a top-level outline".to_owned(),
                    "reach",
                ));
            }
            return;
        };
        if left.has_syntax_errors {
            if !residual.is_empty() {
                insert_unit(
                    units,
                    Unit {
                        id: format!("unclassified:{bound_path}"),
                        kind: "unclassified".to_owned(),
                        file: bound_path.to_owned(),
                        side,
                        lines: residual.into_iter().collect(),
                        names: BTreeSet::new(),
                        declaration_kind: None,
                        exported: None,
                        behavioral: true,
                    },
                );
                unresolved.push(gap(
                    "CHANGE_NOT_CLASSIFIED",
                    "file",
                    Some(bound_path),
                    None,
                    "lines outside every indexed symbol, in a file whose outline has syntax errors".to_owned(),
                    "reach",
                ));
            }
            return;
        }

        if bound_range.lines == 0 && touched.is_empty() {
            if let Some(enclosing) = left
                .statements
                .iter()
                .find(|s| s.start_line <= bound_range.start && bound_range.start < s.end_line)
            {
                let id = format!(
                    "decl:{bound_path}:{}",
                    enclosing
                        .declared_names
                        .first()
                        .cloned()
                        .unwrap_or_else(|| format!("{}@{}", enclosing.kind, enclosing.start_line))
                );
                insert_unit(
                    units,
                    Unit {
                        id,
                        kind: "declaration".to_owned(),
                        file: bound_path.to_owned(),
                        side,
                        lines: BTreeSet::from([bound_range.start]),
                        names: enclosing.declared_names.iter().cloned().collect(),
                        declaration_kind: Some(enclosing.kind.clone()),
                        exported: Some(enclosing.exported && !enclosing.test_context),
                        behavioral: true,
                    },
                );
                return;
            }
            if let (Some(right), Some(other_s)) = (other_outline, other_span)
                && !right.has_syntax_errors
            {
                let other_side = side.other();
                let unit_kind = if other_side == Side::New {
                    "added_declaration"
                } else {
                    "removed_declaration"
                };
                let mut matched_any = false;
                for stmt in &right.statements {
                    let overlap_start = stmt.start_line.max(other_s.0);
                    let overlap_end = stmt.end_line.min(other_s.1);
                    if overlap_start > overlap_end {
                        continue;
                    }
                    matched_any = true;
                    let mut lines = BTreeSet::new();
                    for ln in overlap_start..=overlap_end {
                        lines.insert(ln);
                    }
                    let id = format!(
                        "decl:{bound_path}:{}",
                        stmt.declared_names
                            .first()
                            .cloned()
                            .unwrap_or_else(|| format!("{}@{}", stmt.kind, stmt.start_line))
                    );
                    insert_unit(
                        units,
                        Unit {
                            id,
                            kind: unit_kind.to_owned(),
                            file: bound_path.to_owned(),
                            side: other_side,
                            lines,
                            names: stmt.declared_names.iter().cloned().collect(),
                            declaration_kind: Some(stmt.kind.clone()),
                            exported: Some(stmt.exported && !stmt.test_context),
                            behavioral: true,
                        },
                    );
                }
                if !matched_any {
                    let mut lines = BTreeSet::new();
                    for ln in other_s.0..=other_s.1 {
                        lines.insert(ln);
                    }
                    insert_unit(
                        units,
                        Unit {
                            id: format!("trivia:{bound_path}"),
                            kind: "trivia".to_owned(),
                            file: bound_path.to_owned(),
                            side: other_side,
                            lines,
                            names: BTreeSet::new(),
                            declaration_kind: None,
                            exported: None,
                            behavioral: false,
                        },
                    );
                }
                return;
            }
        }

        let mut classified_trivia = BTreeSet::new();
        for ln in residual {
            if let Some(stmt) = left
                .statements
                .iter()
                .find(|s| s.start_line <= ln && ln <= s.end_line)
            {
                let id = format!(
                    "decl:{bound_path}:{}",
                    stmt.declared_names
                        .first()
                        .cloned()
                        .unwrap_or_else(|| format!("{}@{}", stmt.kind, stmt.start_line))
                );
                insert_unit(
                    units,
                    Unit {
                        id,
                        kind: "declaration".to_owned(),
                        file: bound_path.to_owned(),
                        side,
                        lines: BTreeSet::from([ln]),
                        names: stmt.declared_names.iter().cloned().collect(),
                        declaration_kind: Some(stmt.kind.clone()),
                        exported: Some(stmt.exported && !stmt.test_context),
                        behavioral: true,
                    },
                );
            } else if left.directive_lines.contains(&ln) {
                insert_unit(
                    units,
                    Unit {
                        id: format!("unclassified:{bound_path}"),
                        kind: "unclassified".to_owned(),
                        file: bound_path.to_owned(),
                        side,
                        lines: BTreeSet::from([ln]),
                        names: BTreeSet::new(),
                        declaration_kind: None,
                        exported: None,
                        behavioral: true,
                    },
                );
                unresolved.push(gap(
                    "CHANGE_NOT_CLASSIFIED",
                    "file",
                    Some(bound_path),
                    None,
                    "a compiler or cfg directive changed outside any statement".to_owned(),
                    "reach",
                ));
            } else if let Some(stmt) = left
                .statements
                .iter()
                .find(|s| s.leading_start_line <= ln && ln < s.start_line)
            {
                let id = format!(
                    "decl:{bound_path}:{}",
                    stmt.declared_names
                        .first()
                        .cloned()
                        .unwrap_or_else(|| format!("{}@{}", stmt.kind, stmt.start_line))
                );
                insert_unit(
                    units,
                    Unit {
                        id,
                        kind: "doc_comment".to_owned(),
                        file: bound_path.to_owned(),
                        side,
                        lines: BTreeSet::from([ln]),
                        names: stmt.declared_names.iter().cloned().collect(),
                        declaration_kind: Some(stmt.kind.clone()),
                        exported: Some(stmt.exported),
                        behavioral: false,
                    },
                );
            } else {
                classified_trivia.insert(ln);
            }
        }
        if !classified_trivia.is_empty() {
            insert_unit(
                units,
                Unit {
                    id: format!("trivia:{bound_path}"),
                    kind: "trivia".to_owned(),
                    file: bound_path.to_owned(),
                    side,
                    lines: classified_trivia,
                    names: BTreeSet::new(),
                    declaration_kind: None,
                    exported: None,
                    behavioral: false,
                },
            );
        }

        if let (Some(right), Some(other_s)) = (other_outline, other_span)
            && !right.has_syntax_errors
        {
            let other_side = side.other();
            let unit_kind = if other_side == Side::New {
                "added_declaration"
            } else {
                "removed_declaration"
            };
            let bound_names: BTreeSet<String> = touched
                .iter()
                .filter_map(|n| n["name"].as_str().map(str::to_owned))
                .chain(
                    left.statements
                        .iter()
                        .filter(|s| bound_range.lines > 0 && s.start_line <= bound_span.1 && bound_span.0 <= s.end_line)
                        .flat_map(|s| s.declared_names.iter().cloned()),
                )
                .collect();
            for stmt in &right.statements {
                let overlap_start = stmt.start_line.max(other_s.0);
                let overlap_end = stmt.end_line.min(other_s.1);
                if overlap_start > overlap_end {
                    continue;
                }
                if !stmt.declared_names.is_empty()
                    && stmt.declared_names.iter().all(|n| bound_names.contains(n))
                {
                    continue;
                }
                let mut lines = BTreeSet::new();
                for ln in overlap_start..=overlap_end {
                    lines.insert(ln);
                }
                let id = format!(
                    "decl:{bound_path}:{}",
                    stmt.declared_names
                        .first()
                        .cloned()
                        .unwrap_or_else(|| format!("{}@{}", stmt.kind, stmt.start_line))
                );
                insert_unit(
                    units,
                    Unit {
                        id,
                        kind: unit_kind.to_owned(),
                        file: bound_path.to_owned(),
                        side: other_side,
                        lines,
                        names: stmt.declared_names.iter().cloned().collect(),
                        declaration_kind: Some(stmt.kind.clone()),
                        exported: Some(stmt.exported && !stmt.test_context),
                        behavioral: true,
                    },
                );
            }
        }
    }

    fn compute_marker_claims(
        nodes_by_id: &BTreeMap<String, &Value>,
        out_edges: &HashMap<(String, String), Vec<&Value>>,
        exposure: &BTreeMap<String, &'static str>,
        units: &[(Unit, Option<Vec<String>>)],
    ) -> Vec<Value> {
        let mut claims: BTreeMap<String, (String, &'static str, Vec<(String, &'static str, String)>)> =
            BTreeMap::new();
        let mut anchor = |claim_node: &Value, node_id: &str, tier: &'static str, relation: &str| {
            let Some(cid) = claim_node["id"].as_str() else {
                return;
            };
            let entry = claims.entry(cid.to_owned()).or_insert_with(|| {
                (
                    claim_node["kind"].as_str().unwrap_or("").to_owned(),
                    tier,
                    Vec::new(),
                )
            });
            entry.1 = strongest(entry.1, tier);
            if !entry.2.iter().any(|(n, _, r)| n == node_id && r == relation) {
                entry.2.push((node_id.to_owned(), tier, relation.to_owned()));
            }
        };
        for (node_id, &tier) in exposure {
            let Some(node) = nodes_by_id.get(node_id).copied() else {
                continue;
            };
            let kind = node["kind"].as_str().unwrap_or("");
            if matches!(kind, "document" | "migration") {
                let rel = if kind == "document" { "documents" } else { "related_to" };
                for edge in out_edges
                    .get(&(node_id.clone(), rel.to_owned()))
                    .into_iter()
                    .flatten()
                {
                    if let Some(target_id) = edge["to"].as_str()
                        && let Some(target) = nodes_by_id.get(target_id).copied()
                        && matches!(target["kind"].as_str(), Some("invariant" | "capability"))
                    {
                        anchor(target, node_id, "possible", rel);
                    }
                }
                continue;
            }
            for rel in ["constrained_by", "implements_capability", "related_to", "declares"] {
                for edge in out_edges
                    .get(&(node_id.clone(), rel.to_owned()))
                    .into_iter()
                    .flatten()
                {
                    if let Some(target_id) = edge["to"].as_str()
                        && let Some(target) = nodes_by_id.get(target_id).copied()
                    {
                        let tkind = target["kind"].as_str().unwrap_or("");
                        if rel == "declares" && tkind != "contract" {
                            continue;
                        }
                        if matches!(tkind, "invariant" | "capability" | "contract" | "risk") {
                            anchor(target, node_id, tier, rel);
                        }
                    }
                }
            }
        }
        for (unit, _) in units {
            if unit.kind != "doc_comment" || !nodes_by_id.contains_key(&unit.id) {
                continue;
            }
            for rel in ["constrained_by", "implements_capability", "related_to", "declares"] {
                for edge in out_edges
                    .get(&(unit.id.clone(), rel.to_owned()))
                    .into_iter()
                    .flatten()
                {
                    if let Some(target_id) = edge["to"].as_str()
                        && let Some(target) = nodes_by_id.get(target_id).copied()
                        && matches!(
                            target["kind"].as_str(),
                            Some("invariant" | "capability" | "contract" | "risk")
                        )
                    {
                        anchor(target, &unit.id, "possible", "doc_comment");
                    }
                }
            }
        }
        let mut out: Vec<(String, &'static str, Value)> = claims
            .into_iter()
            .map(|(id, (kind, exp, mut anchors))| {
                let node = nodes_by_id[&id];
                let mut tags: Vec<String> = node["tags"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect();
                tags.sort_by(|a, b| cmp_utf16(a, b));
                anchors.sort_by(|a, b| tier_rank(a.1).cmp(&tier_rank(b.1)).then_with(|| cmp_utf16(&a.0, &b.0)));
                let mut obj = Map::new();
                obj.insert("id".to_owned(), json!(id));
                obj.insert("source".to_owned(), json!("marker"));
                obj.insert("kind".to_owned(), json!(kind));
                if let Some(statement) = node["metadata"]["statement"].as_str() {
                    obj.insert("statement".to_owned(), json!(statement));
                }
                obj.insert("tags".to_owned(), json!(tags));
                obj.insert("exposure".to_owned(), json!(exp));
                obj.insert(
                    "anchors".to_owned(),
                    json!(
                        anchors
                            .into_iter()
                            .map(|(node_id, exposure, relation)| json!({
                                "nodeId": node_id,
                                "exposure": exposure,
                                "relation": relation,
                            }))
                            .collect::<Vec<_>>()
                    ),
                );
                (id, exp, Value::Object(obj))
            })
            .collect();
        out.sort_by(|a, b| tier_rank(a.1).cmp(&tier_rank(b.1)).then_with(|| cmp_utf16(&a.0, &b.0)));
        out.into_iter().map(|(_, _, v)| v).collect()
    }

    #[allow(clippy::too_many_arguments)]
    fn compute_blast_radius(
        units: &[(Unit, Option<Vec<String>>)],
        direct: &[&Target],
        transitive: &[&Target],
        possible: &[&Target],
        direct_json: &[Value],
        transitive_json: &[Value],
        possible_json: &[Value],
        possible_omitted: usize,
        packages: &[PackageInfo],
        complete: bool,
        unresolved: &[Value],
    ) -> Value {
        let behavioral: Vec<_> = units.iter().filter(|(u, _)| u.behavioral).collect();
        let changed_files: BTreeSet<String> = behavioral.iter().map(|(u, _)| u.file.clone()).collect();
        let mut known_files: BTreeSet<String> = changed_files.clone();
        for t in direct.iter().chain(transitive.iter()) {
            if let Some(file) = &t.file {
                known_files.insert(file.clone());
            }
        }
        let pkgs_of = |paths: &BTreeSet<String>| -> (BTreeSet<String>, usize) {
            let mut ids = BTreeSet::new();
            let mut missing = 0usize;
            for path in paths {
                if let Some(pkg) = package_of(packages, Some(path)) {
                    ids.insert(pkg.identity.clone());
                } else {
                    missing += 1;
                }
            }
            (ids, missing)
        };
        let (known_pkgs, known_missing) = pkgs_of(&known_files);
        let (changed_pkgs, changed_missing) = pkgs_of(&changed_files);
        let mut known_surfaces = BTreeSet::new();
        for (_, s) in &behavioral {
            if let Some(list) = s {
                known_surfaces.extend(list.iter().cloned());
            }
        }
        for item in direct_json.iter().chain(transitive_json.iter()) {
            for s in item["surfaces"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                known_surfaces.insert(s.to_owned());
            }
        }
        let mut possible_files = BTreeSet::new();
        for t in possible {
            if let Some(file) = &t.file
                && !known_files.contains(file)
            {
                possible_files.insert(file.clone());
            }
        }
        let (possible_pkgs, _) = pkgs_of(&possible_files);
        let mut possible_surfaces = BTreeSet::new();
        for item in possible_json {
            for s in item["surfaces"].as_array().into_iter().flatten().filter_map(Value::as_str) {
                possible_surfaces.insert(s.to_owned());
            }
        }
        let (scope, rationale) = if !complete {
            let mut codes: Vec<String> = unresolved
                .iter()
                .filter(|g| g["affects"] == "reach")
                .filter_map(|g| g["code"].as_str().map(str::to_owned))
                .collect();
            dedup_sort_utf16(&mut codes);
            ("unknown", codes)
        } else if known_files.iter().all(|f| changed_files.contains(f)) {
            let code = if behavioral.is_empty() {
                "NO_BEHAVIORAL_CHANGE"
            } else {
                "WITHIN_CHANGED_FILES"
            };
            ("local", vec![code.to_owned()])
        } else if known_missing == 0
            && changed_missing == 0
            && known_pkgs.iter().all(|p| changed_pkgs.contains(p))
        {
            ("package", vec!["WITHIN_CHANGED_PACKAGES".to_owned()])
        } else {
            let code = if known_missing > 0 || changed_missing > 0 {
                "FILES_WITHOUT_PACKAGE_BOUNDARY"
            } else {
                "BEYOND_CHANGED_PACKAGES"
            };
            ("repository", vec![code.to_owned()])
        };
        let to_sorted_vec = |set: BTreeSet<String>| -> Vec<String> {
            let mut v: Vec<String> = set.into_iter().collect();
            v.sort_by(|a, b| cmp_utf16(a, b));
            v
        };
        json!({
            "scope": scope,
            "complete": complete,
            "known": {
                "files": to_sorted_vec(known_files),
                "packages": to_sorted_vec(known_pkgs),
                "surfaces": to_sorted_vec(known_surfaces),
            },
            "possible": {
                "files": possible_files.len(),
                "packages": to_sorted_vec(possible_pkgs),
                "surfaces": to_sorted_vec(possible_surfaces),
                "omitted": possible_omitted,
            },
            "rationale": rationale,
        })
    }
}

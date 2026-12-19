use semctx_canonical::digest_canonical;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::error::Error;
#[cfg(unix)]
use std::io;

type Failure = Box<dyn Error>;

fn text<'a>(value: &'a Value, field: &str) -> Result<&'a str, Failure> {
    value[field]
        .as_str()
        .ok_or_else(|| format!("missing {field}").into())
}

fn disjoint(left: &Value, right: &Value, field: &str) -> Result<Value, Failure> {
    let mut by_id = BTreeMap::new();
    for row in left
        .as_array()
        .ok_or("missing first sequence")?
        .iter()
        .chain(right.as_array().ok_or("missing second sequence")?)
    {
        let id = text(row, field)?;
        if let Some(previous) = by_id.insert(id, row)
            && (previous != row || row["scope"]["language"] != "repository")
        {
            return Err(format!("conflicting composition identity {id}").into());
        }
    }
    Ok(json!(by_id.into_values().collect::<Vec<_>>()))
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Companion {
    path: &'static str,
    include: &'static str,
    language: &'static str,
    role: &'static str,
}

impl Companion {
    const SQL: Self = Self {
        path: "migrations/schema.sql",
        include: "**/*.sql",
        language: "sql",
        role: "migration",
    };
    const MARKDOWN: Self = Self {
        path: "README.md",
        include: "**/*.md",
        language: "markdown",
        role: "document",
    };
    const MDX: Self = Self {
        path: "README.mdx",
        include: "**/*.mdx",
        ..Self::MARKDOWN
    };

    #[cfg(all(unix, feature = "sql-python-ordinary-record-preview"))]
    fn read_config(anchor: &FirstIndexWorkspace) -> Result<Self, Failure> {
        let config = RetainedInput::open(anchor.current_workspace()?, OsStr::new("config.json"))?;
        Self::from_config(&config.bytes)
    }

    fn from_config(bytes: &[u8]) -> Result<Self, Failure> {
        let config: Value = serde_json::from_slice(bytes)?;
        Ok(if config["languages"]["markdown"] != "on" {
            Self::SQL
        } else if config["include"] == json!([Self::MARKDOWN.include, "**/*.py"]) {
            Self::MARKDOWN
        } else if config["include"] == json!([Self::MDX.include, "**/*.py"]) {
            Self::MDX
        } else {
            return Err("unsupported mixed Markdown include patterns".into());
        })
    }
}

fn bounded_project_name(manifest: &str) -> Result<&str, Failure> {
    let package = semctx_python_extract::root_pyproject_name(manifest)?;
    let table: toml::Table = manifest
        .parse()
        .map_err(|_| "unsupported mixed root pyproject declaration")?;
    let project = table
        .get("project")
        .and_then(toml::Value::as_table)
        .filter(|_| table.len() == 1)
        .ok_or("unsupported mixed root pyproject declaration")?;
    let version = project
        .get("version")
        .and_then(toml::Value::as_str)
        .ok_or("missing mixed project.version")?;
    if project.get("name").and_then(toml::Value::as_str) != Some(package)
        || !version
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        || !version
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'+' | b'-'))
        || project.iter().any(|(key, value)| {
            !matches!(key.as_str(), "name" | "version" | "description") || !value.is_str()
        })
    {
        return Err("unsupported mixed root pyproject declaration".into());
    }
    Ok(package)
}

fn compose(
    config: &Value,
    companion: Companion,
    contents: &str,
    python: &str,
    manifest: Option<&str>,
) -> Result<Value, Failure> {
    let path = companion.path;
    let language = companion.language;
    let file = json!({"relPath":path,"role":companion.role,"language":language,"content":contents});
    let py_file = json!({"relPath":"main.py","role":"source","language":"python","content":python});
    let tool: Value = serde_json::from_str(include_str!(
        "../../../../packages/ts-analyzer/package.json"
    ))?;
    let sql_fragment = semctx_sql_index::sql_composition_fragment(&json!({
        "config":config, "workspaceMarkdown":manifest.is_some(), "files":[file], "candidates":[{"relPath":path,"language":language,"selectionDecision":"selected","reason":"SELECTED"}],
        "producer":{"identity":tool["name"],"version":tool["version"]},"dialectVersion":tool["dependencies"]["typescript"],
    }))?;
    let py_fragment = if let Some(manifest) = manifest {
        let document = sql_fragment["rows"]["graph"]["nodes"]
            .as_array()
            .and_then(|nodes| {
                nodes
                    .iter()
                    .find(|node| node["kind"] == "document" && node["filePath"] == path)
            })
            .ok_or("missing selected Markdown document")?;
        semctx_python_extract::python_workspace_document_fragment(
            config,
            "main.py",
            python,
            bounded_project_name(manifest)?,
            text(document, "id")?,
        )?
    } else {
        semctx_python_extract::python_composition_fragment(config, "main.py", python)?
    };
    let left = &sql_fragment["sidecar"];
    let right = &py_fragment["sidecar"];
    let mut sidecar = left.clone();
    if left["scope"]["repositoryIdentity"] != right["scope"]["repositoryIdentity"]
        || left["producerConfigurationDigest"] != right["producerConfigurationDigest"]
        || left["factSchemaDigest"] != right["factSchemaDigest"]
    {
        return Err("producer composition inputs disagree".into());
    }
    for (collection, field) in [
        ("capabilityProfiles", "profileId"),
        ("factBatches", "batchId"),
        ("producerResults", "resultId"),
        ("discoveryLedger", "candidateIdentity"),
    ] {
        sidecar[collection] = disjoint(&left[collection], &right[collection], field)?;
    }
    let mut normalized_files = [py_file, file].map(|mut file| {
        file["content"] = json!(
            file["content"]
                .as_str()
                .unwrap_or_default()
                .replace("\r\n", "\n")
        );
        file
    });
    normalized_files
        .sort_by(|left, right| left["relPath"].as_str().cmp(&right["relPath"].as_str()));
    let paths = json!(
        normalized_files
            .iter()
            .map(|file| &file["relPath"])
            .collect::<Vec<_>>()
    );
    let digest = digest_canonical(&json!(normalized_files))?;
    sidecar["scope"]["sourceStateDigest"] = json!(digest);
    sidecar["sourceDigest"] = json!(digest);
    sidecar["scope"]["selectedPaths"] = paths.clone();
    sidecar["scope"]["selectedPathSetDigest"] = json!(digest_canonical(&paths)?);
    let left = &sql_fragment["rows"];
    let right = &py_fragment["rows"];
    if right["claims"] != json!([]) {
        return Err("unsupported Python claims in mixed composition".into());
    }
    let rows = json!({
        "graph":{
            "nodes":disjoint(&left["graph"]["nodes"],&right["graph"]["nodes"],"id")?,
            "edges":disjoint(&left["graph"]["edges"],&right["graph"]["edges"],"id")?
        },
        "claims":left["claims"],
        "evidence":disjoint(&left["evidence"],&right["evidence"],"id")?,
    });
    let combined_capture = json!({"config":config,"files":normalized_files});
    let repository = text(&sidecar["scope"], "repositoryIdentity")?;
    let workspace = py_fragment.get("workspace").cloned()
        .unwrap_or_else(|| json!({"schemaVersion":1,"repositoryId":repository,"nodes":[],"edges":[],"candidates":[],"diagnostics":[]}));
    Ok(json!({"sidecar":sidecar,"rows":rows,"workspace":workspace,
        "analysisInputHash":semctx_sql_index::analysis_input_hash(&combined_capture)?}))
}

#[cfg(unix)]
use super::types::{
    APP_SERVICES, DATABASE_PATH, ISO_MILLISECONDS, Outcome, STATE_PATH, index_payload,
    index_snapshot, recorded_outcome,
};
#[cfg(unix)]
use crate::anchored_local_read::{RetainedInput, open_nofollow_directory_chain};
#[cfg(unix)]
use crate::index_v2_shared::{missing, require_sql_journals_absent};
use crate::index_v2_shared::{projected_generation_metadata, recording_input};
#[cfg(unix)]
use rustix::fs::{Dir, Mode, OFlags, openat};
use semctx_config_projection::{ConfigProjection, project_config};
use semctx_git_observation::{git_object_output, read_local_git_blob};
#[cfg(unix)]
use semctx_index_publication::EmptySemanticRead;
use semctx_index_publication::{PublicationInput, prepare_plane_a, prepare_publication};
#[cfg(unix)]
use semctx_index_snapshot::read_immutable_checkpointed_index;
#[cfg(unix)]
use semctx_index_write::{FirstIndexWorkspace, read_checkpointed_generation};
use semctx_sql_index::PreparedIndex;
#[cfg(unix)]
use semctx_verification_state_native::{capture_clean_git_state, publish_first_in_workspace_if};
#[cfg(unix)]
use std::ffi::{OsStr, OsString};
#[cfg(unix)]
use std::os::fd::{AsFd, BorrowedFd};

#[cfg(windows)]
#[path = "mixed_windows_read.rs"]
mod windows_read;
#[cfg(windows)]
pub(crate) use windows_read::assess_index_read;
#[cfg(all(windows, feature = "windows-python-markdown-first-record-proof"))]
#[path = "mixed_windows_first.rs"]
pub(super) mod windows_first;

#[cfg(all(unix, feature = "sql-python-ordinary-record-preview"))]
#[path = "mixed_repeat.rs"]
mod repeat;

#[cfg(unix)]
pub(super) fn run(args: &[OsString]) -> Option<Outcome> {
    let utf8 = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()?;
    let parsed = semctx_cli_args::parse_args(&utf8);
    if !parsed
        .flags()
        .iter()
        .any(|(name, _)| *name == "sql-python-first-record-preview")
    {
        #[cfg(feature = "sql-python-ordinary-record-preview")]
        if parsed.positionals() == ["index"]
            && parsed.duplicate_flags().is_empty()
            && parsed.flag_bool("record")
            && parsed
                .flags()
                .iter()
                .all(|(name, _)| matches!(*name, "record" | "json") && parsed.flag_bool(name))
        {
            let anchor = FirstIndexWorkspace::from_current_dir().ok()?;
            let root = anchor.root_path();
            let as_json = parsed.flag_bool("json");
            if missing(&root.join(STATE_PATH)) && missing(&root.join(DATABASE_PATH)) {
                let companion = Companion::read_config(&anchor).ok()?;
                return record_first(&anchor, as_json, companion).ok();
            }
            return repeat::record(&anchor, as_json).ok();
        }
        return None;
    }
    let record = || -> Result<Outcome, Failure> {
        if parsed.positionals() != ["index"]
            || !parsed.duplicate_flags().is_empty()
            || parsed.flags().len() != 3
            || !["record", "json", "sql-python-first-record-preview"]
                .iter()
                .all(|flag| parsed.flag_bool(flag))
        {
            return Err("unsupported mixed SQL and Python preview arguments".into());
        }
        let anchor = FirstIndexWorkspace::from_current_dir()?;
        record_first(&anchor, true, Companion::SQL)
    };
    Some(record().unwrap_or_else(|error| Outcome::MixedRefused(error.to_string())))
}

#[cfg(unix)]
struct Captured {
    config: RetainedInput,
    companion: Companion,
    other: RetainedInput,
    python: RetainedInput,
    manifest: Option<RetainedInput>,
    semantic: EmptySemanticRead,
}

#[cfg(unix)]
impl Captured {
    #[cfg(not(feature = "sql-python-ordinary-record-preview"))]
    fn open(anchor: &FirstIndexWorkspace) -> Result<Self, Failure> {
        Self::open_profile(anchor, Companion::SQL)
    }

    fn open_profile(anchor: &FirstIndexWorkspace, companion: Companion) -> Result<Self, Failure> {
        let workspace = anchor.current_workspace()?;
        let chain = open_nofollow_directory_chain(anchor.root_path())?;
        let root = chain.last().ok_or("missing anchored repository")?;
        let manifest = if companion == Companion::SQL {
            None
        } else {
            match RetainedInput::open(root.as_fd(), OsStr::new("pyproject.toml")) {
                Ok(manifest) => Some(manifest),
                Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                Err(error) => return Err(error.into()),
            }
        };
        let other = if companion == Companion::SQL {
            exact_names(root.as_fd(), &[".git", ".semctx", "main.py", "migrations"])?;
            let migrations = openat(
                root,
                "migrations",
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
                Mode::empty(),
            )?;
            exact_names(migrations.as_fd(), &["schema.sql"])?;
            RetainedInput::open(migrations.as_fd(), OsStr::new("schema.sql"))?
        } else {
            let mut names = vec![".git", ".semctx", companion.path, "main.py"];
            if manifest.is_some() {
                names.push("pyproject.toml");
            }
            exact_names(root.as_fd(), &names)?;
            RetainedInput::open(root.as_fd(), OsStr::new(companion.path))?
        };
        let config = RetainedInput::open(workspace, OsStr::new("config.json"))?;
        let python = RetainedInput::open(root.as_fd(), OsStr::new("main.py"))?;
        let semantic =
            EmptySemanticRead::observe_at(workspace).map_err(|_| "unsupported semantic inputs")?;
        anchor.current_workspace()?;
        Ok(Self {
            config,
            companion,
            other,
            python,
            manifest,
            semantic,
        })
    }

    fn project_config(&self, root: &std::path::Path) -> Result<Value, Failure> {
        project_companion_config(root, self.companion, &self.config.bytes)
    }

    fn require_current(&self, anchor: &FirstIndexWorkspace) -> Result<(), Failure> {
        let current = Self::open_profile(anchor, self.companion)?;
        let manifest_matches = match (&self.manifest, current.manifest) {
            (Some(before), Some(after)) => before.matches(after)?,
            (None, None) => true,
            _ => false,
        };
        if !manifest_matches
            || !self.config.matches(current.config)?
            || !self.other.matches(current.other)?
            || !self.python.matches(current.python)?
            || !self.semantic.still_matches_at(anchor.current_workspace()?)
        {
            return Err("mixed inputs changed during capture".into());
        }
        Ok(())
    }

    fn bind_sources(&self, anchor: &FirstIndexWorkspace, git: &Value) -> Result<(), Failure> {
        let mut sources = vec![
            ("main.py", self.python.bytes.as_slice()),
            (self.companion.path, self.other.bytes.as_slice()),
        ];
        if let Some(manifest) = &self.manifest {
            sources.push(("pyproject.toml", manifest.bytes.as_slice()));
        }
        bind_head_sources(anchor.root_path(), git, sources)
    }
}

fn bind_head_sources(
    root: &std::path::Path,
    git: &Value,
    mut sources: Vec<(&str, &[u8])>,
) -> Result<(), Failure> {
    let tree = git_object_output(
        root,
        &["ls-tree", "-r", "-z", text(git, "headCommit")?],
        1024,
    )?;
    if !tree.status.success() || !tree.stderr.is_empty() {
        return Err("could not enumerate the mixed Git tree".into());
    }
    let mut files = tree
        .stdout
        .strip_suffix(&[0])
        .ok_or("invalid mixed tree termination")?
        .split(|byte| *byte == 0);
    sources.sort_by_key(|(path, _)| *path);
    for (path, retained) in sources {
        let item = std::str::from_utf8(files.next().ok_or("missing mixed Git tree entry")?)?;
        let (fields, name) = item
            .split_once('\t')
            .ok_or("invalid mixed Git tree entry")?;
        let oid = fields
            .strip_prefix("100644 blob ")
            .ok_or("expected an ordinary committed source")?;
        if path != name
            || oid.len() != 40
            || !oid
                .bytes()
                .all(|c| c.is_ascii_digit() || matches!(c, b'a'..=b'f'))
            || read_local_git_blob(root, oid, 1024 * 1024 + 1)?.as_slice() != retained
        {
            return Err("mixed checkout disagrees with the committed sources".into());
        }
    }
    if files.next().is_some() {
        return Err("unsupported mixed Git tree paths".into());
    }
    Ok(())
}

fn project_companion_config(
    root: &std::path::Path,
    companion: Companion,
    bytes: &[u8],
) -> Result<Value, Failure> {
    if Companion::from_config(bytes)? != companion {
        return Err("unsupported mixed configuration".into());
    }
    let raw = std::str::from_utf8(bytes)?;
    let ConfigProjection::Parsed(projected) = project_config(raw) else {
        return Err("unsupported mixed configuration".into());
    };
    let mut config = projected.into_json();
    let mut expected: Value = serde_json::from_str(include_str!(
        "../../../../packages/core/src/config-defaults-v1.json"
    ))?;
    expected["version"] = json!(2);
    expected["selectionMode"] = json!("globs-v1");
    expected["include"] = json!([companion.include, "**/*.py"]);
    expected["docsDirs"] = json!([]);
    expected["languages"] = json!({"typescript":"off","python":"on",
        "markdown":if companion == Companion::SQL { "off" } else { "on" },
        "sql":if companion == Companion::SQL { "on" } else { "off" },
    });
    if config != expected || serde_json::from_str::<Value>(raw)? != config {
        return Err("unsupported mixed configuration".into());
    }
    config["repositoryRoot"] = json!(root.to_str().ok_or("mixed repository path is not UTF-8")?);
    Ok(config)
}

#[cfg(unix)]
fn exact_names(parent: BorrowedFd<'_>, expected: &[&str]) -> Result<(), Failure> {
    let mut names = Vec::new();
    for entry in Dir::read_from(parent)? {
        let entry = entry?;
        let name = entry.file_name().to_str()?;
        if matches!(name, "." | "..") {
            continue;
        }
        if !expected.contains(&name) || names.len() == expected.len() {
            return Err("unsupported mixed checkout entries".into());
        }
        names.push(name.to_owned());
    }
    names.sort_unstable();
    if names != expected {
        return Err("missing mixed checkout entries".into());
    }
    Ok(())
}

#[cfg(unix)]
fn read_generation(
    anchor: &FirstIndexWorkspace,
    database: &RetainedInput,
) -> Result<(BTreeMap<String, String>, semctx_index_write::IndexRows), Failure> {
    let name = OsStr::new("semctx.db");
    if !database.matches(RetainedInput::open(anchor.current_workspace()?, name)?)? {
        return Err("mixed index bytes changed before verification".into());
    }
    let generation =
        read_immutable_checkpointed_index(anchor.root_path(), read_checkpointed_generation)?;
    if !database.matches(RetainedInput::open(anchor.current_workspace()?, name)?)? {
        return Err("mixed index bytes changed during verification".into());
    }
    Ok(generation)
}

fn verify_generation(
    generation: (BTreeMap<String, String>, semctx_index_write::IndexRows),
    prepared: &PreparedIndex,
) -> Result<Value, Failure> {
    let (meta, raw) = generation;
    if meta != projected_generation_metadata(prepared)? {
        return Err("mixed index metadata changed before verification".into());
    }
    let rows = semctx_index_snapshot::decode_index_fact_rows(
        raw.nodes,
        raw.edges,
        raw.evidence,
        raw.claims,
    )?;
    if semctx_index_publication::repository_facts_hash(&rows)?
        != prepared.seal["repositoryGraphHash"]
    {
        return Err("mixed index facts changed before verification".into());
    }
    Ok(rows)
}

#[cfg(unix)]
pub(crate) struct ReadAssessment {
    pub(crate) status: Value,
    pub(crate) plane: Value,
    pub(crate) report: Value,
}

#[cfg(unix)]
pub(crate) fn assess_index_read(
    root: &std::path::Path,
    version: &str,
) -> Result<ReadAssessment, Failure> {
    let anchor = FirstIndexWorkspace::from_root(root)?;
    #[cfg(feature = "sql-python-ordinary-record-preview")]
    let captured = Captured::open_profile(&anchor, Companion::read_config(&anchor)?)?;
    #[cfg(not(feature = "sql-python-ordinary-record-preview"))]
    let captured = Captured::open(&anchor)?;
    assess_captured(&anchor, captured, version)
}

#[cfg(unix)]
fn assess_captured(
    anchor: &FirstIndexWorkspace,
    captured: Captured,
    version: &str,
) -> Result<ReadAssessment, Failure> {
    let root = anchor.root_path();
    let config = captured.project_config(root)?;
    let workspace = anchor.current_workspace()?;
    let database = RetainedInput::open(workspace, OsStr::new("semctx.db"))?;
    let state_name = OsStr::new("verification-state.json");
    let baseline = RetainedInput::open(workspace, state_name)?;
    let git = capture_clean_git_state(root)?;
    captured.bind_sources(anchor, &git)?;
    let generation = read_generation(anchor, &database)?;
    let at = generation
        .0
        .get("indexed_at")
        .filter(|text| crate::index_v2_shared::canonical_recorded_time(text))
        .ok_or("unsupported mixed index timestamp")?
        .clone();
    let expected = prepare_bound(root, &captured, &config, &git, &at, version)?;
    let rows = verify_generation(generation, &expected)?;
    let report = semctx_verify_diff::compute_globs_v2_clean_diff(&[], &rows, &config)?;
    let state = recording_input(&git, &git, &git, &report, &at);
    if report["verdict"] != "PASS"
        || semctx_verification_state_native::verification_state_bytes(&state)? != baseline.bytes
    {
        return Err("unsupported mixed verification baseline".into());
    }
    if capture_clean_git_state(root)? != git {
        return Err("mixed Git inputs changed during reading".into());
    }
    captured.require_current(anchor)?;
    verify_generation(read_generation(anchor, &database)?, &expected)?;
    captured.require_current(anchor)?;
    let workspace = anchor.current_workspace()?;
    if !baseline.matches(RetainedInput::open(workspace, state_name)?)?
        || !database.matches(RetainedInput::open(workspace, OsStr::new("semctx.db"))?)?
    {
        return Err("mixed generation or baseline changed during reading".into());
    }
    require_sql_journals_absent(root)?;
    let plane = serde_json::from_str(
        expected
            .metadata
            .get("plane_a_index_snapshot_v1")
            .ok_or("missing mixed Plane-A index")?,
    )?;
    let status = crate::index_read::baseline::status_report(expected.seal)?;
    if status["verdict"] != "FRESH" {
        return Err("expected fresh mixed index".into());
    }
    Ok(ReadAssessment {
        status,
        plane,
        report,
    })
}

#[cfg(unix)]
fn prepare_bound(
    root: &std::path::Path,
    captured: &Captured,
    config: &Value,
    git: &Value,
    at: &str,
    version: &str,
) -> Result<PreparedIndex, Failure> {
    let combined = compose(
        config,
        captured.companion,
        std::str::from_utf8(&captured.other.bytes)?,
        std::str::from_utf8(&captured.python.bytes)?,
        captured
            .manifest
            .as_ref()
            .map(|manifest| std::str::from_utf8(&manifest.bytes))
            .transpose()?,
    )?;
    prepare_composed(root, &combined, git, at, version)
}

fn prepare_composed(
    root: &std::path::Path,
    combined: &Value,
    git: &Value,
    at: &str,
    version: &str,
) -> Result<PreparedIndex, Failure> {
    let repository = text(&combined["sidecar"]["scope"], "repositoryIdentity")?;
    let head = text(git, "headCommit")?;
    let plane = prepare_plane_a(
        &combined["rows"],
        &combined["sidecar"],
        &combined["workspace"],
        &json!([]),
        at,
        head,
    )?;
    let status = git_object_output(
        root,
        &[
            "--no-optional-locks",
            "status",
            "--porcelain=v2",
            "--branch",
            "-z",
            "--untracked-files=all",
            "--ignore-submodules=none",
            "--",
            ".",
        ],
        4096,
    )?;
    if !status.status.success() || !status.stderr.is_empty() {
        return Err("cannot read mixed publication status".into());
    }
    let publication = prepare_publication(
        root,
        PublicationInput {
            captured_at: at.to_owned(),
            repository_identity: repository.to_owned(),
            git_status: status.stdout,
            repository_graph_hash: plane.graph_hash,
            analysis_input_hash: text(combined, "analysisInputHash")?.to_owned(),
            tracked_patch: Vec::new(),
            plane_a_index_snapshot_hash: plane.snapshot_hash,
            store_schema_version: semctx_index_write::SCHEMA_VERSION.parse()?,
            tool_version: version.to_owned(),
            attestation_absent: true,
        },
    )
    .map_err(|error| format!("unsupported mixed index publication: {error:?}"))?;
    if publication.seal["indexedHeadCommit"] != head {
        return Err("mixed Git observations disagree".into());
    }
    let mut metadata = plane.metadata;
    metadata.extend(publication.metadata);
    Ok(PreparedIndex {
        rows: combined["rows"].clone(),
        metadata,
        seal: publication.seal,
    })
}

#[cfg(unix)]
fn record_first(
    anchor: &FirstIndexWorkspace,
    as_json: bool,
    companion: Companion,
) -> Result<Outcome, Failure> {
    let root = anchor.root_path();
    let destination = root.join(STATE_PATH);
    if !missing(&destination) || !missing(&root.join(DATABASE_PATH)) {
        return Err("mixed record requires an absent generation and verification state".into());
    }
    require_sql_journals_absent(root)?;
    let captured = Captured::open_profile(anchor, companion)?;
    let git = capture_clean_git_state(root)?;
    captured.bind_sources(anchor, &git)?;
    let config = captured.project_config(root)?;
    let at = time::OffsetDateTime::now_utc().format(ISO_MILLISECONDS)?;
    let app: Value = serde_json::from_str(APP_SERVICES)?;
    let version = format!("{}@{}", text(&app, "name")?, text(&app, "version")?);
    let prepared = prepare_bound(root, &captured, &config, &git, &at, &version)?;
    let payload = index_payload(&prepared, json!(1))?;
    let snapshot = index_snapshot(&prepared)?;
    let fence = || -> Result<(), Failure> {
        if capture_clean_git_state(root)? != git || !missing(&destination) {
            return Err("mixed Git or verification inputs changed".into());
        }
        captured.require_current(anchor)
    };
    let database_name = OsStr::new("semctx.db");
    let mut database = None;
    anchor.publish_first_if(&snapshot, |staging| {
        fence()?;
        require_sql_journals_absent(root)?;
        let chain = open_nofollow_directory_chain(staging)?;
        let directory = chain
            .last()
            .ok_or("missing anchored index staging directory")?;
        database = Some(RetainedInput::open(directory.as_fd(), database_name)?);
        Ok(())
    })?;
    let verification = || -> Result<Value, Failure> {
        let database = database.ok_or("missing retained staged mixed index")?;
        let read_generation = || verify_generation(read_generation(anchor, &database)?, &prepared);
        let rows = read_generation()?;
        let report = semctx_verify_diff::compute_globs_v2_clean_diff(&[], &rows, &config)?;
        if report["verdict"] != "PASS" {
            return Err("mixed clean verification did not pass".into());
        }
        let input = recording_input(&git, &git, &git, &report, &at);
        publish_first_in_workspace_if(anchor.current_workspace()?, &input, || {
            fence().map_err(|error| io::Error::other(error.to_string()))?;
            read_generation().map_err(|error| io::Error::other(error.to_string()))?;
            captured
                .require_current(anchor)
                .map_err(|error| io::Error::other(error.to_string()))?;
            if !database.matches(RetainedInput::open(
                anchor.current_workspace()?,
                database_name,
            )?)? {
                return Err(io::Error::other(
                    "mixed index bytes changed before verification state publication",
                ));
            }
            require_sql_journals_absent(root)
        })?;
        Ok(report)
    };
    Ok(recorded_outcome(
        verification(),
        payload,
        destination,
        as_json,
    ))
}

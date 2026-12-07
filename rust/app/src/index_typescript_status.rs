use semctx_canonical::{canonical_json, digest_canonical};
use semctx_cli_args::parse_args;
use semctx_git_observation::git_object_output;
#[cfg(not(windows))]
use semctx_index_health_projection::project_index_health_data;
#[cfg(not(windows))]
use semctx_index_publication::canonical_repository_path;
use semctx_index_publication::{
    IndexedInputs, PublicationInput, SealInput, assemble_seal, observe_clean_status,
    observe_empty_model, prepare_publication, repository_facts_hash,
};
use semctx_index_snapshot::{
    IndexHealthSnapshot, ReadinessError, decode_index_facts,
    read_checkpointed_index_health_snapshot,
};
#[cfg(unix)]
use semctx_legacy_ts_observe::observation::verified_config;
use semctx_legacy_ts_observe::observation::{
    Request, observe, source_digest, verified_config_source,
};
use semctx_verification_state_native::capture_clean_git_state;
use serde_json::{Value, json};
use std::ffi::OsString;
use std::io::ErrorKind;
use std::path::Path;

use super::index_read::{
    canonical_recorded_time, render_status_text, status_report, status_warning, tool_version,
};
#[cfg(not(windows))]
use super::index_read::{
    color_enabled, legacy_typescript_index_health, legacy_typescript_root_adr_index_health,
    legacy_typescript_single_migration_index_health, render_health_text,
};

type Failure = Box<dyn std::error::Error>;

#[cfg(all(unix, feature = "typescript-python-ordinary-first-record-preview"))]
mod mixed_python;

#[cfg(any(
    all(
        feature = "typescript-v8-darwin-flat-test-record-preview",
        target_os = "macos",
        target_arch = "aarch64"
    ),
    all(
        feature = "typescript-v8-linux-arm64-flat-test-read-preview",
        target_os = "linux",
        target_arch = "aarch64"
    ),
    all(
        feature = "typescript-v8-linux-x64-flat-test-read-preview",
        target_os = "linux",
        target_arch = "x86_64"
    ),
    all(
        windows,
        target_arch = "x86_64",
        feature = "typescript-v8-windows-flat-test-read-preview"
    )
))]
pub(crate) mod flat_checkpoint;

#[cfg(all(
    windows,
    target_arch = "x86_64",
    feature = "typescript-v8-windows-flat-test-read-preview"
))]
pub(crate) mod windows_flat;

#[cfg(any(
    all(
        feature = "typescript-v8-darwin-flat-test-record-preview",
        target_os = "macos",
        target_arch = "aarch64"
    ),
    all(
        feature = "typescript-v8-linux-arm64-flat-test-read-preview",
        target_os = "linux",
        target_arch = "aarch64"
    ),
    all(
        feature = "typescript-v8-linux-x64-flat-test-read-preview",
        target_os = "linux",
        target_arch = "x86_64"
    )
))]
pub(crate) mod flat_test;

#[cfg(all(
    feature = "typescript-v8-darwin-flat-test-record-preview",
    target_os = "macos",
    target_arch = "aarch64"
))]
pub(crate) use flat_test::{FlatBaselineReplacement, FlatVerification, verify as verify_flat_test};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReadProfile {
    Explicit,
    Ordinary,
}

#[derive(Clone, Copy)]
enum ReadPurpose {
    Existing,
    #[cfg(all(unix, feature = "native-only"))]
    FirstRecordedStatusHealth,
}

impl ReadProfile {
    pub(crate) fn from_args(parsed: &semctx_cli_args::ParsedArgs<'_>) -> Option<Self> {
        if parsed.flag_bool("legacy-typescript-index-preview") {
            return Some(Self::Explicit);
        }
        (cfg!(all(
            unix,
            feature = "legacy-typescript-ordinary-record-preview"
        )) && !parsed
            .flags()
            .iter()
            .any(|(name, _)| *name == "legacy-typescript-index-preview"))
        .then_some(Self::Ordinary)
    }
}

pub(crate) fn run(args: &[OsString]) -> Option<(String, Option<String>, i32)> {
    let utf8 = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()?;
    let parsed = parse_args(&utf8);
    let [command @ ("status" | "index-health")] = parsed.positionals() else {
        return None;
    };
    #[cfg(all(
        windows,
        feature = "native-only",
        feature = "legacy-typescript-windows-verify-preview"
    ))]
    if parsed.flag_bool("legacy-typescript-prior-preview") {
        return windows_prior_status(&parsed);
    }
    #[cfg(all(
        windows,
        target_arch = "x86_64",
        feature = "typescript-v8-windows-flat-test-read-preview"
    ))]
    if let Some(result) = windows_flat::run(&parsed, *command == "index-health") {
        return Some(result);
    }
    let linux_flat_json_read = cfg!(all(
        target_os = "linux",
        any(
            all(
                target_arch = "x86_64",
                feature = "typescript-v8-linux-x64-flat-test-read-preview"
            ),
            all(
                target_arch = "aarch64",
                feature = "typescript-v8-linux-arm64-flat-test-read-preview"
            )
        )
    )) && parsed.flag_bool("json")
        && parsed.flags().iter().all(|(name, value)| match *name {
            "json" => *value == semctx_cli_args::FlagValue::Present,
            "root" => true,
            _ => false,
        });
    let profile =
        ReadProfile::from_args(&parsed).or(linux_flat_json_read.then_some(ReadProfile::Ordinary))?;
    let health_requested = *command == "index-health";
    if !parsed.duplicate_flags().is_empty()
        || parsed.flags().iter().any(|(name, _)| match *name {
            "json" | "root" | "legacy-typescript-index-preview" => false,
            "summary" => !health_requested || !parsed.flag_bool("summary"),
            _ => true,
        })
    {
        return None;
    }
    let json = parsed.flag_bool("json");
    let root = if parsed.flags().iter().any(|(name, _)| *name == "root") {
        parsed
            .flag_string("root")
            .filter(|path| !path.is_empty() && !path.starts_with('-'))?
    } else {
        "."
    };
    #[cfg(all(unix, feature = "typescript-python-ordinary-first-record-preview"))]
    if profile == ReadProfile::Ordinary
        && parsed.flags().iter().all(|(name, value)| match *name {
            "json" | "summary" => *value == semctx_cli_args::FlagValue::Present,
            "root" => true,
            _ => false,
        })
        && let Some(candidate) = mixed_python::Candidate::open(Path::new(root))
    {
        use mixed_python::{HealthFormat, Report};
        let report = match (health_requested, json, parsed.flag_bool("summary")) {
            (false, _, _) => Report::Status { json },
            (true, false, false) => Report::Health(HealthFormat::Text),
            (true, true, false) => Report::Health(HealthFormat::Json),
            (true, true, true) => Report::Health(HealthFormat::Summary),
            (true, false, true) => {
                let prefix = crate::index_read::paint("ERROR", 31, color_enabled());
                return Some((
                    String::new(),
                    Some(format!(
                        "{prefix} [INVALID_TASK_INPUT] index-health --summary and --section require --json"
                    )),
                    1,
                ));
            }
        };
        return Some(match candidate.read(report) {
            Ok((output, exit)) => (output, None, exit),
            Err(_) => (
                String::new(),
                Some(crate::NATIVE_PREVIEW_SCOPE_REFUSAL.to_owned()),
                2,
            ),
        });
    }
    if (health_requested
        && !json
        && (profile == ReadProfile::Explicit || parsed.flag_bool("summary")))
        || (cfg!(windows) && (health_requested || !json))
    {
        return None;
    }
    #[cfg(not(windows))]
    let root = canonical_repository_path(Path::new(root)).ok()?;
    #[cfg(windows)]
    let anchor = semctx_legacy_ts_observe::WindowsStatusRoot::open(Path::new(root)).ok()?;
    #[cfg(windows)]
    let root = anchor.path().to_path_buf();
    #[cfg(not(windows))]
    let legacy_candidate = profile == ReadProfile::Explicit
        || (cfg!(feature = "legacy-typescript-ordinary-record-preview")
            && ordinary_index_candidate_for_host(&root));
    #[cfg(all(not(windows), feature = "native-only"))]
    let assessment = legacy_candidate.then(|| {
        if missing_baseline(&root) {
            assess_read(&root, profile)
        } else {
            #[cfg(unix)]
            let purpose =
                if profile == ReadProfile::Ordinary && json && !parsed.flag_bool("summary") {
                    ReadPurpose::FirstRecordedStatusHealth
                } else {
                    ReadPurpose::Existing
                };
            #[cfg(not(unix))]
            let purpose = ReadPurpose::Existing;
            assess_prior_with_purpose(&root, profile, purpose)
                .map(|(report, verified)| (report, Some(verified)))
        }
    });
    #[cfg(windows)]
    let assessment = assess(&root);
    #[cfg(all(not(windows), not(feature = "native-only")))]
    let assessment = legacy_candidate.then(|| assess_read(&root, profile));
    #[cfg(not(windows))]
    let assessed = assessment
        .and_then(Result::ok)
        .map(|(report, verified)| (report, verified.map(|verified| verified.disk)));
    #[cfg(all(
        feature = "typescript-v8-darwin-flat-test-record-preview",
        target_os = "macos",
        target_arch = "aarch64"
    ))]
    let assessed = assessed.or_else(|| {
        if profile != ReadProfile::Ordinary {
            return None;
        }
        flat_test::assess(&root)
            .ok()
            .map(|(status, disk, _)| (status, Some(disk)))
    });
    #[cfg(all(
        target_os = "linux",
        any(
            all(
                target_arch = "x86_64",
                feature = "typescript-v8-linux-x64-flat-test-read-preview"
            ),
            all(
                target_arch = "aarch64",
                feature = "typescript-v8-linux-arm64-flat-test-read-preview"
            )
        )
    ))]
    let assessed = assessed.or_else(|| {
        if !linux_flat_json_read {
            return None;
        }
        flat_test::assess(&root)
            .ok()
            .map(|(status, disk, _)| (status, Some(disk)))
    });
    #[cfg(not(windows))]
    let assessed = assessed?;
    #[cfg(windows)]
    let assessed = assessment.ok()?;
    #[cfg(windows)]
    let (report, _) = assessed;
    #[cfg(windows)]
    if !anchor.has_database() && !report["freshnessSeal"].is_null() {
        return None;
    }
    #[cfg(not(windows))]
    let (report, disk) = assessed;
    #[cfg(not(windows))]
    if health_requested {
        let disk = disk?;
        let health = if let Some(path) = &disk.migration_path {
            legacy_typescript_single_migration_index_health(&report, &disk.plane, path)
        } else if disk.root_adr {
            legacy_typescript_root_adr_index_health(&report, &disk.plane)
        } else {
            legacy_typescript_index_health(&report, &disk.plane)
        }
        .ok()?;
        let exit = if health["freshness"]["canRunHighRiskControl"] == true {
            2
        } else {
            3
        };
        let output = if parsed.flag_bool("summary") {
            let projected = project_index_health_data(health, json!({})).ok()?;
            canonical_json(projected.get("report")?).ok()?
        } else if json {
            serde_json::to_string_pretty(&health).ok()?
        } else {
            render_health_text(&health, color_enabled())?
        };
        return Some((output, None, exit));
    }
    let exit = if report["canRunHighRiskControl"] == true {
        0
    } else {
        3
    };
    let output = if json {
        canonical_json(&report).ok()?
    } else {
        render_status_text(&report)?
    };
    let warning = status_warning(&report);
    Some((output, warning, exit))
}

fn expect(condition: bool, message: &str) -> Result<(), Failure> {
    if condition {
        Ok(())
    } else {
        Err(message.into())
    }
}

fn missing_baseline(root: &Path) -> bool {
    root.join(".semctx/verification-state.json")
        .symlink_metadata()
        .is_err_and(|error| error.kind() == ErrorKind::NotFound)
}

#[cfg(feature = "native-only")]
fn baseline_matches(root: &Path, baseline: Option<&[u8]>) -> bool {
    match baseline {
        None => missing_baseline(root),
        #[cfg(all(not(windows), feature = "native-only"))]
        Some(b"{") => reads_truncated_baseline(root).unwrap_or(false),
        Some(expected) => semctx_verification_state_native::capture_baseline(root)
            .is_ok_and(|prior| prior.bytes() == expected),
    }
}

#[cfg(all(not(windows), feature = "native-only"))]
fn reads_truncated_baseline(root: &Path) -> Result<bool, Failure> {
    use rustix::fs::{Mode, OFlags, openat};
    use semctx_index_write::FirstIndexWorkspace;
    use std::fs::File;
    use std::io::Read;

    let anchor = FirstIndexWorkspace::from_root(root)?;
    let file = File::from(openat(
        anchor.current_workspace()?,
        "verification-state.json",
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::empty(),
    )?);
    if !file.metadata()?.is_file() {
        return Ok(false);
    }
    let mut bytes = Vec::new();
    file.take(2).read_to_end(&mut bytes)?;
    Ok(bytes == b"{")
}

fn unsealed(reason: &'static str, detail: &'static str, remedy: &'static str) -> Value {
    json!({
        "schemaVersion":1,"kind":"control_freshness_status","basis":"control_index_snapshot_v1",
        "verdict":"UNSEALED","canRunHighRiskControl":false,"freshnessSeal":null,"reasons":[reason],
        "explanation":[{"code":reason,"reason":reason,"detail":detail,"remedy":remedy}]
    })
}

fn invalid_snapshot() -> Value {
    unsealed(
        "INDEX_SNAPSHOT_INVALID",
        "a persisted index record is malformed or no longer bound to its index",
        "semctx index --record",
    )
}

#[derive(PartialEq)]
struct DiskCapture {
    rows: Value,
    plane: Value,
    control: Value,
    references: Value,
    hunks: Value,
    schema: u64,
    graph_hash: String,
    root_adr: bool,
    migration_path: Option<String>,
}

impl DiskCapture {
    #[cfg(feature = "native-only")]
    fn requires_first_checkpoint(&self) -> bool {
        self.root_adr || self.migration_path.is_some()
    }
}

fn json_meta(value: &Option<String>) -> Result<Value, Failure> {
    Ok(serde_json::from_str(
        value.as_deref().ok_or("missing stored record")?,
    )?)
}

fn disk_capture(snapshot: IndexHealthSnapshot) -> Result<DiskCapture, Failure> {
    disk_capture_with_scope(snapshot, ReadPurpose::Existing)
}

fn disk_capture_with_scope(
    snapshot: IndexHealthSnapshot,
    purpose: ReadPurpose,
) -> Result<DiskCapture, Failure> {
    #[cfg(not(all(unix, feature = "native-only")))]
    let _ = purpose;
    expect(
        snapshot.attestation_index.is_none(),
        "attestation outside preview scope",
    )?;
    let plane = json_meta(&snapshot.plane_a_index_snapshot)?;
    let control = json_meta(&snapshot.control_index_snapshot)?;
    let references = json_meta(&snapshot.unresolved_reference_index)?;
    let hunks = json_meta(&snapshot.observed_hunk_index)?;
    let schema = snapshot
        .schema_version
        .as_deref()
        .ok_or("schema absent")?
        .parse()?;
    #[cfg(all(unix, feature = "native-only"))]
    let root_adr = matches!(purpose, ReadPurpose::FirstRecordedStatusHealth)
        && snapshot
            .claims
            .iter()
            .any(|claim| claim.get("kind").and_then(Value::as_str) == Some("decision"));
    #[cfg(not(all(unix, feature = "native-only")))]
    let root_adr = false;
    #[cfg(all(unix, feature = "native-only"))]
    let migration_path = if matches!(purpose, ReadPurpose::FirstRecordedStatusHealth) {
        let discovery = plane["sidecar"]["discoveryLedger"]
            .as_array()
            .ok_or("missing TypeScript discovery ledger")?;
        let mut sql_entries = discovery
            .iter()
            .filter(|entry| entry["scope"]["language"] == "sql");
        if let Some(entry) = sql_entries.next() {
            expect(
                !root_adr && sql_entries.next().is_none(),
                "first TypeScript and SQL read requires one migration and direct claims",
            )?;
            let paths = entry["scope"]["selectedPaths"]
                .as_array()
                .filter(|paths| paths.len() == 1)
                .ok_or("missing single SQL migration scope")?;
            Some(
                paths[0]
                    .as_str()
                    .ok_or("invalid SQL migration path")?
                    .to_owned(),
            )
        } else {
            None
        }
    } else {
        None
    };
    #[cfg(not(all(unix, feature = "native-only")))]
    let migration_path = None;
    let rows = if root_adr {
        semctx_index_snapshot::decode_typescript_root_adr_rows(
            snapshot.nodes,
            snapshot.edges,
            snapshot.evidence,
            snapshot.claims,
        )?
    } else {
        decode_index_facts(snapshot)?
    };
    let graph_hash = repository_facts_hash(&rows)?;
    Ok(DiskCapture {
        rows,
        plane,
        control,
        references,
        hunks,
        schema,
        graph_hash,
        root_adr,
        migration_path,
    })
}

#[cfg(not(windows))]
fn ordinary_index_candidate_for_host(root: &Path) -> bool {
    #[cfg(unix)]
    {
        ordinary_index_candidate(root)
    }
    #[cfg(not(unix))]
    {
        let _ = root;
        false
    }
}

#[cfg(unix)]
pub(crate) fn ordinary_index_candidate(root: &Path) -> bool {
    if verified_config(root).is_err() {
        return false;
    }
    semctx_index_snapshot::read_immutable_checkpointed_index(root, |index| {
        let plane: String = index.query_row(
            "SELECT value FROM meta WHERE key = 'plane_a_index_snapshot_v1'",
            [],
            |row| row.get(0),
        )?;
        Ok(has_selected_typescript(&serde_json::from_str(&plane)?))
    })
    .unwrap_or(false)
}

fn has_selected_typescript(plane: &Value) -> bool {
    plane["sidecar"]["discoveryLedger"]
        .as_array()
        .is_some_and(|entries| {
            entries.iter().any(|entry| {
                entry["selectionDecision"] == "selected"
                    && entry["scope"]["language"] == "typescript"
            })
        })
}

#[cfg(unix)]
struct OrdinaryGeneration {
    database: std::fs::File,
    migration_stamp: Option<rustix::fs::Stat>,
    metadata: std::collections::BTreeMap<String, String>,
    facts: String,
}

#[cfg(unix)]
impl OrdinaryGeneration {
    fn capture(root: &Path, purpose: ReadPurpose) -> Result<(Self, DiskCapture), Failure> {
        use crate::anchored_local_read::same_snapshot;
        use rustix::fs::{Mode, OFlags, fstat, open};

        let database = std::fs::File::from(open(
            root.join(".semctx/semctx.db"),
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )?);
        let stamp = fstat(&database)?;
        let (metadata, raw) = Self::read(root, &database)?;
        expect(
            metadata.len() == 10,
            "requires ten TypeScript index metadata values",
        )?;
        let facts = Self::facts(&raw)?;
        let disk = disk_from_generation(&metadata, raw, purpose)?;
        let migration_stamp = if disk.migration_path.is_some() {
            expect(
                same_snapshot(&stamp, &fstat(&database)?),
                "the first TypeScript and SQL database changed during initial capture",
            )?;
            Some(stamp)
        } else {
            None
        };
        Ok((
            Self {
                database,
                migration_stamp,
                metadata,
                facts,
            },
            disk,
        ))
    }

    fn read(
        root: &Path,
        database: &std::fs::File,
    ) -> Result<
        (
            std::collections::BTreeMap<String, String>,
            semctx_index_write::IndexRows,
        ),
        Failure,
    > {
        use std::os::unix::fs::MetadataExt;
        let path = root.join(".semctx/semctx.db");
        let matches = || -> Result<(), Failure> {
            let held = database.metadata()?;
            let entry = std::fs::symlink_metadata(&path)?;
            expect(
                held.is_file()
                    && entry.is_file()
                    && (held.dev(), held.ino()) == (entry.dev(), entry.ino()),
                "the verified TypeScript database was replaced",
            )
        };
        matches()?;
        let snapshot = semctx_index_snapshot::read_immutable_checkpointed_index(
            root,
            semctx_index_write::read_checkpointed_generation,
        )?;
        matches()?;
        Ok(snapshot)
    }

    fn facts(raw: &semctx_index_write::IndexRows) -> Result<String, Failure> {
        Ok(digest_canonical(&json!([
            raw.nodes,
            raw.edges,
            raw.evidence,
            raw.claims
        ]))?)
    }

    fn revalidate(&self, root: &Path) -> Result<(), Failure> {
        let (metadata, raw) = Self::read(root, &self.database)?;
        expect(
            metadata == self.metadata && Self::facts(&raw)? == self.facts,
            "the verified TypeScript generation changed during the read",
        )
    }

    fn revalidate_scoped_first(
        &self,
        root: &Path,
        sources: &semctx_legacy_ts_observe::observation::LocalSourceFence,
        semantic_hash: &str,
    ) -> Result<(), Failure> {
        use crate::anchored_local_read::same_snapshot;
        use rustix::fs::{AtFlags, CWD, fstat, statat};

        let before_read = fstat(&self.database)?;
        let original = self.migration_stamp.as_ref().unwrap_or(&before_read);
        expect(
            same_snapshot(original, &before_read),
            "the first TypeScript database changed before final read validation",
        )?;
        self.revalidate(root)?;
        sources.revalidate(root)?;
        expect(
            observe_empty_model(root).map_err(|error| format!("{error:?}"))? == semantic_hash,
            "the first TypeScript semantic inputs changed during final read validation",
        )?;
        let path = semctx_index_snapshot::checkpointed_database_path(root)
            .map_err(|error| format!("{error:?}"))?;
        let named = statat(CWD, path, AtFlags::SYMLINK_NOFOLLOW)?;
        expect(
            same_snapshot(original, &named) && same_snapshot(original, &fstat(&self.database)?),
            "the first TypeScript database changed during final read validation",
        )
    }

    fn validate_meta(&self, disk: &DiskCapture, indexed: &IndexedInputs) -> Result<(), Failure> {
        let values = [
            ("indexed_at", indexed.captured_at.clone()),
            (
                "indexed_commit",
                indexed
                    .inputs
                    .head_commit
                    .clone()
                    .ok_or("missing indexed HEAD")?,
            ),
            ("indexed_repository_graph_hash", disk.graph_hash.clone()),
            (
                "schema_version",
                semctx_index_write::SCHEMA_VERSION.to_owned(),
            ),
            (
                "node_count",
                disk.rows["graph"]["nodes"]
                    .as_array()
                    .ok_or("missing nodes")?
                    .len()
                    .to_string(),
            ),
            (
                "edge_count",
                disk.rows["graph"]["edges"]
                    .as_array()
                    .ok_or("missing edges")?
                    .len()
                    .to_string(),
            ),
        ];
        expect(
            values
                .iter()
                .all(|(key, value)| self.metadata.get(*key) == Some(value)),
            "TypeScript metadata differs from the verified generation",
        )
    }
}

#[cfg(unix)]
fn disk_from_generation(
    metadata: &std::collections::BTreeMap<String, String>,
    raw: semctx_index_write::IndexRows,
    purpose: ReadPurpose,
) -> Result<DiskCapture, Failure> {
    disk_capture_with_scope(
        IndexHealthSnapshot {
            plane_a_index_snapshot: metadata.get("plane_a_index_snapshot_v1").cloned(),
            control_index_snapshot: metadata.get("control_index_snapshot_v1").cloned(),
            unresolved_reference_index: metadata
                .get("plane_a_unresolved_reference_index_v1")
                .cloned(),
            observed_hunk_index: metadata.get("control_observed_hunks_v1").cloned(),
            attestation_index: metadata.get("control_attestation_index_v1").cloned(),
            schema_version: metadata.get("schema_version").cloned(),
            nodes: raw.nodes,
            edges: raw.edges,
            evidence: raw.evidence,
            claims: raw.claims,
        },
        purpose,
    )
}

fn clean_git(root: &Path) -> Result<(Value, Vec<u8>, Vec<u8>), Failure> {
    let git = capture_clean_git_state(root)?;
    let observe = |args: &[&str]| -> Result<Vec<u8>, Failure> {
        let captured = git_object_output(root, args, 1024 * 1024)?;
        expect(
            captured.status.success() && captured.stderr.is_empty(),
            "Git capture refused",
        )?;
        Ok(captured.stdout)
    };
    let status = observe(&[
        "-c",
        "core.fsmonitor=false",
        "status",
        "--porcelain=v2",
        "--branch",
        "-z",
        "--untracked-files=all",
        "--ignore-submodules=none",
        "--",
        ".",
    ])?;
    let diff = observe(&[
        "-c",
        "diff.autoRefreshIndex=false",
        "diff",
        "--binary",
        "--full-index",
        "--no-ext-diff",
        "--no-textconv",
        "--no-renames",
        "HEAD",
        "--",
        ".",
    ])?;
    expect(
        diff.is_empty()
            && git["headCommit"]
                == observe_clean_status(&status).map_err(|error| format!("{error:?}"))?,
        "clean Git observations disagree",
    )?;
    Ok((git, status, diff))
}

fn assessment_has_bound_source(
    disk: &DiskCapture,
    report: &Value,
    captured: &Value,
) -> Result<(), Failure> {
    if report["verdict"] == "FRESH" {
        expect(
            captured["snapshot"] == disk.plane
                && captured["references"] == disk.references
                && captured["repositoryGraphHash"] == disk.graph_hash,
            "producer observation differs from stored binding",
        )
    } else {
        expect(
            report["verdict"] == "STALE"
                && report["reasons"].as_array().is_some_and(|reasons| {
                    reasons.iter().any(|reason| reason == "HEAD_MISMATCH")
                        && reasons.iter().all(|reason| {
                            matches!(
                                reason.as_str(),
                                Some("HEAD_MISMATCH" | "ANALYSIS_INPUT_MISMATCH")
                            )
                        })
                }),
            "status outside observed committed stale preview",
        )
    }
}

enum ReadBaseline {
    Absent,
    #[cfg(feature = "native-only")]
    LegacyBytes(Vec<u8>),
    #[cfg(all(unix, feature = "native-only"))]
    Held(semctx_verification_state_native::PriorBaseline),
}

impl ReadBaseline {
    fn matches(&self, root: &Path) -> bool {
        match self {
            Self::Absent => missing_baseline(root),
            #[cfg(feature = "native-only")]
            Self::LegacyBytes(bytes) => baseline_matches(root, Some(bytes)),
            #[cfg(all(unix, feature = "native-only"))]
            Self::Held(prior) => prior.revalidate(root).is_ok(),
        }
    }

    #[cfg(all(not(windows), feature = "native-only"))]
    fn bytes(&self) -> Option<&[u8]> {
        match self {
            Self::Absent => None,
            Self::LegacyBytes(bytes) => Some(bytes),
            #[cfg(unix)]
            Self::Held(prior) => Some(prior.bytes()),
        }
    }
}

struct ReadObservation {
    captured_at: String,
    source_digest: [u8; 32],
    config_source: String,
    git: (Value, Vec<u8>, Vec<u8>),
    semantic_hash: String,
    baseline: ReadBaseline,
    #[cfg(unix)]
    ordinary_generation: Option<OrdinaryGeneration>,
    #[cfg(all(unix, feature = "native-only"))]
    migration_sources: Option<semctx_legacy_ts_observe::observation::LocalSourceFence>,
}

impl ReadObservation {
    fn revalidate(&self, root: &Path, disk: Option<&DiskCapture>) -> Result<(), Failure> {
        #[cfg(unix)]
        if let Some(generation) = &self.ordinary_generation {
            #[cfg(feature = "native-only")]
            if let Some(sources) = &self.migration_sources {
                expect(
                    clean_git(root)? == self.git
                        && verified_config_source(root)? == self.config_source,
                    "TypeScript and SQL Git or config inputs changed during read",
                )?;
                generation.revalidate_scoped_first(root, sources, &self.semantic_hash)?;
                return expect(
                    self.baseline.matches(root),
                    "recorded checkpoint changed during read",
                );
            }
            expect(
                source_digest(root, &self.captured_at)? == self.source_digest
                    && clean_git(root)? == self.git
                    && observe_empty_model(root).map_err(|error| format!("{error:?}"))?
                        == self.semantic_hash
                    && verified_config_source(root)? == self.config_source,
                "preview state changed during read",
            )?;
            if disk.is_some_and(|disk| disk.root_adr) {
                let sources = semctx_legacy_ts_observe::observation::retain_local_sources(
                    root,
                    &self.captured_at,
                    self.source_digest,
                )?;
                generation.revalidate_scoped_first(root, &sources, &self.semantic_hash)?;
            } else {
                generation.revalidate(root)?;
            }
            return expect(
                self.baseline.matches(root),
                "recorded checkpoint changed during read",
            );
        }
        expect(
            source_digest(root, &self.captured_at)? == self.source_digest
                && clean_git(root)? == self.git
                && match disk {
                    Some(disk) => {
                        disk_capture(
                            read_checkpointed_index_health_snapshot(root)
                                .map_err(|error| format!("{error:?}"))?,
                        )? == *disk
                    }
                    None => true,
                }
                && self.baseline.matches(root)
                && observe_empty_model(root).map_err(|error| format!("{error:?}"))?
                    == self.semantic_hash
                && verified_config_source(root)? == self.config_source,
            "preview state changed during read",
        )
    }
}

pub(crate) struct VerifiedIndex {
    #[cfg(any(not(windows), feature = "legacy-typescript-windows-verify-preview"))]
    disk: DiskCapture,
    #[cfg(all(
        feature = "native-only",
        any(not(windows), feature = "legacy-typescript-windows-verify-preview")
    ))]
    observation: ReadObservation,
}

#[cfg(all(
    feature = "native-only",
    any(not(windows), feature = "legacy-typescript-windows-verify-preview")
))]
impl VerifiedIndex {
    pub(crate) fn rows(&self) -> &Value {
        &self.disk.rows
    }

    pub(crate) fn retained_config(&self) -> Result<Value, serde_json::Error> {
        serde_json::from_str(&self.observation.config_source)
    }

    #[cfg(not(windows))]
    pub(crate) fn contains_selected_typescript_path(&self, path: &str) -> bool {
        self.disk.plane["sidecar"]["discoveryLedger"]
            .as_array()
            .is_some_and(|ledger| {
                ledger.iter().any(|entry| {
                    entry["selectionDecision"] == "selected"
                        && entry["scope"]["language"] == "typescript"
                        && entry["scope"]["selectedPaths"] == json!([path])
                })
            })
    }

    pub(crate) fn revalidate(&self, root: &Path) -> Result<(), Failure> {
        self.observation.revalidate(root, Some(&self.disk))
    }
}

#[cfg(windows)]
pub(crate) fn assess(root: &Path) -> Result<(Value, Option<VerifiedIndex>), Failure> {
    assess_read(root, ReadProfile::Explicit)
}

pub(crate) fn assess_read(
    root: &Path,
    profile: ReadProfile,
) -> Result<(Value, Option<VerifiedIndex>), Failure> {
    assess_with_baseline(root, ReadBaseline::Absent, profile)
}

fn read_explicit_disk(root: &Path) -> Result<Result<DiskCapture, Value>, Failure> {
    let snapshot = match read_checkpointed_index_health_snapshot(root) {
        Ok(snapshot) => snapshot,
        Err(ReadinessError::RepoNotIndexed) => {
            return Ok(Err(unsealed(
                "REPOSITORY_NOT_INDEXED",
                "the repository has a configuration but no index",
                "semctx index --record",
            )));
        }
        Err(ReadinessError::ConfigNotFound) => {
            return Ok(Err(unsealed(
                "REPOSITORY_NOT_INITIALIZED",
                "no .semctx/config.json: the repository was never set up",
                "semctx setup",
            )));
        }
        Err(error) => return Err(format!("{error:?}").into()),
    };
    if snapshot
        .observed_hunk_index
        .as_ref()
        .is_some_and(|raw| serde_json::from_str::<Value>(raw).is_err())
    {
        return Ok(Err(invalid_snapshot()));
    }
    Ok(Ok(disk_capture(snapshot)?))
}

fn assess_with_baseline(
    root: &Path,
    baseline: ReadBaseline,
    profile: ReadProfile,
) -> Result<(Value, Option<VerifiedIndex>), Failure> {
    assess_with_purpose(root, baseline, profile, ReadPurpose::Existing)
}

fn assess_with_purpose(
    root: &Path,
    baseline: ReadBaseline,
    profile: ReadProfile,
    purpose: ReadPurpose,
) -> Result<(Value, Option<VerifiedIndex>), Failure> {
    #[cfg(windows)]
    let _ = purpose;
    expect(
        baseline.matches(root),
        "verification baseline outside preview scope",
    )?;
    #[cfg(unix)]
    let (disk, ordinary_generation) = match profile {
        ReadProfile::Ordinary => {
            #[cfg(feature = "native-only")]
            let purpose = if matches!(&baseline, ReadBaseline::Held(_)) {
                purpose
            } else {
                ReadPurpose::Existing
            };
            let (generation, disk) = OrdinaryGeneration::capture(root, purpose)?;
            (disk, Some(generation))
        }
        ReadProfile::Explicit => match read_explicit_disk(root)? {
            Ok(disk) => (disk, None),
            Err(status) => return Ok((status, None)),
        },
    };
    #[cfg(windows)]
    let disk = match read_explicit_disk(root)? {
        Ok(disk) => disk,
        Err(status) => return Ok((status, None)),
    };
    if profile == ReadProfile::Ordinary {
        expect(
            has_selected_typescript(&disk.plane),
            "missing selected TypeScript in the indexed generation",
        )?;
    }
    let indexed: IndexedInputs = serde_json::from_value(disk.control.clone())?;
    expect(
        indexed.schema_version == 2
            && canonical_recorded_time(&indexed.captured_at)
            && indexed.attestation_set_hash.is_none()
            && disk.schema == indexed.inputs.store_schema_version,
        "unsupported indexed metadata",
    )?;
    #[cfg(unix)]
    if let Some(generation) = &ordinary_generation {
        generation.validate_meta(&disk, &indexed)?;
    }
    let root_text = root.to_str().ok_or("non-UTF8 root")?;
    #[cfg(windows)]
    let root_text = root_text.replace('\\', "/");
    let version = tool_version().ok_or("tool version unavailable")?;
    let plane_hash = digest_canonical(&disk.plane)?;
    let references_hash = digest_canonical(&disk.references["references"])?;
    expect(
        indexed.inputs.repository_root == root_text
            && indexed.inputs.tool_version == version
            && indexed.inputs.repository_graph_hash == disk.graph_hash
            && disk.plane["repositoryGraphHash"] == disk.graph_hash
            && disk.plane["schemaVersion"] == 1
            && disk.plane["capturedAt"] == indexed.captured_at
            && disk.plane["sidecarDigest"] == digest_canonical(&disk.plane["sidecar"])?
            && disk.plane["workspaceDigest"] == digest_canonical(&disk.plane["workspace"])?
            && disk.references["kind"] == "plane_a_unresolved_reference_index"
            && disk.references["schemaVersion"] == 1
            && disk.references["references"].as_array().is_some()
            && disk.references["indexHash"] == references_hash
            && disk.plane["unresolvedReferenceIndexHash"] == references_hash
            && indexed.inputs.plane_a_index_snapshot_hash == plane_hash,
        "stored TypeScript binding invalid",
    )?;
    let git = clean_git(root)?;
    let config_source = verified_config_source(root)?;
    #[cfg(unix)]
    let request = match profile {
        ReadProfile::Explicit => Request::SnapshotAt(&indexed.captured_at),
        ReadProfile::Ordinary if disk.migration_path.is_some() => {
            Request::OrdinaryFirstMigrationAt(&indexed.captured_at)
        }
        ReadProfile::Ordinary if disk.root_adr => {
            Request::OrdinaryFirstRecordAt(&indexed.captured_at)
        }
        ReadProfile::Ordinary => Request::OrdinarySnapshotAt(&indexed.captured_at),
    };
    #[cfg(windows)]
    let request = Request::SnapshotAt(&indexed.captured_at);
    let observed = observe(root, request)?;
    let captured: Value = serde_json::from_str(&observed.json)?;
    #[cfg(all(unix, feature = "native-only"))]
    if disk.migration_path.is_some() {
        super::index_typescript_first::verify_migration_profile(root, &captured)?;
    }
    if disk.root_adr {
        expect(
            captured["claimVerdict"] == "direct-types-and-root-adr",
            "the TypeScript root ADR claims are not independently bound",
        )?;
    }
    expect(
        captured["toolVersion"] == version
            && captured["snapshot"]["sidecar"]["producerConfigurationDigest"]
                == disk.plane["sidecar"]["producerConfigurationDigest"],
        "stored configuration or tool differs from current producer",
    )?;
    #[cfg(all(unix, feature = "native-only"))]
    let migration_sources = if disk.migration_path.is_some() {
        Some(
            semctx_legacy_ts_observe::observation::retain_migration_sources(
                root,
                &indexed.captured_at,
                observed.source_digest,
            )?,
        )
    } else {
        None
    };
    let expected = prepare_publication(
        root,
        PublicationInput {
            captured_at: indexed.captured_at.clone(),
            repository_identity: format!(
                "repo:{}",
                root.file_name()
                    .and_then(|name| name.to_str())
                    .ok_or("invalid root")?
            ),
            git_status: git.1.clone(),
            tracked_patch: git.2.clone(),
            repository_graph_hash: disk.graph_hash.clone(),
            analysis_input_hash: captured["analysisInputHash"]
                .as_str()
                .ok_or("missing current analyzed inputs")?
                .into(),
            plane_a_index_snapshot_hash: plane_hash,
            store_schema_version: disk.schema,
            tool_version: version,
            attestation_absent: true,
        },
    )
    .map_err(|error| format!("{error:?}"))?;
    let current: IndexedInputs = serde_json::from_str(
        expected
            .metadata
            .get("control_index_snapshot_v1")
            .ok_or("missing current inputs")?,
    )?;
    let expected_hunks: Value = serde_json::from_str(
        expected
            .metadata
            .get("control_observed_hunks_v1")
            .ok_or("missing observed hunks")?,
    )?;
    expect(
        expected_hunks == disk.hunks
            && current.observed_hunk_index_hash == indexed.observed_hunk_index_hash
            && current.inputs.semantic_model_hash == indexed.inputs.semantic_model_hash
            && current.inputs.working_diff_hash == indexed.inputs.working_diff_hash,
        "unsupported observed-hunk or semantic binding",
    )?;
    let time = indexed.captured_at.clone();
    let seal = assemble_seal(&SealInput {
        current: current.inputs,
        indexed,
    })
    .map_err(|error| format!("{error:?}"))?;
    let status = status_report(seal)?;
    if profile == ReadProfile::Ordinary {
        expect(
            status["verdict"] == "FRESH",
            "ordinary TypeScript read requires the current indexed generation",
        )?;
    }
    assessment_has_bound_source(&disk, &status, &captured)?;
    if profile == ReadProfile::Ordinary {
        expect(
            status["verdict"] == "FRESH",
            "ordinary TypeScript read requires the current indexed generation",
        )?;
    }
    let observation = ReadObservation {
        captured_at: time,
        source_digest: observed.source_digest,
        config_source,
        git,
        baseline,
        #[cfg(unix)]
        ordinary_generation,
        #[cfg(all(unix, feature = "native-only"))]
        migration_sources,
        semantic_hash: status["freshnessSeal"]["semanticModelHash"]
            .as_str()
            .ok_or("semantic model hash absent")?
            .to_owned(),
    };
    observation.revalidate(root, Some(&disk))?;
    let verified = (status["verdict"] == "FRESH").then_some(VerifiedIndex {
        #[cfg(any(not(windows), feature = "legacy-typescript-windows-verify-preview"))]
        disk,
        #[cfg(all(
            feature = "native-only",
            any(not(windows), feature = "legacy-typescript-windows-verify-preview")
        ))]
        observation,
    });
    Ok((status, verified))
}

#[cfg(all(
    windows,
    feature = "native-only",
    feature = "legacy-typescript-windows-verify-preview"
))]
fn windows_prior_status(
    parsed: &semctx_cli_args::ParsedArgs<'_>,
) -> Option<(String, Option<String>, i32)> {
    if parsed.positionals() != ["status"]
        || !parsed.flag_bool("json")
        || !parsed.flag_bool("legacy-typescript-index-preview")
        || !parsed.duplicate_flags().is_empty()
        || parsed.flags().iter().any(|(name, _)| {
            !matches!(
                *name,
                "json"
                    | "root"
                    | "legacy-typescript-index-preview"
                    | "legacy-typescript-prior-preview"
            )
        })
    {
        return None;
    }
    let raw = match parsed.flag_string("root") {
        Some(root) if !root.is_empty() && !root.starts_with('-') => root,
        None if !parsed.flags().iter().any(|(name, _)| *name == "root") => ".",
        _ => return None,
    };
    let anchor = semctx_legacy_ts_observe::WindowsStatusRoot::open(Path::new(raw)).ok()?;
    if !anchor.has_database() {
        return None;
    }
    let root = anchor.path();
    let prior = semctx_verification_state_native::capture_baseline(root).ok()?;
    let (fresh, verified) = assess_with_baseline(
        root,
        ReadBaseline::LegacyBytes(prior.bytes().to_vec()),
        ReadProfile::Explicit,
    )
    .ok()?;
    let verified = verified.filter(|_| fresh["canRunHighRiskControl"] == true)?;
    require_current_prior(&fresh, &verified, prior.bytes(), ReadProfile::Explicit).ok()?;
    let output = canonical_json(&fresh).ok()?;
    verified.revalidate(root).ok()?;
    prior.revalidate(root).ok()?;
    Some((output, status_warning(&fresh), 0))
}

#[cfg(all(
    feature = "native-only",
    any(not(windows), feature = "legacy-typescript-windows-verify-preview")
))]
fn require_current_prior(
    fresh: &Value,
    verified: &VerifiedIndex,
    bytes: &[u8],
    profile: ReadProfile,
) -> Result<(), Failure> {
    use semctx_verification_state_native::{
        fingerprint_verification_source, verification_state_bytes,
    };

    let (git, _, patch) = &verified.observation.git;
    let baseline: Value = serde_json::from_slice(bytes)?;
    let recorded_at = baseline["recordedAt"]
        .as_str()
        .ok_or("missing prior timestamp")?;
    let indexed_at = fresh["freshnessSeal"]["indexedAt"]
        .as_str()
        .ok_or("missing index timestamp")?;
    let timestamp_matches = match profile {
        ReadProfile::Explicit => recorded_at == indexed_at,
        ReadProfile::Ordinary if verified.disk.requires_first_checkpoint() => {
            recorded_at == indexed_at && recorded_at <= verification_time()?.as_str()
        }
        ReadProfile::Ordinary => {
            canonical_recorded_time(recorded_at)
                && recorded_at >= indexed_at
                && recorded_at <= verification_time()?.as_str()
        }
    };
    expect(
        timestamp_matches,
        "prior timestamp does not bind the indexed first generation",
    )?;
    let config = verified.retained_config()?;
    let report =
        semctx_verify_diff::compute_legacy_diff(&[], verified.rows(), &config, &[])?.report;
    if verified.disk.requires_first_checkpoint() {
        expect(
            report["verdict"] == "PASS",
            "the scoped first TypeScript evidence did not pass",
        )?;
    }
    let head = git["headCommit"]
        .as_str()
        .ok_or("missing independently observed HEAD")?;
    let input = json!({
        "before": git, "after": git,
        "analyzedSourceHash": fingerprint_verification_source(head, patch),
        "verdict": report["verdict"], "recordedAt": recorded_at,
    });
    expect(
        verification_state_bytes(&input.to_string())? == bytes,
        "prior bytes differ from independent first-generation verification",
    )
}

#[cfg(all(
    feature = "native-only",
    any(not(windows), feature = "legacy-typescript-windows-verify-preview")
))]
fn verification_time() -> Result<String, time::error::Format> {
    time::OffsetDateTime::now_utc().format(time::macros::format_description!(
        "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z"
    ))
}

#[cfg(all(unix, feature = "native-only"))]
impl VerifiedIndex {
    pub(crate) fn renew_baseline(&self, root: &Path, verdict: &Value) -> Result<(), Failure> {
        use semctx_verification_state_native::{
            fingerprint_verification_source, replace_baseline_if,
        };

        let ReadBaseline::Held(prior) = &self.observation.baseline else {
            return Err("renewal requires a held prior verification baseline".into());
        };
        let (git, _, patch) = &self.observation.git;
        let head = git["headCommit"].as_str().ok_or("missing observed HEAD")?;
        let prior_state: Value = serde_json::from_slice(prior.bytes())?;
        let prior_time = prior_state["recordedAt"]
            .as_str()
            .ok_or("missing prior timestamp")?;
        let recorded_at = verification_time()?;
        expect(
            recorded_at.as_str() >= prior_time,
            "verification clock precedes the prior baseline",
        )?;
        let input = json!({
            "before": git, "after": git,
            "analyzedSourceHash": fingerprint_verification_source(head, patch),
            "verdict": verdict, "recordedAt": recorded_at,
        });
        let local_sources = semctx_legacy_ts_observe::observation::retain_local_sources(
            root,
            &self.observation.captured_at,
            self.observation.source_digest,
        )?;
        replace_baseline_if(root, prior, &input.to_string(), || {
            self.revalidate(root)
                .and_then(|()| local_sources.revalidate(root))
                .map_err(|error| std::io::Error::other(error.to_string()))
        })?;
        Ok(())
    }

    pub(crate) fn revalidate_replacement_inputs(&self, root: &Path) -> Result<(), Failure> {
        self.observation.revalidate(root, None)
    }
}

#[cfg(all(unix, feature = "native-only"))]
pub(crate) fn assess_replacement(
    root: &Path,
    prior: &semctx_verification_state_native::PriorBaseline,
    generation: &semctx_index_write::IndexGeneration,
    profile: ReadProfile,
) -> Result<VerifiedIndex, Failure> {
    let (fresh, verified) = assess_with_baseline(
        root,
        ReadBaseline::LegacyBytes(prior.bytes().to_vec()),
        ReadProfile::Explicit,
    )?;
    let verified = verified
        .filter(|_| fresh["canRunHighRiskControl"] == true)
        .ok_or("requires a fresh independently verified legacy TypeScript index")?;
    require_current_prior(&fresh, &verified, prior.bytes(), profile)?;
    let metadata = generation.metadata();
    let raw = generation.raw_repository_rows()?;
    let seal = &fresh["freshnessSeal"];
    let scalar = |key: &str| metadata.get(key).map(String::as_str);
    expect(
        metadata.len() == 10
            && scalar("indexed_at") == seal["indexedAt"].as_str()
            && scalar("indexed_commit") == seal["indexedHeadCommit"].as_str()
            && scalar("indexed_repository_graph_hash") == seal["repositoryGraphHash"].as_str()
            && scalar("node_count") == Some(raw.nodes.len().to_string().as_str())
            && scalar("edge_count") == Some(raw.edges.len().to_string().as_str())
            && disk_from_generation(metadata, raw, ReadPurpose::Existing)? == verified.disk,
        "replacement generation differs from verified legacy TypeScript index",
    )?;
    verified.revalidate(root)?;
    prior.revalidate(root)?;
    Ok(verified)
}

#[cfg(all(not(windows), feature = "native-only"))]
pub(crate) fn assess_prior(
    root: &Path,
    profile: ReadProfile,
) -> Result<(Value, VerifiedIndex), Failure> {
    assess_prior_with_purpose(root, profile, ReadPurpose::Existing)
}

#[cfg(all(not(windows), feature = "native-only"))]
fn assess_prior_with_purpose(
    root: &Path,
    profile: ReadProfile,
    purpose: ReadPurpose,
) -> Result<(Value, VerifiedIndex), Failure> {
    use semctx_verification_state_native::capture_baseline;

    let baseline = match capture_baseline(root) {
        #[cfg(unix)]
        Ok(prior) if profile == ReadProfile::Ordinary => ReadBaseline::Held(prior),
        Ok(prior) => ReadBaseline::LegacyBytes(prior.bytes().to_vec()),
        Err(_) if profile == ReadProfile::Explicit && reads_truncated_baseline(root)? => {
            ReadBaseline::LegacyBytes(b"{".to_vec())
        }
        Err(error) => return Err(error.into()),
    };
    let (fresh, verified) = assess_with_purpose(root, baseline, profile, purpose)?;
    let verified =
        verified.ok_or("requires a fresh independently verified legacy TypeScript index")?;
    let bytes = verified
        .observation
        .baseline
        .bytes()
        .ok_or("missing recorded checkpoint")?;
    let (git, _, _) = &verified.observation.git;
    let status = if verified.disk.requires_first_checkpoint() {
        require_current_prior(&fresh, &verified, bytes, profile)?;
        fresh
    } else if bytes == b"{" {
        invalid_baseline_status()
    } else {
        let baseline: Value = serde_json::from_slice(bytes)?;
        if baseline["contentStateHash"] != git["contentStateHash"]
            || baseline["repositoryStateHash"] != git["repositoryStateHash"]
        {
            super::index_read::stale_baseline_status()
        } else {
            require_current_prior(&fresh, &verified, bytes, profile)?;
            fresh
        }
    };
    verified.revalidate(root)?;
    expect(
        verified.observation.baseline.matches(root),
        "prior evidence changed before reporting",
    )?;
    Ok((status, verified))
}

#[cfg(all(not(windows), feature = "native-only"))]
fn invalid_baseline_status() -> Value {
    json!({
        "schemaVersion": 1, "kind": "control_freshness_status", "basis": "control_index_snapshot_v1",
        "verdict": "UNSEALED", "canRunHighRiskControl": false, "freshnessSeal": null,
        "reasons": ["SEMANTIC_LIFECYCLE_INVALID"],
        "explanation": [{
            "code": "EVIDENCE_BASELINE_INVALID",
            "reason": "SEMANTIC_LIFECYCLE_INVALID",
            "detail": "The recorded verification baseline is malformed or cannot be compared to the repository.",
            "remedy": null,
        }],
    })
}

use semctx_co_change::{GitCapture, historical_co_changes};
use semctx_index_snapshot::{decode_index_facts, read_checkpointed_index_health_snapshot};
use semctx_index_write::{
    SCHEMA_VERSION, capture_index_generation, replace_index_generation, write_initial_index,
};
use semctx_sql_index::{
    DocumentProjectionError, PreparedIndex, analysis_input_hash, capture,
    prepare_clean_markdown_relations, prepare_index,
};
use semctx_verification_state_native::{capture_recordable_git_observation, publish_first};
use semctx_verify_diff::{LegacyVerification, compute_legacy_diff, legacy_changed_files};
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
    Indexed {
        payload: Value,
        json: bool,
        stale_baseline: bool,
        default_base: String,
    },
    Recorded {
        payload: Value,
        destination: PathBuf,
        json: bool,
    },
    Rebuilt(String),
    #[cfg(all(unix, feature = "native-only"))]
    UntrackedInput(Vec<String>),
    ConflictingFacts(DocumentProjectionError),
}

pub(crate) enum Baseline {
    Absent,
    #[cfg(any(unix, windows))]
    Existing(semctx_verification_state_native::PriorBaseline),
}

impl Baseline {
    pub(crate) fn capture(root: &Path) -> Option<Self> {
        if missing(&root.join(STATE_PATH)) {
            return Some(Self::Absent);
        }
        #[cfg(any(unix, windows))]
        return semctx_verification_state_native::capture_baseline(root)
            .ok()
            .map(Self::Existing);
        #[cfg(not(any(unix, windows)))]
        None
    }

    pub(crate) fn still_matches(&self, root: &Path) -> bool {
        match (self, Self::capture(root)) {
            (Self::Absent, Some(Self::Absent)) => true,
            #[cfg(any(unix, windows))]
            (Self::Existing(prior), Some(Self::Existing(current))) => {
                prior.bytes() == current.bytes()
            }
            _ => false,
        }
    }

    pub(crate) fn write(&self, root: &Path, input: &str) -> std::io::Result<()> {
        match self {
            Self::Absent => publish_first(root, input),
            #[cfg(any(unix, windows))]
            Self::Existing(prior) => {
                semctx_verification_state_native::replace_baseline(root, prior, input)
            }
        }
    }

    pub(crate) fn is_stale(&self, observed: &Value) -> bool {
        match self {
            Self::Absent => false,
            #[cfg(any(unix, windows))]
            Self::Existing(prior) => {
                serde_json::from_slice::<Value>(prior.bytes()).is_ok_and(|recorded| {
                    ["contentStateHash", "repositoryStateHash"]
                        .iter()
                        .any(|field| recorded[*field] != observed[*field])
                })
            }
        }
    }
}

impl Outcome {
    pub(crate) fn write(self) -> i32 {
        match self {
            Self::Indexed {
                payload,
                json,
                stale_baseline,
                default_base,
            } => {
                if stale_baseline {
                    eprintln!(
                        "{} The stale verification baseline was preserved. Run semctx index --record to rebuild, verify and record current evidence.",
                        paint("WARN", 33)
                    );
                }
                if json {
                    println!("{payload:#}");
                } else {
                    print_index_summary(&payload);
                    println!(
                        "\n{}",
                        paint(
                            &format!("Next: semctx verify diff --base {default_base}"),
                            2
                        )
                    );
                }
                0
            }
            Self::Recorded {
                payload,
                destination,
                json,
            } => {
                if json {
                    println!("{payload:#}");
                } else {
                    print_recovery(&payload, &destination);
                }
                if payload["verification"]["report"]["verdict"] == "BLOCK" {
                    3
                } else {
                    0
                }
            }
            #[cfg(all(unix, feature = "native-only"))]
            Self::UntrackedInput(paths) => {
                eprintln!(
                    "{} [INVALID_TASK_INPUT] --record refuses non-ignored untracked files because working-tree verification cannot analyze them; add, remove, or ignore them first",
                    paint("ERROR", 31),
                );
                println!("{:#}", json!({"untrackedPaths": paths}));
                1
            }
            Self::ConflictingFacts(error) => {
                eprintln!("{} {error}", paint("ERROR", 31));
                1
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
        || !parsed.duplicate_flags().is_empty()
        || parsed
            .flags()
            .iter()
            .any(|(name, _)| !matches!(*name, "record" | "root" | "json" | "workers"))
    {
        return None;
    }
    #[cfg(all(feature = "native-only", any(unix, windows)))]
    let candidate_anchor = if parsed.flag_bool("record") {
        let caller_root = parsed
            .flag_string("root")
            .map(Path::new)
            .unwrap_or(Path::new("."));
        semctx_index_write::FirstIndexWorkspace::from_root(caller_root).ok()
    } else {
        None
    };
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
    let destination = root.join(STATE_PATH);
    let record = parsed.flag_bool("record");
    let json = parsed.flag_bool("json");
    let baseline = Baseline::capture(root)?;
    let default_base = if record || json {
        String::new()
    } else {
        default_branch_base(root)?
    };
    let app: Value = serde_json::from_str(APP_SERVICES).ok()?;
    let version = format!("{}@{}", app["name"].as_str()?, app["version"].as_str()?);
    let recorded_at = time::OffsetDateTime::now_utc()
        .format(ISO_MILLISECONDS)
        .ok()?;
    let before = match capture_recordable_git_observation(root) {
        Ok(before) => before,
        #[cfg(all(unix, feature = "native-only"))]
        Err(error) if record && json => {
            let caller_root = parsed
                .flag_string("root")
                .map(Path::new)
                .unwrap_or(Path::new("."));
            return semctx_verification_state_native::observe_untracked_record_refusal(
                caller_root,
                &error,
            )
            .ok()
            .flatten()
            .map(Outcome::UntrackedInput);
        }
        Err(_) => return None,
    };
    let capture_before = capture(root).ok()?;
    validate_change_scope(&before.1, &capture_before).ok()?;
    let (prepared, markdown_relations) =
        match prepare_index(root, &capture_before, &recorded_at, &version) {
            Ok(prepared) => (prepared, false),
            Err(_) if before.1.is_empty() && matches!(baseline, Baseline::Absent) => {
                match prepare_clean_markdown_relations(
                    root,
                    &capture_before,
                    &recorded_at,
                    &version,
                ) {
                    Ok(prepared)
                        if !record || markdown_record_scope(&capture_before, &prepared) =>
                    {
                        (prepared, true)
                    }
                    Ok(_) => return None,
                    Err(error) => {
                        let conflict = error.downcast::<DocumentProjectionError>().ok()?;
                        if !matches!(*conflict, DocumentProjectionError::FactIdConflict { .. }) {
                            return None;
                        }
                        return Some(Outcome::ConflictingFacts(*conflict));
                    }
                }
            }
            Err(_) => return None,
        };
    let mut payload = index_payload(&prepared, workers).ok()?;
    let database = root.join(DATABASE_PATH);
    let first_annotation = record && first_annotation_graph(&prepared.rows);
    #[cfg(all(feature = "native-only", any(unix, windows)))]
    let annotation_anchor = if first_annotation {
        if !missing(&database) {
            return None;
        }
        Some(candidate_anchor?)
    } else {
        drop(candidate_anchor);
        None
    };
    #[cfg(not(all(feature = "native-only", any(unix, windows))))]
    if first_annotation {
        return None;
    }
    let prior = capture_index_generation(&database).ok();
    if prior.as_ref().is_some_and(|generation| {
        generation
            .metadata()
            .contains_key("control_attestation_index_v1")
    }) {
        return None;
    }
    let mut snapshot = prepared.rows.clone();
    snapshot["metadata"] = json!(prepared.metadata);
    let snapshot = serde_json::from_value(snapshot).ok()?;
    if capture_recordable_git_observation(root).ok()? != before
        || capture(root).ok()? != capture_before
        || !baseline.still_matches(root)
    {
        return None;
    }
    if markdown_relations {
        semctx_sql_index::revalidate_markdown_relation_inputs(root, &capture_before, &prepared)
            .ok()?;
        if !baseline.still_matches(root) {
            return None;
        }
    }
    if first_annotation {
        #[cfg(all(feature = "native-only", any(unix, windows)))]
        {
            let anchor = annotation_anchor.as_ref()?;
            anchor
                .publish_first_if(&snapshot, |_| {
                    let bound = anchor.root_path();
                    if capture_recordable_git_observation(bound)? != before
                        || capture(bound)? != capture_before
                        || !baseline.still_matches(bound)
                    {
                        return Err("decision index inputs changed before first publication".into());
                    }
                    semctx_sql_index::revalidate_markdown_relation_inputs(
                        bound,
                        &capture_before,
                        &prepared,
                    )
                })
                .ok()?;
        }
    } else if let Some(prior) = prior {
        replace_index_generation(&database, &prior, &snapshot).ok()?;
    } else {
        write_initial_index(&database, &snapshot).ok()?;
    }
    if !record {
        return Some(Outcome::Indexed {
            payload,
            json,
            stale_baseline: baseline.is_stale(&before.0),
            default_base,
        });
    }
    #[cfg(all(feature = "native-only", any(unix, windows)))]
    let root = annotation_anchor
        .as_ref()
        .map_or(root, semctx_index_write::FirstIndexWorkspace::root_path);
    let result = verify_rebuilt_index(
        root,
        &prepared,
        &before,
        &capture_before,
        &recorded_at,
        &baseline,
        |input| {
            #[cfg(all(feature = "native-only", unix))]
            if let Some(anchor) = &annotation_anchor {
                let workspace = anchor.current_workspace()?;
                return semctx_verification_state_native::publish_first_in_workspace(
                    workspace, input,
                );
            }
            baseline.write(root, input)
        },
    );
    Some(match result {
        Ok(report) => {
            payload["verification"] = json!({"recorded": true, "report": report});
            Outcome::Recorded {
                payload,
                destination,
                json,
            }
        }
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

fn print_index_summary(payload: &Value) {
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
    if let Some(references) = payload["unresolvedReferences"]
        .as_array()
        .filter(|references| !references.is_empty())
    {
        println!("\n{}", paint("Unresolved authored references", 1));
        eprintln!(
            "{}   {} declared reference(s) name a target this repository does not contain",
            paint("WARN", 33),
            references.len()
        );
        for reference in references {
            println!(
                "{}",
                paint(
                    &format!(
                        "  {} —{}→ {}",
                        reference["from"].as_str().unwrap_or_default(),
                        reference["kind"].as_str().unwrap_or_default(),
                        reference["missing"].as_str().unwrap_or_default()
                    ),
                    2
                )
            );
        }
    }
}

fn print_recovery(payload: &Value, destination: &Path) {
    print_index_summary(payload);
    let report = &payload["verification"]["report"];
    let (label, color, prefix, summary) = match report["verdict"].as_str() {
        Some("BLOCK") => ("BLOCK", 31, "ERROR", "blocking violations present"),
        Some("WARN") => ("WARN", 33, "WARN", "non-blocking warnings present"),
        _ => ("PASS", 32, "OK", "no blocking violations"),
    };
    println!(
        "\n{}\n  verdict: {}",
        paint("Recovery verification", 1),
        paint(label, color)
    );
    if let Some(unknowns) = report["unknowns"]
        .as_array()
        .filter(|entries| !entries.is_empty())
    {
        println!("\n{}", paint("Unknowns", 1));
        for unknown in unknowns.iter().filter_map(Value::as_str) {
            println!("  {} {unknown}", paint("?", 2));
        }
    }
    println!(
        "\n{}",
        paint(
            &format!("recorded verification state -> {}", destination.display()),
            2
        )
    );
    let message = format!("{} evidence recorded — {summary}", paint(prefix, color));
    if label == "PASS" {
        println!("{message}");
    } else {
        eprintln!("{message}");
    }
}

pub(crate) fn default_branch_base(root: &Path) -> Option<String> {
    let capture = semctx_git_observation::git_object_output(
        root,
        &["for-each-ref", "--format=%(symref)", "refs/remotes/**/HEAD"],
        1024 * 1024,
    );
    let fallback = || Some("<ref>".to_owned());
    let Ok(output) = capture else {
        return fallback();
    };
    if !output.status.success() {
        return fallback();
    }
    let text = std::str::from_utf8(&output.stdout).ok()?;
    let branches: std::collections::BTreeSet<_> =
        text.lines().filter(|branch| !branch.is_empty()).collect();
    let mut branches = branches.into_iter();
    let Some(branch) = branches.next() else {
        return fallback();
    };
    if branches.next().is_some() || !branch.starts_with("refs/remotes/") {
        return fallback();
    }
    if !branch.is_ascii() {
        return None;
    }
    if !branch
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || b"._/+#-".contains(&byte))
    {
        return fallback();
    }
    let commit = format!("{branch}^{{commit}}");
    if !semctx_git_observation::git_object_output(
        root,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            "--end-of-options",
            &commit,
        ],
        1024 * 1024,
    )
    .is_ok_and(|output| output.status.success())
    {
        return fallback();
    }
    Some(branch.to_owned())
}

fn missing(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_err_and(|error| error.kind() == ErrorKind::NotFound)
}

pub(crate) fn check_rebuilt_index(
    root: &Path,
    prepared: &PreparedIndex,
) -> Result<Value, Box<dyn Error>> {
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
    {
        return Err("the analyzed index changed while recovery verification was running".into());
    }
    let rows = if deprecation_claims(&prepared.rows) || first_annotation_graph(&prepared.rows) {
        semctx_index_snapshot::decode_markdown_relation_facts(snapshot)?
    } else {
        decode_index_facts(snapshot)?
    };
    if semctx_index_publication::repository_facts_hash(&rows)?
        != prepared.seal["repositoryGraphHash"]
    {
        return Err("the analyzed index changed while recovery verification was running".into());
    }
    Ok(rows)
}

pub(crate) fn validate_change_scope(
    diff: &[u8],
    capture: &Value,
) -> Result<Vec<String>, Box<dyn Error>> {
    let changed = legacy_changed_files(diff)?;
    let tracked_patch: Vec<u8> = serde_json::from_value(capture["trackedPatch"].clone())?;
    let files = capture["files"]
        .as_array()
        .ok_or("missing selected SQL source files")?;
    if changed != legacy_changed_files(&tracked_patch)?
        || changed
            .iter()
            .any(|path| !files.iter().any(|file| file["relPath"] == *path))
    {
        return Err("Git verification and indexed SQL change scopes disagree".into());
    }
    Ok(changed)
}

pub(crate) fn verify_worktree(
    root: &Path,
    observation: &(Value, Vec<u8>),
    captured: &Value,
    rows: &Value,
) -> Result<LegacyVerification, Box<dyn Error>> {
    let changed = validate_change_scope(&observation.1, captured)?;
    let head = observation.0["headCommit"]
        .as_str()
        .ok_or("missing verified HEAD")?;
    let changes = historical_co_changes(&changed, head, || -> std::io::Result<GitCapture> {
        let output = semctx_git_observation::git_object_output(
            root,
            &[
                "log",
                "--no-merges",
                "--name-status",
                "--find-renames",
                "--format=%x1e",
                "-n",
                "400",
                head,
                "--",
            ],
            256 * 1024 * 1024,
        )?;
        Ok(GitCapture {
            success: output.status.success(),
            stdout: output.stdout,
            stderr: output.stderr,
        })
    })
    .map_err(|error| format!("cannot observe co-change history: {error:?}"))?;
    Ok(compute_legacy_diff(
        &observation.1,
        rows,
        &captured["config"],
        &changes,
    )?)
}

fn markdown_record_scope(capture: &Value, prepared: &PreparedIndex) -> bool {
    capture["files"].as_array().is_some_and(|files| {
        files.iter().all(|file| {
            file["relPath"]
                .as_str()
                .is_some_and(|path| path.ends_with(".md") || path.ends_with(".mdx"))
        })
    }) && (deprecation_graph(&prepared.rows) || first_annotation_graph(&prepared.rows))
        && prepared.rows["unresolvedReferences"] == json!([])
}

fn deprecation_claims(rows: &Value) -> bool {
    rows["claims"].as_array().is_some_and(|claims| {
        !claims.is_empty() && claims.iter().all(|claim| claim["kind"] == "deprecation")
    })
}

fn deprecation_graph(rows: &Value) -> bool {
    deprecation_claims(rows)
        && rows["graph"]["edges"]
            .as_array()
            .is_some_and(|edges| edges.iter().all(|edge| edge["kind"] == "belongs_to"))
}

fn first_annotation_graph(rows: &Value) -> bool {
    decision_graph(rows) || documented_invariant_graph(rows)
}

fn documented_invariant_graph(rows: &Value) -> bool {
    let (Some(claims), Some(nodes), Some(edges)) = (
        rows["claims"].as_array(),
        rows["graph"]["nodes"].as_array(),
        rows["graph"]["edges"].as_array(),
    ) else {
        return false;
    };
    let [claim] = claims.as_slice() else {
        return false;
    };
    if claim["kind"] != "invariant" || claim["verificationStatus"] != "documented" {
        return false;
    }
    let mut invariants = nodes.iter().filter(|node| node["kind"] == "invariant");
    let Some(invariant) = invariants.next() else {
        return false;
    };
    if invariants.next().is_some()
        || invariant["tags"] != json!(["from-doc"])
        || claim["subjectNodeIds"] != json!([invariant["id"]])
        || !nodes.iter().all(|node| {
            matches!(
                node["kind"].as_str(),
                Some("repository" | "document" | "invariant")
            )
        })
    {
        return false;
    }
    let mut links = edges.iter().filter(|edge| edge["kind"] == "documents");
    let Some(link) = links.next() else {
        return false;
    };
    links.next().is_none()
        && link["to"] == invariant["id"]
        && nodes.iter().any(|doc| {
            doc["kind"] == "document"
                && doc["id"] == link["from"]
                && doc["evidence"].as_array().is_some_and(|sources| {
                    matches!(sources.as_slice(), [source]
                        if source["filePath"] == doc["filePath"] && source["sourceKind"] == "document")
                })
                && doc["evidence"] == invariant["evidence"]
                && doc["evidence"] == link["evidence"]
        })
        && edges.iter().all(|edge| match edge["kind"].as_str() {
            Some("documents") => true,
            Some("belongs_to") => {
                edge["from"]
                    .as_str()
                    .is_some_and(|from| from.starts_with("doc:"))
                    && edge["to"]
                        .as_str()
                        .is_some_and(|to| to.starts_with("repo:"))
            }
            _ => false,
        })
}

fn decision_graph(rows: &Value) -> bool {
    let (Some(claims), Some(nodes), Some(edges)) = (
        rows["claims"].as_array(),
        rows["graph"]["nodes"].as_array(),
        rows["graph"]["edges"].as_array(),
    ) else {
        return false;
    };
    let [claim] = claims.as_slice() else {
        return false;
    };
    let Some(subjects) = claim["subjectNodeIds"].as_array() else {
        return false;
    };
    let [subject] = subjects.as_slice() else {
        return false;
    };
    if claim["kind"] != "decision" || claim["verificationStatus"] != "documented" {
        return false;
    }
    let mut decision = nodes.iter().filter(|node| node["kind"] == "decision");
    let Some(node) = decision.next() else {
        return false;
    };
    decision.next().is_none()
        && &node["id"] == subject
        && nodes.iter().all(|node| {
            matches!(
                node["kind"].as_str(),
                Some("repository" | "document" | "decision")
            )
        })
        && edges
            .iter()
            .filter(|edge| edge["kind"] == "decides")
            .count()
            == 1
        && edges.iter().all(|edge| match edge["kind"].as_str() {
            Some("decides") => {
                &edge["to"] == subject
                    && nodes.iter().any(|doc| {
                        doc["kind"] == "document"
                            && doc["id"] == edge["from"]
                            && doc["filePath"] == node["filePath"]
                    })
            }
            Some("belongs_to") => {
                edge["from"]
                    .as_str()
                    .is_some_and(|from| from.starts_with("doc:"))
                    && edge["to"]
                        .as_str()
                        .is_some_and(|to| to.starts_with("repo:"))
            }
            _ => false,
        })
}

pub(crate) fn validate_markdown_record_baseline(
    root: &Path,
    git: &(Value, Vec<u8>),
    capture: &Value,
    prepared: &PreparedIndex,
    baseline: &[u8],
) -> Result<(), Box<dyn Error>> {
    if !git.1.is_empty() || !markdown_record_scope(capture, prepared) {
        return Err("unsupported Markdown relation baseline".into());
    }
    let report = verify_worktree(root, git, capture, &prepared.rows)?.report;
    let input = recording_input(
        &git.0,
        &git.0,
        &git.0,
        &report,
        prepared.seal["indexedAt"]
            .as_str()
            .ok_or("missing index time")?,
    );
    if semctx_verification_state_native::verification_state_bytes(&input)? != baseline {
        return Err("unsupported Markdown relation baseline".into());
    }
    Ok(())
}

fn recording_input(
    before: &Value,
    after: &Value,
    analyzed: &Value,
    report: &Value,
    recorded_at: &str,
) -> String {
    json!({
        "before": before, "after": after, "analyzedSourceHash": analyzed["analyzedSourceHash"],
        "verdict": report["verdict"], "recordedAt": recorded_at,
    })
    .to_string()
}

fn verify_rebuilt_index(
    root: &Path,
    prepared: &PreparedIndex,
    before: &(Value, Vec<u8>),
    capture_before: &Value,
    recorded_at: &str,
    baseline: &Baseline,
    publish: impl FnOnce(&str) -> std::io::Result<()>,
) -> Result<Value, Box<dyn Error>> {
    let rows = check_rebuilt_index(root, prepared)?;
    let analyzed = capture_recordable_git_observation(root)?;
    let current_capture = capture(root)?;
    if &analyzed != before
        || analyzed.0["headCommit"] != prepared.seal["indexedHeadCommit"]
        || analysis_input_hash(&current_capture)? != prepared.seal["indexedAnalysisInputHash"]
        || &current_capture != capture_before
        || !baseline.still_matches(root)
    {
        return Err("the rebuilt index inputs changed during recovery".into());
    }
    let markdown = markdown_record_scope(capture_before, prepared);
    if markdown && (!analyzed.1.is_empty() || !matches!(baseline, Baseline::Absent)) {
        return Err("unsupported Markdown recovery scope".into());
    }
    let prepare = if markdown {
        prepare_clean_markdown_relations
    } else {
        prepare_index
    };
    let current = prepare(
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
    let report = verify_worktree(root, &analyzed, &current_capture, &rows)?.report;
    let after = capture_recordable_git_observation(root)?;
    let capture_after = capture(root)?;
    let final_index = prepare(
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
        || after != analyzed
        || !baseline.still_matches(root)
    {
        return Err("semantic or evidence inputs changed during recovery verification".into());
    }
    if markdown {
        semctx_sql_index::revalidate_markdown_relation_inputs(root, &capture_after, prepared)?;
    }
    check_rebuilt_index(root, prepared)?;
    publish(&recording_input(
        &before.0,
        &after.0,
        &analyzed.0,
        &report,
        recorded_at,
    ))?;
    Ok(report)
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

pub(crate) fn index_payload(
    prepared: &PreparedIndex,
    workers: Value,
) -> Result<Value, Box<dyn Error>> {
    let rows = &prepared.rows;
    let nodes = rows["graph"]["nodes"].as_array().ok_or("missing nodes")?;
    let claims = rows["claims"].as_array().ok_or("missing claims")?;
    let edges = rows["graph"]["edges"].as_array().ok_or("missing edges")?;
    let evidence = rows["evidence"].as_array().ok_or("missing evidence")?;
    Ok(json!({
        "indexed": true, "nodes": nodes.len(), "edges": edges.len(), "evidence": evidence.len(), "claims": claims.len(),
        "nodeKinds": count_by_kind(nodes)?, "claimKinds": count_by_kind(claims)?,
        "unresolvedReferences": rows.get("unresolvedReferences").cloned().unwrap_or_else(|| json!([])),
        "freshnessSeal": prepared.seal, "parallelism": {"requested": workers, "used": 1, "mode": "single"}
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
        let evidence = capture_recordable_git_observation(&root).unwrap();
        let inputs = capture(&root).unwrap();
        let time = "2026-01-01T00:00:00.000Z";
        let prepared = prepare_index(&root, &inputs, time, "semctx-test").unwrap();
        let mut rows = prepared.rows.clone();
        rows["metadata"] = json!(prepared.metadata);
        let database = root.join(DATABASE_PATH);

        let mut tampered = rows.clone();
        tampered["claims"][0]["statement"] = json!("changed claim");
        write_initial_index(&database, &serde_json::from_value(tampered).unwrap()).unwrap();
        let error = verify_rebuilt_index(
            &root,
            &prepared,
            &evidence,
            &inputs,
            time,
            &Baseline::Absent,
            |input| publish_first(&root, input),
        )
        .unwrap_err();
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
        assert!(
            verify_rebuilt_index(
                &root,
                &prepared,
                &evidence,
                &inputs,
                time,
                &Baseline::Absent,
                |input| publish_first(&root, input),
            )
            .is_err()
        );
        assert!(missing(&root.join(STATE_PATH)));
    }
}

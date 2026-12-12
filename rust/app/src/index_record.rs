#[cfg(all(unix, feature = "native-only"))]
mod deprecated_repeat;
#[cfg(all(unix, feature = "sql-v2-ordinary-record-preview"))]
#[path = "index_record/sql_v2_repeat.rs"]
mod sql_v2_repeat;
#[cfg(all(unix, feature = "sql-v2-ordinary-record-preview"))]
pub(crate) use deprecated_repeat::{
    open_database as open_sql_v2_database, read_generation as read_sql_v2_generation,
    require_database_identity as require_sql_v2_database_identity,
};
#[cfg(all(unix, feature = "native-only"))]
mod two_decisions;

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

#[cfg(all(windows, feature = "sql-v2-windows-first-record-proof"))]
#[path = "index_record/windows_sql_v2.rs"]
pub(crate) mod windows_sql_v2;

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
    MarkdownIncumbentRefused(String),
    #[cfg(all(unix, feature = "sql-python-first-record-preview"))]
    MixedRefused(String),
    #[cfg(all(any(unix, windows), feature = "native-only"))]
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

    pub(crate) fn capture_replaceable(root: &Path) -> Option<Self> {
        if missing(&root.join(STATE_PATH)) {
            return Some(Self::Absent);
        }
        #[cfg(any(unix, windows))]
        return semctx_verification_state_native::capture_replaceable_baseline(root)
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
            #[cfg(all(any(unix, windows), feature = "native-only"))]
            Self::UntrackedInput(paths) => {
                eprintln!(
                    "{} [INVALID_TASK_INPUT] --record refuses non-ignored untracked files because working-tree verification cannot analyze them; add, remove, or ignore them first",
                    paint("ERROR", 31),
                );
                println!("{:#}", json!({"untrackedPaths": paths}));
                1
            }
            #[cfg(all(unix, feature = "native-only"))]
            Self::MarkdownIncumbentRefused(error) => {
                eprintln!("semctx: existing Markdown index refused: {error}");
                2
            }
            #[cfg(all(unix, feature = "sql-python-first-record-preview"))]
            Self::MixedRefused(error) => {
                eprintln!("semctx: {error}");
                2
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

#[cfg(any(
    all(unix, feature = "sql-python-first-record-preview"),
    all(
        windows,
        target_arch = "x86_64",
        feature = "windows-python-markdown-read-proof"
    )
))]
pub(crate) mod mixed;

pub(crate) fn run(args: &[OsString]) -> Option<Outcome> {
    #[cfg(all(unix, feature = "sql-python-first-record-preview"))]
    if let Some(result) = mixed::run(args) {
        return Some(result);
    }

    #[cfg(all(
        windows,
        target_arch = "x86_64",
        feature = "windows-python-markdown-first-record-proof"
    ))]
    if let Some(result) = mixed::windows_first::run(args) {
        return Some(result);
    }

    let args: Vec<_> = args.iter().map(|arg| arg.to_str()).collect::<Option<_>>()?;
    let parsed = semctx_cli_args::parse_args(&args);
    if parsed.positionals() != ["index"]
        || !parsed.duplicate_flags().is_empty()
        || parsed.flags().iter().any(|(name, _)| {
            !matches!(
                *name,
                "record" | "root" | "json" | "workers" | "sql-v2-first-record-preview"
            )
        })
    {
        return None;
    }
    let mut sql_v2 = parsed.flag_bool("sql-v2-first-record-preview");
    if parsed
        .flags()
        .iter()
        .any(|(name, _)| *name == "sql-v2-first-record-preview")
        && (!sql_v2
            || !parsed.flag_bool("record")
            || !cfg!(any(
                all(unix, feature = "native-only"),
                all(windows, feature = "sql-v2-windows-first-record-proof")
            )))
    {
        return None;
    }
    let record = parsed.flag_bool("record");
    let json = parsed.flag_bool("json");
    let windows_plain_sql_v2 = cfg!(all(
        windows,
        target_arch = "x86_64",
        feature = "sql-v2-windows-ordinary-first-record-preview"
    )) && !record
        && json
        && parsed.flags().iter().all(|(name, value)| match *name {
            "json" => *value == semctx_cli_args::FlagValue::Present,
            "root" => matches!(value, semctx_cli_args::FlagValue::Text(_)),
            _ => false,
        });
    #[cfg(all(feature = "native-only", any(unix, windows)))]
    let candidate_anchor = if record || windows_plain_sql_v2 {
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
    let destination = root.join(Path::new(STATE_PATH).components().collect::<PathBuf>());
    let baseline = Baseline::capture(root)?;
    let first_generation = matches!(baseline, Baseline::Absent)
        && missing(&root.join(DATABASE_PATH))
        && require_sql_journals_absent(root).is_ok();
    if sql_v2 && !first_generation {
        return None;
    }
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
        #[cfg(all(any(unix, windows), feature = "native-only"))]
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
    let mut capture: fn(&Path) -> Result<Value, Box<dyn Error>> = if sql_v2 {
        semctx_sql_index::capture_sql_v2_first
    } else {
        capture
    };
    let capture_before = match capture(root) {
        Ok(observed) => observed,
        Err(_)
            if !sql_v2
                && before.1.is_empty()
                && ((record
                    && cfg!(all(unix, feature = "sql-v2-ordinary-record-preview"))
                    && (first_generation || !matches!(baseline, Baseline::Absent)))
                    || (cfg!(all(
                        windows,
                        target_arch = "x86_64",
                        feature = "sql-v2-windows-ordinary-first-record-preview"
                    )) && first_generation
                        && (record || windows_plain_sql_v2))
                    || (record
                        && json
                        && cfg!(all(
                            windows,
                            target_arch = "x86_64",
                            feature = "sql-v2-windows-ordinary-repeat-record-preview"
                        ))
                        && matches!(baseline, Baseline::Existing(_))
                        && require_sql_journals_absent(root).is_ok())) =>
        {
            capture = semctx_sql_index::capture_sql_v2_first;
            let observed = capture(root).ok()?;
            sql_v2 = true;
            observed
        }
        #[cfg(all(unix, feature = "sql-v2-ordinary-record-preview"))]
        Err(_)
            if !sql_v2
                && record
                && !before.1.is_empty()
                && matches!(baseline, Baseline::Existing(_)) =>
        {
            let Baseline::Existing(prior) = &baseline else {
                return None;
            };
            return sql_v2_repeat::record_dirty(
                candidate_anchor.as_ref()?,
                prior,
                &before,
                &recorded_at,
                &version,
                workers,
                json,
            )
            .ok();
        }
        Err(_)
            if !sql_v2
                && record
                && first_generation
                && cfg!(all(feature = "native-only", unix)) =>
        {
            capture = semctx_sql_index::capture_legacy_excluded_python_edit;
            capture(root).ok()?
        }
        Err(_) => return None,
    };
    let excluded_python_edit = capture_before["legacyExcludedPythonEdit"] == true;
    if sql_v2 && (capture_before["sqlV2Head"] != before.0["headCommit"] || !before.1.is_empty()) {
        return None;
    }
    validate_change_scope(&before.1, &capture_before).ok()?;
    let repeat_supported = record && cfg!(all(unix, feature = "native-only"));
    let (prepared, markdown_relations) =
        match prepare_index(root, &capture_before, &recorded_at, &version) {
            Ok(prepared) => (prepared, false),
            Err(_)
                if !sql_v2
                    && before.1.is_empty()
                    && (matches!(baseline, Baseline::Absent) || repeat_supported) =>
            {
                match prepare_clean_markdown_relations(
                    root,
                    &capture_before,
                    &recorded_at,
                    &version,
                ) {
                    Ok(prepared)
                        if matches!(baseline, Baseline::Absent)
                            && (!record
                                || markdown_record_scope(&capture_before, &prepared)
                                || two_decision_record_scope(&capture_before, &prepared))
                            || repeat_supported
                                && markdown_repeat_scope(&capture_before, &prepared) =>
                    {
                        (prepared, true)
                    }
                    Ok(_) => return None,
                    Err(error) => {
                        if !matches!(baseline, Baseline::Absent) {
                            return None;
                        }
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
    let payload = index_payload(&prepared, workers).ok()?;
    #[cfg(all(unix, feature = "native-only"))]
    if record
        && matches!(baseline, Baseline::Absent)
        && markdown_relations
        && two_decisions::matches(&capture_before, &prepared)
    {
        let publication = if first_generation {
            two_decisions::DatabaseTarget::Absent
        } else {
            two_decisions::DatabaseTarget::Incumbent
        };
        return two_decisions::record(
            candidate_anchor.as_ref()?,
            &before,
            &capture_before,
            &prepared,
            payload,
            json,
            publication,
        )
        .ok();
    }
    #[cfg(all(unix, feature = "native-only"))]
    if markdown_relations && let Baseline::Existing(prior) = &baseline {
        let anchor = candidate_anchor.as_ref()?;
        let repeat =
            deprecated_repeat::Repeat::capture(anchor, prior, &before, &capture_before, &prepared)
                .ok()?;
        repeat
            .replace_index(&index_snapshot(&prepared).ok()?)
            .ok()?;
        let result = verify_rebuilt_index(
            anchor.root_path(),
            capture,
            &prepared,
            &before,
            &capture_before,
            &baseline,
            |input| repeat.replace_baseline(input),
        );
        return Some(recorded_outcome(result, payload, destination, json));
    }
    #[cfg(all(unix, feature = "sql-v2-ordinary-record-preview"))]
    if sql_v2 && let Baseline::Existing(prior) = &baseline {
        let anchor = candidate_anchor.as_ref()?;
        let repeat =
            sql_v2_repeat::Repeat::capture(anchor, prior, &before, &capture_before, &prepared)
                .ok()?;
        repeat
            .replace_index(&index_snapshot(&prepared).ok()?)
            .ok()?;
        let verification = verify_rebuilt_index(
            anchor.root_path(),
            capture,
            &prepared,
            &before,
            &capture_before,
            &baseline,
            |input| repeat.replace_baseline(input),
        );
        return Some(recorded_outcome(verification, payload, destination, json));
    }
    #[cfg(all(
        windows,
        target_arch = "x86_64",
        feature = "sql-v2-windows-ordinary-repeat-record-preview"
    ))]
    if sql_v2 && let Baseline::Existing(prior) = &baseline {
        let anchor = candidate_anchor.as_ref()?;
        let repeat =
            windows_sql_v2::Repeat::capture(anchor, prior, &before, &capture_before, &prepared)
                .ok()?;
        repeat
            .replace_index(&index_snapshot(&prepared).ok()?)
            .ok()?;
        let published = match repeat.hold_published() {
            Ok(published) => published,
            Err(error) => return Some(Outcome::Rebuilt(error.to_string())),
        };
        let verification = verify_rebuilt_index(
            anchor.root_path(),
            capture,
            &prepared,
            &before,
            &capture_before,
            &baseline,
            |input| published.replace_baseline(input),
        );
        return Some(recorded_outcome(verification, payload, destination, json));
    }
    let database = root.join(DATABASE_PATH);
    let anchored_sql = sql_v2 || excluded_python_edit;
    let anchored_first = anchored_sql || (record && first_annotation_graph(&prepared.rows));
    #[cfg(all(feature = "native-only", any(unix, windows)))]
    let first_anchor = if anchored_first {
        if !missing(&database) {
            return None;
        }
        Some(candidate_anchor?)
    } else {
        drop(candidate_anchor);
        None
    };
    #[cfg(not(all(feature = "native-only", any(unix, windows))))]
    if anchored_first {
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
    let snapshot = index_snapshot(&prepared).ok()?;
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
    if anchored_first {
        #[cfg(all(feature = "native-only", any(unix, windows)))]
        {
            let anchor = first_anchor.as_ref()?;
            anchor
                .publish_first_if(&snapshot, |_| {
                    let bound = anchor.root_path();
                    if capture_recordable_git_observation(bound)? != before
                        || capture(bound)? != capture_before
                        || !baseline.still_matches(bound)
                    {
                        return Err("decision index inputs changed before first publication".into());
                    }
                    if anchored_sql && windows_plain_sql_v2 {
                        semctx_sql_index::revalidate_sql_v2_local_inventory(
                            bound,
                            &capture_before,
                        )?;
                    }
                    if anchored_sql {
                        return require_sql_journals_absent(bound).map_err(Into::into);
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
    let root = first_anchor
        .as_ref()
        .map_or(root, semctx_index_write::FirstIndexWorkspace::root_path);
    #[cfg(all(unix, feature = "native-only"))]
    let contradiction_database = if resolved_contradiction_graph(&prepared.rows) {
        let anchor = first_anchor.as_ref()?;
        match deprecated_repeat::open_database(anchor) {
            Ok(database) => Some(database),
            Err(error) => return Some(Outcome::Rebuilt(error.to_string())),
        }
    } else {
        None
    };
    #[cfg(all(windows, feature = "sql-v2-windows-first-record-proof"))]
    let windows_sql = if sql_v2 {
        match windows_sql_v2::PublishedFirst::hold(root, &capture_before) {
            Ok(held) => Some(held),
            Err(error) => return Some(Outcome::Rebuilt(error.to_string())),
        }
    } else {
        None
    };
    let result = verify_rebuilt_index(
        root,
        capture,
        &prepared,
        &before,
        &capture_before,
        &baseline,
        |input| {
            #[cfg(all(feature = "native-only", unix))]
            if let Some(anchor) = &first_anchor {
                let workspace = anchor.current_workspace()?;
                if let Some(database) = &contradiction_database {
                    return semctx_verification_state_native::publish_first_in_workspace_if(
                        workspace,
                        input,
                        || {
                            revalidate_recorded_contradiction(
                                anchor,
                                database,
                                &before,
                                &capture_before,
                                &prepared,
                            )
                        },
                    );
                }
                if anchored_sql {
                    return semctx_verification_state_native::publish_first_in_workspace_if(
                        workspace,
                        input,
                        || {
                            revalidate_excluded_python_edit(
                                root,
                                capture,
                                &before,
                                &capture_before,
                            )?;
                            anchor.current_workspace()?;
                            check_complete_sql_generation(root, &prepared)
                                .map_err(|error| std::io::Error::other(error.to_string()))?;
                            Ok(())
                        },
                    );
                }
                return semctx_verification_state_native::publish_first_in_workspace(
                    workspace, input,
                );
            }
            #[cfg(all(windows, feature = "sql-v2-windows-first-record-proof"))]
            if let Some(held) = &windows_sql {
                return semctx_verification_state_native::publish_first_if(root, input, |_| {
                    let validate = || -> Result<(), Box<dyn Error>> {
                        if capture_recordable_git_observation(root)? != before
                            || capture(root)? != capture_before
                        {
                            return Err("SQL v2 sources changed before first Windows verification state publication".into());
                        }
                        held.generation(root, &prepared)?;
                        held.revalidate_local(root, &capture_before, &prepared)?;
                        if !baseline.still_matches(root) {
                            return Err("SQL v2 verification state is no longer absent".into());
                        }
                        Ok(())
                    };
                    validate().map_err(|error| std::io::Error::other(error.to_string()))
                });
            }
            baseline.write(root, input)
        },
    );
    Some(recorded_outcome(result, payload, destination, json))
}

fn index_snapshot(
    prepared: &PreparedIndex,
) -> Result<semctx_index_write::IndexSnapshot, serde_json::Error> {
    let mut rows = prepared.rows.clone();
    rows["metadata"] = json!(prepared.metadata);
    serde_json::from_value(rows)
}

fn recorded_outcome(
    result: Result<Value, Box<dyn Error>>,
    mut payload: Value,
    destination: PathBuf,
    json: bool,
) -> Outcome {
    match result {
        Ok(report) => {
            payload["verification"] = json!({"recorded": true, "report": report});
            Outcome::Recorded {
                payload,
                destination,
                json,
            }
        }
        Err(error) => Outcome::Rebuilt(error.to_string()),
    }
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

#[cfg(all(feature = "native-only", unix))]
fn revalidate_excluded_python_edit(
    root: &Path,
    capture: fn(&Path) -> Result<Value, Box<dyn Error>>,
    before: &(Value, Vec<u8>),
    captured: &Value,
) -> std::io::Result<()> {
    if captured["legacyExcludedPythonEdit"] != true {
        return Ok(());
    }
    if &capture_recordable_git_observation(root)? != before
        || &capture(root).map_err(|error| std::io::Error::other(error.to_string()))? != captured
    {
        return Err(std::io::Error::other(
            "excluded Python edit changed before verification state publication",
        ));
    }
    Ok(())
}

#[cfg(all(unix, feature = "native-only"))]
fn revalidate_recorded_contradiction(
    anchor: &semctx_index_write::FirstIndexWorkspace,
    database: &std::os::fd::OwnedFd,
    before: &(Value, Vec<u8>),
    sources: &Value,
    prepared: &PreparedIndex,
) -> std::io::Result<()> {
    let root = anchor.root_path();
    if &capture_recordable_git_observation(root)? != before
        || &capture(root).map_err(|error| std::io::Error::other(error.to_string()))? != sources
        || !missing(&root.join(STATE_PATH))
    {
        return Err(std::io::Error::other(
            "Markdown contradiction inputs changed before first verification state publication",
        ));
    }
    semctx_sql_index::revalidate_markdown_relation_inputs(root, sources, prepared)
        .and_then(|()| {
            deprecated_repeat::check_held_generation(anchor, database, prepared).map(|_| ())
        })
        .map_err(|error| std::io::Error::other(error.to_string()))
}

pub(crate) fn require_sql_journals_absent(root: &Path) -> std::io::Result<()> {
    ["semctx.db-wal", "semctx.db-shm", "semctx.db-journal"]
        .iter()
        .all(|name| missing(&root.join(".semctx").join(name)))
        .then_some(())
        .ok_or_else(|| std::io::Error::other("SQL journal sidecar is present"))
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

fn check_complete_sql_generation(
    root: &Path,
    prepared: &PreparedIndex,
) -> Result<Value, Box<dyn Error>> {
    require_sql_journals_absent(root)?;
    let generation = capture_index_generation(&root.join(DATABASE_PATH))?;
    let rows = validate_sql_v2_generation(
        generation.metadata(),
        generation.raw_repository_rows()?,
        prepared,
    )?;
    require_sql_journals_absent(root)?;
    Ok(rows)
}

fn projected_generation_metadata(
    prepared: &PreparedIndex,
) -> Result<std::collections::BTreeMap<String, String>, Box<dyn Error>> {
    let mut expected = prepared.metadata.clone();
    expected.insert("schema_version".into(), SCHEMA_VERSION.into());
    for (field, key) in [("nodes", "node_count"), ("edges", "edge_count")] {
        let count = prepared.rows["graph"][field]
            .as_array()
            .ok_or("prepared index graph is missing rows")?
            .len();
        expected.insert(key.into(), count.to_string());
    }
    Ok(expected)
}

pub(crate) fn validate_sql_v2_generation(
    metadata: &std::collections::BTreeMap<String, String>,
    raw: semctx_index_write::IndexRows,
    prepared: &PreparedIndex,
) -> Result<Value, Box<dyn Error>> {
    let expected = projected_generation_metadata(prepared)?;
    if expected.len() != 10 || metadata != &expected {
        return Err(
            "the analyzed SQL index metadata changed before verification state publication".into(),
        );
    }
    let rows = semctx_index_snapshot::decode_sql_fact_rows(
        raw.nodes,
        raw.edges,
        raw.evidence,
        raw.claims,
    )?;
    if semctx_index_publication::repository_facts_hash(&rows)?
        != prepared.seal["repositoryGraphHash"]
    {
        return Err(
            "the analyzed SQL index facts changed before verification state publication".into(),
        );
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
    if changed != legacy_changed_files(&tracked_patch)? {
        return Err("Git verification and indexed SQL change scopes disagree".into());
    }
    if capture["legacyExcludedPythonEdit"] == true {
        let [path] = changed.as_slice() else {
            return Err("expected exactly one excluded Python edit".into());
        };
        let observed = capture["candidates"].as_array().is_some_and(|candidates| {
            candidates.iter().any(|candidate| {
                candidate["relPath"] == path.as_str()
                    && candidate["language"] == "python"
                    && candidate["selectionDecision"] == "excluded"
                    && candidate["reason"] == "LEGACY_UNSUPPORTED_EXTENSION"
            })
        });
        if !observed {
            return Err("edited Python path must be excluded from v1 analysis".into());
        }
        return Ok(changed);
    }
    if changed
        .iter()
        .any(|path| !files.iter().any(|file| file["relPath"] == *path))
    {
        return Err("Git verification and indexed SQL change scopes disagree".into());
    }
    Ok(changed)
}

pub(crate) fn block_provided_sql(underlying: &mut Value) -> Option<()> {
    if underlying["verdict"] != "PASS" || !underlying["findings"].as_array()?.is_empty() {
        return None;
    }
    underlying["head"] = json!("(provided)");
    underlying["verdict"] = json!("BLOCK");
    underlying["unknowns"].as_array_mut()?.push(json!(
        "No impact conclusion holds while the index binding is broken (SOURCE_IDENTITY_ABSENT). Re-run `semctx index`, then verify again."
    ));
    underlying["findings"] = json!([{
        "rule":"index_binding_stale", "tier":"strict", "severity":"block",
        "message":"impact was computed against an index bound to a different source state: SOURCE_IDENTITY_ABSENT",
        "nodeIds":[], "locations":[]
    }]);
    underlying["summary"]["blockCount"] = json!(1);
    Some(())
}

pub(crate) fn verify_provided_sql(
    diff: &[u8],
    capture: &Value,
    rows: &Value,
) -> Result<LegacyVerification, Box<dyn Error>> {
    let changed = legacy_changed_files(diff)?;
    let [path] = changed.as_slice() else {
        return Err("expected one supplied SQL path".into());
    };
    let files = capture["files"]
        .as_array()
        .ok_or("missing selected SQL source files")?;
    if !path.ends_with(".sql") || !files.iter().any(|file| file["relPath"] == *path) {
        return Err("supplied path is outside the selected SQL scope".into());
    }
    Ok(compute_legacy_diff(diff, rows, &capture["config"], &[])?)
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
    let changes = worktree_co_changes(root, &changed, head)?;
    Ok(compute_legacy_diff(
        &observation.1,
        rows,
        &captured["config"],
        &changes,
    )?)
}
pub(crate) fn worktree_co_changes(
    root: &Path,
    changed: &[String],
    head: &str,
) -> Result<Vec<semctx_co_change::CoChange>, Box<dyn Error>> {
    historical_co_changes(changed, head, || -> std::io::Result<GitCapture> {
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
    .map_err(|error| format!("cannot observe co-change history: {error:?}").into())
}

fn two_decision_record_scope(capture: &Value, prepared: &PreparedIndex) -> bool {
    #[cfg(all(unix, feature = "native-only"))]
    return two_decisions::matches(capture, prepared);
    #[cfg(not(all(unix, feature = "native-only")))]
    let _ = (capture, prepared);
    #[cfg(not(all(unix, feature = "native-only")))]
    false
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

fn markdown_repeat_scope(capture: &Value, prepared: &PreparedIndex) -> bool {
    if !markdown_record_scope(capture, prepared) {
        return false;
    }
    resolved_contradiction_graph(&prepared.rows)
        || (deprecation_graph(&prepared.rows)
            && prepared.rows["claims"]
                .as_array()
                .is_some_and(|claims| claims.len() == 1)
            && capture["files"].as_array().is_some_and(|files| {
                matches!(files.as_slice(), [file]
                    if file["relPath"].as_str().is_some_and(|path| path.ends_with(".mdx")))
            }))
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
    decision_graph(rows)
        || documented_invariant_graph(rows)
        || (cfg!(all(unix, feature = "native-only")) && resolved_contradiction_graph(rows))
}

fn resolved_contradiction_graph(rows: &Value) -> bool {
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
    if claim["kind"] != "assumption"
        || claim["verificationStatus"] != "contradicted"
        || claim["tags"] != json!(["contradiction", "documentation"])
        || nodes.len() != 3
        || edges.len() != 3
    {
        return false;
    }
    let Some(repository) = nodes.iter().find(|node| node["kind"] == "repository") else {
        return false;
    };
    let Some(contradiction) = edges.iter().find(|edge| edge["kind"] == "contradicts") else {
        return false;
    };
    let from = &contradiction["from"];
    let to = &contradiction["to"];
    if from == to || claim["subjectNodeIds"] != json!([from, to]) {
        return false;
    }
    [from, to].iter().all(|id| {
        let Some(document) = nodes.iter().find(|node| {
            node["kind"] == "document"
                && node["id"] == **id
                && node["filePath"]
                    .as_str()
                    .is_some_and(|path| path.ends_with(".md"))
        }) else {
            return false;
        };
        edges.iter().any(|edge| {
            edge["kind"] == "belongs_to"
                && edge["from"] == document["id"]
                && edge["to"] == repository["id"]
                && edge["evidence"] == document["evidence"]
        }) && (**id != *from || contradiction["evidence"] == document["evidence"])
    })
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

pub(crate) fn recording_input(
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
    capture: impl Fn(&Path) -> Result<Value, Box<dyn Error>>,
    prepared: &PreparedIndex,
    before: &(Value, Vec<u8>),
    capture_before: &Value,
    baseline: &Baseline,
    publish: impl FnOnce(&str) -> std::io::Result<()>,
) -> Result<Value, Box<dyn Error>> {
    let recorded_at = prepared
        .metadata
        .get("indexed_at")
        .ok_or("missing index timestamp")?;
    let sql_v2 = capture_before["config"]["version"] == 2;
    let two_decisions =
        matches!(baseline, Baseline::Absent) && two_decision_record_scope(capture_before, prepared);
    let markdown = two_decisions || markdown_record_scope(capture_before, prepared);
    let repeat = cfg!(all(unix, feature = "native-only"))
        && !matches!(baseline, Baseline::Absent)
        && markdown_repeat_scope(capture_before, prepared);
    #[cfg(all(unix, feature = "native-only"))]
    let markdown_check = deprecated_repeat::check_complete_generation;
    #[cfg(not(all(unix, feature = "native-only")))]
    let markdown_check = check_rebuilt_index;
    let check = if sql_v2 || capture_before["legacyExcludedPythonEdit"] == true {
        check_complete_sql_generation
    } else if repeat
        || two_decisions
        || (cfg!(all(unix, feature = "native-only"))
            && resolved_contradiction_graph(&prepared.rows))
    {
        markdown_check
    } else {
        check_rebuilt_index
    };
    #[cfg(all(unix, feature = "sql-v2-ordinary-record-preview"))]
    let check = if sql_v2 && matches!(baseline, Baseline::Existing(_)) {
        sql_v2_repeat::check_generation
    } else {
        check
    };
    let rows = check(root, prepared)?;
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
    if markdown && (!analyzed.1.is_empty() || !repeat && !matches!(baseline, Baseline::Absent)) {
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
    let report = if sql_v2 {
        semctx_verify_diff::compute_globs_v2_clean_diff(
            &analyzed.1,
            &rows,
            &current_capture["config"],
        )?
    } else {
        verify_worktree(root, &analyzed, &current_capture, &rows)?.report
    };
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
    check(root, prepared)?;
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

    #[cfg(all(feature = "native-only", unix))]
    #[test]
    fn sql_v2_refuses_generation_drift_after_first_index_publication() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let workspace = root.join(".semctx");
        fs::create_dir(&workspace).unwrap();
        fs::create_dir(root.join("migrations")).unwrap();
        fs::write(
            root.join("migrations/001.sql"),
            "CREATE TABLE account (id INTEGER);\n",
        )
        .unwrap();
        let mut policy: Value = serde_json::from_str(include_str!(
            "../../../packages/core/src/config-defaults-v1.json"
        ))
        .unwrap();
        policy["version"] = json!(2);
        policy["selectionMode"] = json!("globs-v1");
        policy["include"] = json!(["migrations/001.sql"]);
        policy["docsDirs"] = json!([]);
        policy["languages"] =
            json!({"typescript":"off","python":"off","markdown":"off","sql":"on"});
        fs::write(workspace.join("config.json"), policy.to_string()).unwrap();
        for args in [
            &["init", "--template=", "-q"][..],
            &["config", "core.autocrlf", "false"],
            &["add", "-f", "--", "migrations/001.sql"],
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
            assert!(
                Command::new("git")
                    .current_dir(root)
                    .args([
                        "-c",
                        "maintenance.auto=false",
                        "-c",
                        "core.hooksPath=/dev/null"
                    ])
                    .args(args)
                    .status()
                    .unwrap()
                    .success()
            );
        }
        let capture = semctx_sql_index::capture_sql_v2_first;
        fs::create_dir_all(root.join(".git/info")).unwrap();
        fs::create_dir(root.join(".git/hooks")).unwrap();
        fs::write(root.join(".git/info/exclude"), "/.semctx/\n").unwrap();
        let evidence = capture_recordable_git_observation(root).unwrap();
        let inputs = capture(root).unwrap();
        let time = "2026-01-01T00:00:00.000Z";
        let prepared = prepare_index(root, &inputs, time, "semctx-test").unwrap();
        let mut snapshot = prepared.rows.clone();
        snapshot["metadata"] = json!(prepared.metadata);
        let database = root.join(DATABASE_PATH);
        let anchor = semctx_index_write::FirstIndexWorkspace::from_root(root).unwrap();

        let keys = [
            "edge_count",
            "indexed_at",
            "indexed_commit",
            "indexed_repository_graph_hash",
            "node_count",
            "unrelated_extra",
        ];
        let phases = ["before verification", "after report", "staged v3"];
        for (key, phase) in keys
            .into_iter()
            .flat_map(|key| phases.map(|phase| (key, phase)))
        {
            anchor
                .publish_first_if(&serde_json::from_value(snapshot.clone()).unwrap(), |_| {
                    Ok(())
                })
                .unwrap();
            check_complete_sql_generation(root, &prepared).unwrap();
            let mut changed = snapshot.clone();
            changed["metadata"][key] = json!("changed");
            let changed = serde_json::from_value(changed).unwrap();
            let mutate = || -> Result<Vec<u8>, Box<dyn Error>> {
                let before = capture_index_generation(&database)?;
                replace_index_generation(&database, &before, &changed)?;
                Ok(fs::read(&database)?)
            };
            let bytes = std::cell::RefCell::new(None);
            if phase == "before verification" {
                bytes.replace(Some(mutate().unwrap()));
            }
            let observations = std::cell::Cell::new(0);
            let capture_and_drift = |root: &Path| {
                let calls = observations.get() + 1;
                observations.set(calls);
                if phase == "after report" && calls == 2 {
                    bytes.replace(Some(mutate()?));
                }
                capture(root)
            };
            let result = verify_rebuilt_index(
                root,
                capture_and_drift,
                &prepared,
                &evidence,
                &inputs,
                &Baseline::Absent,
                |input| {
                    assert_eq!(phase, "staged v3", "unexpected v3 publication for {key}");
                    semctx_verification_state_native::publish_first_in_workspace_with_stage_if(
                        anchor.current_workspace()?,
                        input,
                        |stage| {
                            assert!(workspace.join(stage).is_file());
                            bytes.replace(Some(
                                mutate()
                                    .map_err(|error| std::io::Error::other(error.to_string()))?,
                            ));
                            check_complete_sql_generation(root, &prepared)
                                .map_err(|error| std::io::Error::other(error.to_string()))?;
                            Ok(())
                        },
                    )
                },
            );
            assert!(
                result
                    .unwrap_err()
                    .to_string()
                    .contains("SQL index metadata changed"),
                "{key} {phase}"
            );
            assert_eq!(fs::read(&database).unwrap(), bytes.into_inner().unwrap());
            assert!(missing(&root.join(STATE_PATH)));
            assert_eq!(fs::read_dir(&workspace).unwrap().count(), 2);
            assert_eq!(capture_recordable_git_observation(root).unwrap(), evidence);
            fs::remove_file(&database).unwrap();
        }
        #[cfg(feature = "sql-v2-ordinary-record-preview")]
        {
            let previous = index_snapshot(&prepared).unwrap();
            anchor.publish_first_if(&previous, |_| Ok(())).unwrap();
            let report = semctx_verify_diff::compute_globs_v2_clean_diff(
                &evidence.1,
                &prepared.rows,
                &inputs["config"],
            )
            .unwrap();
            let initial = recording_input(&evidence.0, &evidence.0, &evidence.0, &report, time);
            semctx_verification_state_native::publish_first(root, &initial).unwrap();
            let baseline = semctx_verification_state_native::capture_baseline(root).unwrap();
            let current_time = "2026-01-02T00:00:00.000Z";
            let current = prepare_index(root, &inputs, current_time, "semctx-test").unwrap();
            let repeat =
                sql_v2_repeat::Repeat::capture(&anchor, &baseline, &evidence, &inputs, &current)
                    .unwrap();
            let updated = index_snapshot(&current).unwrap();
            let config = workspace.join("config.json");
            let failure = repeat.replace_index_with(&updated, || {
                assert!(workspace.join("semctx.db-journal").is_file());
                fs::write(&config, format!("{policy} "))?;
                Ok(())
            });
            assert!(
                failure
                    .unwrap_err()
                    .to_string()
                    .contains("SQL v2 inputs changed")
            );
            check_complete_sql_generation(root, &prepared).unwrap();
            assert_eq!(fs::read(root.join(STATE_PATH)).unwrap(), baseline.bytes());
            assert_eq!(fs::read_dir(&workspace).unwrap().count(), 3);
            fs::write(&config, policy.to_string()).unwrap();
            let repeat =
                sql_v2_repeat::Repeat::capture(&anchor, &baseline, &evidence, &inputs, &current)
                    .unwrap();
            repeat.replace_index(&updated).unwrap();
            let input =
                recording_input(&evidence.0, &evidence.0, &evidence.0, &report, current_time);
            let failure = repeat.replace_baseline_with(&input, || {
                assert!(fs::read_dir(&workspace)?.any(|entry| {
                    entry.is_ok_and(|entry| {
                        entry
                            .file_name()
                            .to_string_lossy()
                            .starts_with(".verification-state-")
                    })
                }));
                fs::write(&config, format!("{policy} "))?;
                Ok(())
            });
            assert!(
                failure
                    .unwrap_err()
                    .to_string()
                    .contains("SQL v2 local configuration or semantic inputs changed")
            );
            assert_eq!(fs::read(root.join(STATE_PATH)).unwrap(), baseline.bytes());
            fs::write(&config, policy.to_string()).unwrap();
            let mut changed = snapshot.clone();
            changed["metadata"] = json!(current.metadata);
            changed["metadata"]["node_count"] = json!("99");
            let changed = serde_json::from_value(changed).unwrap();
            let failure = repeat.replace_baseline_with(&input, || {
                let before = capture_index_generation(&database)?;
                replace_index_generation(&database, &before, &changed)?;
                Ok(())
            });
            assert!(
                failure
                    .unwrap_err()
                    .to_string()
                    .contains("database changed after generation")
            );
            assert_eq!(fs::read(root.join(STATE_PATH)).unwrap(), baseline.bytes());
            assert_eq!(
                capture_index_generation(&database).unwrap().metadata()["node_count"],
                "99"
            );
            assert_eq!(fs::read_dir(&workspace).unwrap().count(), 3);
        }
    }

    #[cfg(all(feature = "native-only", unix))]
    #[test]
    fn sql_v2_staged_first_index_refuses_late_wal_entry() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let workspace = root.join(".semctx");
        std::fs::create_dir(&workspace).unwrap();
        let anchor = semctx_index_write::FirstIndexWorkspace::from_root(root).unwrap();
        let snapshot = serde_json::from_value(json!({
            "graph":{"nodes":[],"edges":[]},"evidence":[],"claims":[],"metadata":{}
        }))
        .unwrap();
        let wal = workspace.join("semctx.db-wal");
        let failure = anchor
            .publish_first_if(&snapshot, |stage| {
                assert!(stage.join("semctx.db").is_file());
                assert!(missing(&workspace.join("semctx.db")));
                std::fs::write(&wal, b"incumbent journal entry")?;
                require_sql_journals_absent(root)?;
                Ok(())
            })
            .unwrap_err();
        assert_eq!(failure.to_string(), "SQL journal sidecar is present");
        assert_eq!(std::fs::read(&wal).unwrap(), b"incumbent journal entry");
        assert!(missing(&workspace.join("semctx.db")));
        assert!(missing(&root.join(STATE_PATH)));
        assert_eq!(std::fs::read_dir(&workspace).unwrap().count(), 1);
    }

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
            capture,
            &prepared,
            &evidence,
            &inputs,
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
                capture,
                &prepared,
                &evidence,
                &inputs,
                &Baseline::Absent,
                |input| publish_first(&root, input),
            )
            .is_err()
        );
        assert!(missing(&root.join(STATE_PATH)));
    }
}

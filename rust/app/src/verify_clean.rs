#[path = "verify_clean/markdown.rs"]
mod markdown;
#[cfg(all(unix, feature = "native-only"))]
pub(crate) mod sql_v2;
#[cfg(all(unix, feature = "native-only"))]
#[path = "verify_clean/staged_sql_preimage.rs"]
mod staged_sql_preimage;
#[cfg(all(unix, feature = "native-only"))]
#[path = "verify_clean/stale_parent.rs"]
mod stale_parent;
#[cfg(all(
    windows,
    target_arch = "x86_64",
    feature = "windows-sql-verify-output-preview"
))]
#[path = "verify_clean/windows_git_directories.rs"]
mod windows_git_directories;
#[cfg(all(
    windows,
    target_arch = "x86_64",
    feature = "windows-sql-verify-output-preview"
))]
#[path = "verify_clean/windows_output_inputs.rs"]
mod windows_output_inputs;

#[cfg(any(
    all(unix, feature = "python-index-preview"),
    all(windows, feature = "python-index-windows-first-record-proof")
))]
#[path = "verify_clean/python.rs"]
mod python;
#[cfg(all(test, unix, feature = "python-workspace-unflagged-preview"))]
pub(crate) use python::record_profiled_workspace;

#[cfg(all(
    windows,
    target_arch = "x86_64",
    feature = "windows-python-workspace-unflagged-preview"
))]
pub(crate) use python::replace_clean_windows_python_workspace_record;

#[cfg(all(unix, feature = "python-index-workspace-first-probe"))]
pub(crate) use python::{replace_current_workspace_record, verify_partial_scope};
#[path = "verify_clean/range.rs"]
pub(crate) mod range;

#[cfg(any(
    all(unix, feature = "python-index-first-record-preview"),
    all(windows, feature = "python-index-windows-first-record-proof")
))]
pub(crate) use python::record_first as record_first_python_index_verification;
#[cfg(all(
    feature = "python-index-workspace-first-probe",
    any(
        unix,
        all(
            windows,
            feature = "native-only",
            feature = "python-index-windows-first-record-proof"
        )
    )
))]
pub(crate) use python::record_first_workspace as record_first_python_workspace_verification;
#[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
pub(crate) use python::record_first_workspace_with_docs_links as record_first_python_workspace_with_docs_links;
#[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
pub(crate) use python::replace_workspace_with_docs_links as replace_python_workspace_with_docs_links;

#[cfg(all(unix, feature = "python-index-first-record-preview"))]
pub(crate) use python::{
    provided_python_report, record_prior as record_prior_python_index_verification,
};

#[cfg(all(windows, feature = "python-index-windows-first-record-proof"))]
pub(crate) use python::{
    replace_current_record as replace_current_python_index_verification,
    require_current_record as require_current_python_index_verification,
};

#[cfg(any(
    all(unix, feature = "native-only"),
    all(
        windows,
        target_arch = "x86_64",
        feature = "windows-sql-verify-output-preview"
    )
))]
#[path = "verify_clean/git_report_paths.rs"]
mod git_report_paths;
#[cfg(all(unix, feature = "native-only"))]
#[path = "verify_clean/output.rs"]
mod output;

use crate::{index_read, index_record};
use semctx_cli_args::parse_args;
use semctx_verification_state_native::capture_recordable_git_observation;
use serde_json::{Value, json};
use std::ffi::OsString;
use std::io::{self, IsTerminal};
use std::path::{Component, Path, PathBuf};

const ISO_MILLISECONDS: &[time::format_description::BorrowedFormatItem<'static>] = time::macros::format_description!(
    "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z"
);

pub(crate) enum Outcome {
    Report {
        stdout: String,
        stderr: Option<String>,
        recorded_line: Option<String>,
        exit: i32,
    },
    #[cfg(all(unix, feature = "native-only"))]
    OutputError {
        destination: PathBuf,
        error: crate::report_output::ObservedPublicationError,
    },
    #[cfg(all(
        windows,
        target_arch = "x86_64",
        feature = "windows-sql-verify-output-preview"
    ))]
    WindowsOutputError {
        destination: PathBuf,
        error: crate::report_output::OutputError,
    },
    #[cfg(all(unix, feature = "native-only"))]
    StagedSqlModeOnly,
    WriteFailed(io::Error),
    #[cfg(all(
        feature = "python-index-workspace-first-probe",
        any(
            unix,
            all(
                windows,
                feature = "native-only",
                feature = "python-index-windows-first-record-proof"
            )
        )
    ))]
    WorkspaceRefused(&'static str),
}

impl Outcome {
    pub(crate) fn write(self) -> i32 {
        match self {
            Self::Report {
                stdout,
                stderr,
                recorded_line,
                exit,
            } => {
                println!("{stdout}");
                if let Some(stderr) = stderr {
                    eprintln!("{stderr}");
                }
                if let Some(recorded_line) = recorded_line {
                    println!("{recorded_line}");
                }
                exit
            }
            #[cfg(all(
                feature = "python-index-workspace-first-probe",
                any(
                    unix,
                    all(
                        windows,
                        feature = "native-only",
                        feature = "python-index-windows-first-record-proof"
                    )
                )
            ))]
            Self::WorkspaceRefused(message) => {
                eprintln!("semctx: [PYTHON_INDEX_PREVIEW_REFUSED] {message}");
                1
            }
            #[cfg(all(unix, feature = "native-only"))]
            Self::OutputError { destination, error } => output::write_error(&destination, error),
            #[cfg(all(
                windows,
                target_arch = "x86_64",
                feature = "windows-sql-verify-output-preview"
            ))]
            Self::WindowsOutputError { destination, error } => {
                windows_output_inputs::write_error(&destination, error)
            }
            #[cfg(all(unix, feature = "native-only"))]
            Self::StagedSqlModeOnly => {
                let label = index_read::paint("ERROR", 31, index_read::color_enabled());
                eprintln!("{label} [INVALID_TASK_INPUT] unified diff block has no canonical paths");
                1
            }
            Self::WriteFailed(error) => {
                let label = if io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none()
                {
                    "\x1b[31mERROR\x1b[0m"
                } else {
                    "ERROR"
                };
                eprintln!("{label} [IO_ERROR] failed to write verification state: {error}");
                1
            }
        }
    }
}

#[derive(PartialEq, Eq)]
struct ExplicitHeadDiff {
    patch: Vec<u8>,
    co_changes: Vec<semctx_co_change::CoChange>,
}

fn explicit_head_diff(
    root: &Path,
    object: &str,
    observed: &VerificationInputs,
) -> Option<ExplicitHeadDiff> {
    let current = observed.git.0["headCommit"].as_str()?;
    let tree = semctx_verification_state_native::capture_commit_tree_hash(root, object).ok()?;
    if observed.git.0["headTreeHash"] == tree {
        return Some(ExplicitHeadDiff {
            patch: Vec::new(),
            co_changes: Vec::new(),
        });
    }

    let patch = range::diff_between(root, object, current)?;
    let changed = semctx_verify_diff::legacy_changed_files(&patch).ok()?;
    let [path] = changed.as_slice() else {
        return None;
    };
    let files = observed.capture["files"].as_array()?;
    if !files.iter().all(|file| {
        file["relPath"]
            .as_str()
            .is_some_and(|path| path.ends_with(".sql"))
    }) || !files.iter().any(|file| file["relPath"] == *path)
    {
        return None;
    }
    let co_changes = index_record::worktree_co_changes(root, &changed, object).ok()?;
    Some(ExplicitHeadDiff { patch, co_changes })
}

pub(crate) fn format_and_failure_threshold<'a>(
    args: &semctx_cli_args::ParsedArgs<'a>,
) -> Option<(Format, &'a str)> {
    let format = match args.flag_string("format") {
        Some("text") => Format::Text,
        Some("github") => Format::Github,
        Some("json") => Format::Json,
        None if args.flag_bool("json") => Format::Json,
        None => Format::Text,
        _ => return None,
    };
    let fail_on = if args.flag_bool("strict") {
        "warn"
    } else {
        args.flag_string("fail-on").unwrap_or("block")
    };
    if !matches!(fail_on, "block" | "warn" | "none") {
        return None;
    }
    Some((format, fail_on))
}

fn block_analyzed_commit_mismatch(report: &mut Value) -> Option<()> {
    const REASON: &str = "ANALYZED_COMMIT_MISMATCH";
    report["verdict"] = json!("BLOCK");
    let unknown = json!(format!(
        "No impact conclusion holds while the index binding is broken ({REASON}). Re-run `semctx index`, then verify again."
    ));
    let unknowns = report["unknowns"].as_array_mut()?;
    if !unknowns.contains(&unknown) {
        unknowns.push(unknown);
    }
    report["findings"].as_array_mut()?.push(json!({
        "rule": "index_binding_stale",
        "tier": "strict",
        "severity": "block",
        "message": format!("impact was computed against an index bound to a different source state: {REASON}"),
        "nodeIds": [], "locations": []
    }));
    report["summary"]["blockCount"] =
        json!(report["summary"]["blockCount"].as_u64()?.checked_add(1)?);
    Some(())
}

pub(crate) fn verification_exit(verdict: &str, fail_on: &str) -> i32 {
    if (verdict == "BLOCK" && fail_on != "none") || (verdict == "WARN" && fail_on == "warn") {
        3
    } else {
        0
    }
}

pub(crate) fn run(args: &[OsString]) -> Option<Outcome> {
    let utf8 = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()?;
    let args = parse_args(&utf8);
    #[cfg(all(unix, feature = "native-only"))]
    if args
        .flags()
        .iter()
        .any(|(name, _)| *name == "staged-sql-v1-preview")
    {
        return staged_sql_preimage::run(&args);
    }
    let has_output = args.flags().iter().any(|(name, _)| *name == "output");
    #[cfg(all(
        windows,
        target_arch = "x86_64",
        feature = "windows-sql-verify-output-preview"
    ))]
    if has_output {
        return windows_output_inputs::run(&args);
    }
    if has_output
        && (!cfg!(all(unix, feature = "native-only"))
            || args.flag_string("format") != Some("json")
            || args.flag_string("output").is_none_or(str::is_empty)
            || args.flags().iter().any(|(name, _)| {
                !matches!(
                    *name,
                    "format" | "root" | "output" | "base" | "head" | "fail-on"
                ) || (matches!(*name, "root" | "base" | "head") && args.flag_string(name).is_none())
                    || (*name == "fail-on" && args.flag_string(name) != Some("none"))
            }))
    {
        return None;
    }
    #[cfg(all(unix, feature = "native-only"))]
    if args.positionals() == ["verify", "diff"] {
        let flags = args.flags();
        let explicit = flags
            .iter()
            .any(|(name, _)| *name == "sql-v2-first-record-preview");
        let as_json = args.flag_bool("json");
        let ordinary = cfg!(feature = "sql-v2-ordinary-record-preview")
            && flags
                .iter()
                .all(|(name, _)| matches!(*name, "json" | "root"));
        if explicit || ordinary {
            if !args.duplicate_flags().is_empty()
                || (explicit && (!args.flag_bool("sql-v2-first-record-preview") || !as_json))
                || flags.iter().any(|(name, _)| {
                    !matches!(*name, "json" | "root" | "sql-v2-first-record-preview")
                })
            {
                return None;
            }
            let root = match args.flag_string("root") {
                Some(root) if !root.is_empty() && !root.starts_with('-') => Path::new(root),
                None if !flags.iter().any(|(name, _)| *name == "root") => Path::new("."),
                _ => return None,
            };
            let version = index_read::tool_version()?;
            let assessment = index_read::sql_v2::assess(root, &version);
            #[cfg(feature = "sql-v2-ordinary-record-preview")]
            let assessment = assessment.or_else(|error| {
                if ordinary && !explicit {
                    index_read::sql_v2::assess_rebuilt(root, &version)
                } else {
                    Err(error)
                }
            });
            let report = assessment.map(|observed| observed.report).or_else(|error| {
                if as_json {
                    sql_v2::observe_tracked_edit(root, &version)
                } else {
                    Err(error)
                }
            });
            match report {
                Ok(report) => {
                    let exit = match report["verdict"].as_str()? {
                        "PASS" | "WARN" => 0,
                        "BLOCK" => 3,
                        _ => return None,
                    };
                    let (stdout, stderr) = if as_json {
                        (serde_json::to_string_pretty(&report).ok()?, None)
                    } else {
                        render_text(&report, 0, index_read::color_enabled())?
                    };
                    return Some(Outcome::Report {
                        stdout,
                        stderr,
                        recorded_line: None,
                        exit,
                    });
                }
                Err(_) if explicit => return None,
                Err(_) => {}
            }
        }
    }
    #[cfg(all(
        feature = "python-index-workspace-first-probe",
        any(
            unix,
            all(
                windows,
                feature = "native-only",
                feature = "python-index-windows-first-record-proof"
            )
        )
    ))]
    if args.positionals() == ["verify", "diff"]
        && args
            .flags()
            .iter()
            .any(|(name, _)| *name == "python-workspace-preview")
    {
        return Some(python::verify_recorded_workspace(&args));
    }
    #[cfg(all(
        windows,
        target_arch = "x86_64",
        feature = "windows-python-workspace-unflagged-preview"
    ))]
    if let Some(outcome) = python::verify_windows_profiled_workspace(&args) {
        return Some(outcome);
    }
    #[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
    if !has_output && let Some(outcome) = python::verify_profiled_workspace(&args) {
        return Some(outcome);
    }
    if args.positionals() != ["verify", "diff"]
        || !args.duplicate_flags().is_empty()
        || args.flags().iter().any(|(name, _)| {
            if *name == "python-index-preview" {
                return !cfg!(all(
                    windows,
                    feature = "native-only",
                    feature = "python-index-windows-first-record-proof"
                ));
            }
            !matches!(
                *name,
                "json"
                    | "format"
                    | "root"
                    | "fail-on"
                    | "strict"
                    | "record"
                    | "base"
                    | "head"
                    | "staged"
                    | "output"
            )
        })
    {
        return None;
    }
    let (format, fail_on) = format_and_failure_threshold(&args)?;
    #[cfg(all(unix, feature = "python-index-first-record-preview"))]
    if args.flag_bool("record") {
        let anchor = match args.flag_string("root") {
            Some(root) if !root.is_empty() && !root.starts_with('-') => {
                semctx_index_write::FirstIndexWorkspace::from_root(Path::new(root)).ok()
            }
            None if !args.flags().iter().any(|(name, _)| *name == "root") => {
                semctx_index_write::FirstIndexWorkspace::from_current_dir().ok()
            }
            _ => None,
        };
        if let Some(anchor) = anchor
            && semctx_python_extract::python_index_config(anchor.root_path())
                .is_ok_and(|config| super::index_python::strict_config(&config))
        {
            if let Some(base) = args.flag_string("base") {
                return range::verify(
                    anchor.root_path(),
                    base,
                    args.flag_string("head").unwrap_or("HEAD"),
                    format,
                    fail_on,
                    true,
                    None,
                );
            }
            if args
                .flags()
                .iter()
                .any(|(name, _)| matches!(*name, "base" | "head"))
            {
                return None;
            }
            let display_root = args
                .flag_string("root")
                .map_or_else(|| anchor.root_path(), Path::new);
            return python::record_direct(&anchor, display_root, format, fail_on);
        }
    }
    #[cfg(all(
        windows,
        feature = "native-only",
        feature = "python-index-windows-first-record-proof"
    ))]
    if args
        .flags()
        .iter()
        .any(|(name, _)| *name == "python-index-preview")
    {
        if !args.flag_bool("python-index-preview")
            || !matches!(&format, Format::Json)
            || args.flags().iter().any(|(name, _)| {
                !matches!(*name, "json" | "format" | "root" | "python-index-preview")
            })
        {
            return None;
        }
        let anchor = match args.flag_string("root") {
            Some(root) if !root.is_empty() && !root.starts_with('-') => {
                semctx_index_write::FirstIndexWorkspace::from_root(Path::new(root))
            }
            None if !args.flags().iter().any(|(name, _)| *name == "root") => {
                semctx_index_write::FirstIndexWorkspace::from_current_dir()
            }
            _ => return None,
        }
        .ok()?;
        let config = semctx_python_extract::python_index_config(anchor.root_path()).ok()?;
        if !super::index_python::strict_config(&config) {
            return None;
        }
        return python::verify_windows_dirty_recorded(&anchor, format, fail_on);
    }
    let root = match args.flag_string("root") {
        Some(root) if !root.is_empty() && !root.starts_with('-') => PathBuf::from(root),
        None => std::env::current_dir().ok()?,
        _ => return None,
    };
    let root = root.as_path();
    #[cfg(all(unix, feature = "native-only"))]
    if let Some(output) = args.flag_string("output") {
        let reserved = output::is_reserved_path(root, Path::new(output));
        let requested_fail_on = args.flag_string("fail-on");
        if (reserved && (requested_fail_on != Some("none") || args.flag_string("base").is_none()))
            || (!reserved && requested_fail_on.is_some())
        {
            return None;
        }
    }
    #[cfg(all(windows, feature = "python-index-windows-first-record-proof"))]
    if semctx_python_extract::python_index_config(root)
        .is_ok_and(|config| super::index_python::strict_config(&config))
    {
        if args
            .flags()
            .iter()
            .any(|(name, _)| matches!(*name, "record" | "base" | "head"))
        {
            return None;
        }
        if args.flags().iter().any(|(name, _)| *name == "staged") {
            return if args.flag_bool("staged") {
                python::verify_staged_recorded(root, format, fail_on)
            } else {
                None
            };
        }
        return python::verify_current_recorded(root, format, fail_on);
    }
    #[cfg(all(unix, feature = "python-index-preview"))]
    if !has_output
        && semctx_python_extract::python_index_config(root)
            .is_ok_and(|config| super::index_python::strict_config(&config))
    {
        if args.flags().iter().any(|(name, _)| *name == "record") {
            return None;
        }
        let source = if let Some(base) = args.flag_string("base") {
            Some((base, args.flag_string("head").unwrap_or("HEAD")))
        } else if args
            .flags()
            .iter()
            .any(|(name, _)| matches!(*name, "base" | "head"))
        {
            return None;
        } else {
            None
        };
        let staged = args.flag_bool("staged");
        if args.flags().iter().any(|(name, _)| *name == "staged") && (!staged || source.is_some()) {
            return None;
        }
        return python::verify(root, source, staged, format, fail_on);
    }
    if args.flags().iter().any(|(name, _)| *name == "staged") {
        #[cfg(all(unix, feature = "native-only"))]
        return staged_sql_preimage::run(&args);
        #[cfg(not(all(unix, feature = "native-only")))]
        return None;
    }
    #[cfg(feature = "native-analysis-preview")]
    if !has_output
        && !args.flags().iter().any(|(name, _)| *name == "record")
        && crate::index_repository::ordinary_v2_globs(root)
    {
        return None;
    }
    if let Some(base) = args.flag_string("base") {
        return range::verify(
            root,
            base,
            args.flag_string("head").unwrap_or("HEAD"),
            format,
            fail_on,
            args.flag_bool("record"),
            args.flag_string("output").map(Path::new),
        );
    }
    if args.flags().iter().any(|(name, _)| *name == "base") {
        return None;
    }
    let head = if args.flags().iter().any(|(name, _)| *name == "head") {
        if has_output || args.flags().iter().any(|(name, _)| *name == "record") {
            return None;
        }
        let reference = args.flag_string("head")?;
        if !crate::verify_preflight::ordinary_ref(reference) {
            return None;
        }
        range::require_local_history(root)?;
        let resolution = range::resolve(root, reference, "head")?;
        Some((reference, resolution))
    } else {
        None
    };
    #[cfg(all(unix, feature = "native-only"))]
    let output_destination = match args.flag_string("output") {
        Some(destination) => Some(output::Destination::observe(root, Path::new(destination))?),
        None => None,
    };
    let baseline = if args.flag_bool("record") {
        Some(index_record::Baseline::capture(root)?)
    } else {
        None
    };
    let observe = || {
        VerificationInputs::observe(root).or_else(|| {
            if let Some(baseline) = &baseline {
                #[cfg(all(unix, feature = "native-only"))]
                return stale_parent::observe(root, baseline);
                #[cfg(not(all(unix, feature = "native-only")))]
                {
                    let _ = baseline;
                    return None;
                }
            }
            markdown::observe(root)
        })
    };
    let before = observe();
    #[cfg(all(unix, feature = "native-only"))]
    if before.is_none()
        && matches!(format, Format::Json)
        && args
            .flags()
            .iter()
            .all(|(name, _)| matches!(*name, "root" | "json"))
        && let Some(verification) = staged_sql_preimage::verify_indexed_worktree(root)
    {
        let verdict = verification.report["verdict"].as_str()?;
        return Some(Outcome::Report {
            stdout: serde_json::to_string_pretty(&verification.report).ok()?,
            stderr: None,
            recorded_line: None,
            exit: verification_exit(verdict, fail_on),
        });
    }
    #[cfg(all(unix, feature = "native-only"))]
    if before.is_none()
        && matches!(format, Format::Text | Format::Json)
        && args
            .flags()
            .iter()
            .all(|(name, _)| *name == "root" || matches!(format, Format::Json) && *name == "json")
    {
        let version = index_read::tool_version()?;
        let excluded = || {
            index_read::excluded_python::assess(root, &version)
                .map(|observation| (observation.report, observation.impacted_nodes))
        };
        #[cfg(feature = "sql-python-first-record-preview")]
        let mixed = || {
            index_record::mixed::assess_index_read(root, &version)
                .map(|observation| (observation.report, 0))
        };
        #[cfg(feature = "sql-python-first-record-preview")]
        let assessed = if matches!(format, Format::Text) {
            mixed().or_else(|_| excluded())
        } else {
            excluded().or_else(|_| mixed())
        };
        #[cfg(not(feature = "sql-python-first-record-preview"))]
        let assessed = excluded();
        let (report, impacted_nodes) = assessed.ok()?;
        let (stdout, stderr) = if matches!(format, Format::Text) {
            render_text(&report, impacted_nodes, index_read::color_enabled())?
        } else {
            (serde_json::to_string_pretty(&report).ok()?, None)
        };
        return Some(Outcome::Report {
            stdout,
            stderr,
            recorded_line: None,
            exit: 0,
        });
    }
    let before = before?;
    let head = if let Some((reference, resolution)) = head {
        if !before.git.1.is_empty() || !matches!(before.binding, Binding::Current(_)) {
            return None;
        }
        match resolution {
            Ok(object) => Some((reference, object)),
            Err(_) => {
                let refusal = range::resolve(root, reference, "head")?.err()?;
                if before != observe()? {
                    return None;
                }
                return Some(refusal.outcome());
            }
        }
    } else {
        None
    };
    let explicit_diff = match &head {
        Some((_, object)) if before.git.0["headCommit"] != *object => {
            Some(explicit_head_diff(root, object, &before)?)
        }
        _ => None,
    };
    #[cfg(all(unix, feature = "native-only"))]
    if has_output && !output::ordinary_clean_sql(&before) {
        return None;
    }
    let verification = if let Some(diff) = &explicit_diff {
        semctx_verify_diff::compute_legacy_diff(
            &diff.patch,
            &before.rows,
            &before.capture["config"],
            &diff.co_changes,
        )
        .ok()?
    } else {
        index_record::verify_worktree(root, &before.git, &before.capture, &before.rows).ok()?
    };
    let mut report = verification.report;
    if let Some((reference, _)) = &head {
        report["head"] = json!(reference);
    }
    if let Some(unknown) = before.binding.unknown() {
        let unknowns = report["unknowns"].as_array_mut()?;
        let unknown = json!(unknown);
        if !unknowns.contains(&unknown) {
            unknowns.push(unknown);
        }
    }
    if explicit_diff.is_some() {
        block_analyzed_commit_mismatch(&mut report)?;
    }
    #[cfg(all(unix, feature = "native-only"))]
    if matches!(before.binding, Binding::ParentMismatch(_)) {
        block_analyzed_commit_mismatch(&mut report)?;
    }
    let color = index_read::color_enabled();
    let recorded_line = if matches!(format, Format::Text) && baseline.is_some() {
        let path = recorded_state_output_path(root)?;
        Some(index_read::paint(
            &format!("recorded verification state -> {}", path.display()),
            2,
            color,
        ))
    } else {
        None
    };
    let (stdout, stderr) = match format {
        Format::Json => (serde_json::to_string_pretty(&report).ok()?, None),
        Format::Github => (render_github(&report)?, None),
        Format::Text => render_text(&report, verification.impacted_nodes, color)?,
    };
    let verdict = report["verdict"].as_str()?;
    if let Some((reference, object)) = &head {
        range::require_local_history(root)?;
        if range::resolve(root, reference, "head")?.ok()?.as_str() != object
            || explicit_diff.as_ref().is_some_and(|diff| {
                explicit_head_diff(root, object, &before).as_ref() != Some(diff)
            })
        {
            return None;
        }
    }
    let after = observe()?;
    if before != after
        || baseline
            .as_ref()
            .is_some_and(|baseline| !baseline.still_matches(root))
    {
        return None;
    }
    #[cfg(all(unix, feature = "native-only"))]
    if let Some(destination) = output_destination {
        let exit = if verdict == "BLOCK" { 3 } else { 0 };
        return destination.publish(&before, stdout, exit, |_| true);
    }
    if let Some(baseline) = baseline {
        let recorded_at = time::OffsetDateTime::now_utc()
            .format(ISO_MILLISECONDS)
            .ok()?;
        let input = json!({
            "before": before.git.0, "after": after.git.0,
            "analyzedSourceHash": before.git.0["analyzedSourceHash"],
            "verdict": verdict, "recordedAt": recorded_at,
        });
        if let Err(error) = baseline.write(root, &input.to_string()) {
            return Some(Outcome::WriteFailed(error));
        }
    }
    Some(Outcome::Report {
        stdout,
        stderr,
        recorded_line,
        exit: verification_exit(verdict, fail_on),
    })
}

#[cfg(all(feature = "native-only", any(unix, windows)))]
pub(crate) fn prepare_pre_commit_record(
    root: &Path,
    displayed_root: &Path,
    staged: &Value,
    reason: &str,
) -> Option<PreparedPreCommitRecord> {
    let recorded_at = time::OffsetDateTime::now_utc()
        .format(ISO_MILLISECONDS)
        .ok()?;
    let before = VerificationInputs::observe(root)?;
    if before.git.0 != *staged
        || !before.git.1.is_empty()
        || !matches!(before.binding, Binding::Current(_))
        || !before.capture["files"].as_array()?.iter().all(|file| {
            file["relPath"]
                .as_str()
                .is_some_and(|path| path.ends_with(".sql"))
        })
    {
        return None;
    }
    let verification =
        index_record::verify_worktree(root, &before.git, &before.capture, &before.rows).ok()?;
    let report = verification.report;
    let color = index_read::color_enabled();
    let (stdout, stderr) = render_text(&report, verification.impacted_nodes, color)?;
    let title = index_read::paint(
        &format!(
            "pre-commit: {reason} — recorded a new verification of the tree about to be committed"
        ),
        1,
        color,
    );
    let path = recorded_state_output_path(displayed_root)?;
    let verdict = report["verdict"].as_str()?.to_owned();
    let outcome = Outcome::Report {
        stdout: format!("\n{title}\n{stdout}"),
        stderr,
        recorded_line: Some(index_read::paint(
            &format!("recorded verification state -> {}", path.display()),
            2,
            color,
        )),
        exit: if verdict == "BLOCK" { 3 } else { 0 },
    };
    Some(PreparedPreCommitRecord {
        before,
        outcome,
        verdict,
        recorded_at,
    })
}

#[cfg(all(feature = "native-only", any(unix, windows)))]
pub(crate) struct PreparedPreCommitRecord {
    before: VerificationInputs,
    outcome: Outcome,
    verdict: String,
    recorded_at: String,
}

#[cfg(all(feature = "native-only", any(unix, windows)))]
impl PreparedPreCommitRecord {
    pub(crate) fn publish(self, root: &Path, baseline: &index_record::Baseline) -> Option<Outcome> {
        let after = VerificationInputs::observe(root)?;
        if self.before != after {
            return None;
        }
        let input = json!({
            "before": self.before.git.0,
            "after": after.git.0,
            "analyzedSourceHash": self.before.git.0["analyzedSourceHash"],
            "verdict": self.verdict,
            "recordedAt": self.recorded_at,
        });
        Some(match baseline.write(root, &input.to_string()) {
            Ok(()) => self.outcome,
            Err(error) => Outcome::WriteFailed(error),
        })
    }
}

#[derive(PartialEq)]
struct VerificationInputs {
    git: (Value, Vec<u8>),
    capture: Value,
    rows: Value,
    binding: Binding,
}

#[derive(PartialEq)]
enum Binding {
    Current(Value),
    Stale(String),
    #[cfg(all(unix, feature = "native-only"))]
    ParentMismatch(String),
    MarkdownReadOnly {
        seal: Value,
        unresolved: Option<String>,
        baseline: Option<Vec<u8>>,
    },
}

impl Binding {
    fn unknown(&self) -> Option<&str> {
        match self {
            Self::Current(_) => None,
            #[cfg(all(unix, feature = "native-only"))]
            Self::ParentMismatch(_) => None,
            Self::Stale(_) => Some(index_read::STALE_BASELINE_UNKNOWN),
            Self::MarkdownReadOnly { unresolved, .. } => unresolved.as_deref(),
        }
    }
}

#[cfg(unix)]
pub(crate) fn provided_sql_report(root: &Path, diff: &str) -> Option<Value> {
    let before = VerificationInputs::observe(root)?;
    if !matches!(before.binding, Binding::Current(_)) || !before.git.1.is_empty() {
        return None;
    }
    let mut report =
        index_record::verify_provided_sql(diff.as_bytes(), &before.capture, &before.rows)
            .ok()?
            .report;
    if before != VerificationInputs::observe(root)? {
        return None;
    }
    index_record::block_provided_sql(&mut report)?;
    Some(report)
}

impl VerificationInputs {
    fn observe(root: &Path) -> Option<Self> {
        Self::observe_with_index(root).map(|(inputs, _)| inputs)
    }

    fn observe_with_index(root: &Path) -> Option<(Self, Option<semctx_sql_index::PreparedIndex>)> {
        #[cfg(all(feature = "native-only", any(unix, windows)))]
        if crate::index_repository::is_v2_config(root) {
            return None;
        }
        if semctx_sql_index::legacy_sql_excluded_by_typescript(root) {
            return None;
        }
        let git = capture_recordable_git_observation(root).ok()?;
        let capture = semctx_sql_index::capture(root).ok()?;
        index_record::validate_change_scope(&git.1, &capture).ok()?;
        let version = index_read::tool_version()?;
        if let Ok(stale) = index_read::read_stale_sql_index(root, &git.0, &capture, &version) {
            return Some((
                Self {
                    git,
                    capture,
                    rows: stale.rows,
                    binding: Binding::Stale(stale.binding),
                },
                None,
            ));
        }
        let report = index_read::mcp_status(root)?;
        if report["canRunHighRiskControl"] != true {
            return None;
        }
        let seal = report["freshnessSeal"].clone();
        let version = seal["toolVersion"].as_str()?;
        let prepared =
            semctx_sql_index::prepare_index(root, &capture, seal["indexedAt"].as_str()?, version)
                .ok()?;
        if prepared.seal != seal || git.0["headCommit"] != seal["headAtCapture"] {
            return None;
        }
        let rows = index_record::check_rebuilt_index(root, &prepared).ok()?;
        Some((
            Self {
                git,
                capture,
                rows,
                binding: Binding::Current(seal),
            },
            Some(prepared),
        ))
    }
}

pub(crate) enum Format {
    Text,
    Github,
    Json,
}

pub(crate) fn recorded_state_output_path(root: &Path) -> Option<PathBuf> {
    let mut normalized = PathBuf::new();
    for component in root.components() {
        match component {
            Component::CurDir => (),
            Component::ParentDir => return None,
            _ => normalized.push(component.as_os_str()),
        }
    }
    Some(normalized.join(".semctx").join("verification-state.json"))
}

fn github_data(text: &str) -> String {
    text.replace('%', "%25")
        .replace('\r', "%0D")
        .replace('\n', "%0A")
}

fn github_property(text: &str) -> String {
    github_data(text).replace(',', "%2C").replace(':', "%3A")
}

pub(crate) fn render_github(report: &Value) -> Option<String> {
    render_github_source(report, "working tree")
}

pub(crate) fn render_github_source(report: &Value, source: &str) -> Option<String> {
    let mut lines = Vec::new();
    for finding in report["findings"].as_array()? {
        let command = finding_command(finding, "error", "warning")?;
        let title = github_property(&format!("semctx: {}", finding["rule"].as_str()?));
        let message = github_data(finding["message"].as_str()?);
        let locations = finding["locations"].as_array()?;
        if locations.is_empty() {
            lines.push(format!("::{command} title={title}::{message}"));
            continue;
        }
        for location in locations {
            let file = github_property(location["file"].as_str()?);
            let line = location["line"]
                .as_u64()
                .map_or_else(String::new, |line| format!(",line={line}"));
            lines.push(format!(
                "::{command} title={title},file={file}{line}::{message}"
            ));
        }
    }
    lines.push(format!(
        "::notice::semctx verdict {} — {} block, {} warn (range {})",
        report["verdict"].as_str()?,
        report["summary"]["blockCount"].as_u64()?,
        report["summary"]["warnCount"].as_u64()?,
        report["range"].as_str().unwrap_or(source),
    ));
    Some(lines.join("\n"))
}

fn finding_command<'a>(finding: &Value, block: &'a str, warn: &'a str) -> Option<&'a str> {
    match finding["severity"].as_str()? {
        "block" => Some(block),
        "warn" => Some(warn),
        _ => None,
    }
}

pub(crate) fn render_text(
    report: &Value,
    impacted_nodes: usize,
    color: bool,
) -> Option<(String, Option<String>)> {
    render_text_source(report, impacted_nodes, color, "working tree")
}

pub(crate) fn render_text_source(
    report: &Value,
    impacted_nodes: usize,
    color: bool,
    source: &str,
) -> Option<(String, Option<String>)> {
    let paint = |text: &str, code: u8| index_read::paint(text, code, color);
    let verdict = report["verdict"].as_str()?;
    let (verdict_color, label, completion) = match verdict {
        "PASS" => (32, "OK", "no blocking violations"),
        "WARN" => (33, "WARN", "non-blocking warnings present"),
        "BLOCK" => (31, "ERROR", "blocking violations present"),
        _ => return None,
    };
    let changed = report["changedFiles"].as_array()?.len();
    let mut lines = Vec::new();
    heading(
        &mut lines,
        &format!("Verdict: {}", paint(verdict, verdict_color)),
        color,
    );
    lines.extend([
        format!(
            "  range         : {}",
            report["range"].as_str().unwrap_or(source)
        ),
        format!("  changed files : {changed}"),
        format!("  impacted nodes: {impacted_nodes}"),
    ]);
    for (field, title, invariant) in [
        ("impactedInvariants", "Impacted invariants", true),
        ("impactedContracts", "Impacted contracts", false),
    ] {
        let claims = report[field].as_array()?;
        if !claims.is_empty() {
            heading(&mut lines, title, color);
        }
        for claim in claims {
            let flag = if invariant {
                format!("{} ", paint("!", 31))
            } else {
                String::new()
            };
            let status = format!("[{}]", claim["verificationStatus"].as_str()?);
            lines.push(format!(
                "  {flag}{} {}",
                claim["statement"].as_str()?,
                paint(&status, 2)
            ));
        }
    }
    heading(&mut lines, "Recommended tests", color);
    let tests = report["recommendedTests"].as_array()?;
    if tests.is_empty() {
        lines.push(paint("  none", 2));
    }
    for test in tests {
        let name = test["file"].as_str().or_else(|| test["name"].as_str())?;
        lines.push(format!("  {}", paint(name, 32)));
    }
    let contradictions = report["contradictions"].as_array()?;
    if !contradictions.is_empty() {
        heading(&mut lines, "Contradictions touched (non-normative)", color);
        for claim in contradictions {
            lines.push(format!(
                "  {} {}",
                paint("~", 33),
                claim["statement"].as_str()?
            ));
        }
    }
    let unknowns = report["unknowns"].as_array()?;
    if !unknowns.is_empty() {
        heading(&mut lines, "Unknowns", color);
        for unknown in unknowns {
            lines.push(format!("  {} {}", paint("?", 2), unknown.as_str()?));
        }
    }
    if let Some(co_changes) = report["coChangedFiles"]
        .as_array()
        .filter(|changes| !changes.is_empty())
    {
        heading(&mut lines, "Historically co-changed (advisory)", color);
        for change in co_changes {
            let tops = change["coChanged"]
                .as_array()?
                .iter()
                .take(5)
                .map(|other| {
                    Some(format!(
                        "{} ({})",
                        other["file"].as_str()?,
                        other["commits"].as_u64()?
                    ))
                })
                .collect::<Option<Vec<_>>>()?
                .join(", ");
            lines.push(format!(
                "  {} {} -> {tops}",
                paint("~", 2),
                change["file"].as_str()?
            ));
        }
    }
    heading(&mut lines, "Findings", color);
    let findings = report["findings"].as_array()?;
    if findings.is_empty() {
        lines.push(paint("  none", 2));
    }
    for finding in findings {
        let tag = finding_command(finding, "BLOCK", "WARN ")?;
        let tag = paint(tag, if tag == "BLOCK" { 31 } else { 33 });
        lines.push(format!(
            "  [{tag}] {}: {}",
            finding["rule"].as_str()?,
            finding["message"].as_str()?
        ));
    }
    lines.push(String::new());
    let completion = format!("{} {completion}", paint(label, verdict_color));
    let stderr = if verdict == "PASS" {
        lines.push(completion);
        None
    } else {
        Some(completion)
    };
    Some((lines.join("\n"), stderr))
}

fn heading(lines: &mut Vec<String>, title: &str, color: bool) {
    lines.extend([String::new(), index_read::paint(title, 1, color)]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failure_threshold_controls_exit_without_changing_the_verdict() {
        for (verdict, expected) in [
            ("PASS", [0, 0, 0]),
            ("WARN", [0, 3, 0]),
            ("BLOCK", [3, 3, 0]),
        ] {
            for (threshold, exit) in ["block", "warn", "none"].into_iter().zip(expected) {
                assert_eq!(
                    verification_exit(verdict, threshold),
                    exit,
                    "{verdict}/{threshold}"
                );
            }
        }
    }

    #[test]
    fn github_annotations_escape_workflow_properties_and_message_data() {
        let report = json!({
            "verdict": "BLOCK",
            "findings": [
                {"severity":"block","rule":"test:rule,first","message":"example 100%\r\n::notice:: text",
                 "locations":[{"file":"a,b:c%.sql","line":2}]},
                {"severity":"warn","rule":"another","message":"no location","locations":[]}
            ],
            "summary": {"blockCount":1,"warnCount":1}
        });
        assert_eq!(
            render_github(&report).unwrap(),
            concat!(
                "::error title=semctx%3A test%3Arule%2Cfirst,file=a%2Cb%3Ac%25.sql,line=2::example 100%25%0D%0A::notice:: text\n",
                "::warning title=semctx%3A another::no location\n",
                "::notice::semctx verdict BLOCK — 1 block, 1 warn (range working tree)"
            )
        );
    }
}

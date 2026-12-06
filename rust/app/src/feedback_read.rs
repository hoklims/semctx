use std::collections::BTreeSet;
use std::ffi::OsString;
#[cfg(unix)]
use std::fs::{self, File};
#[cfg(unix)]
use std::io::{self, Read};
#[cfg(unix)]
use std::path::Component;
use std::path::{Path, PathBuf};

#[cfg(unix)]
use rustix::fd::OwnedFd;
#[cfg(unix)]
use rustix::fs::{AtFlags, FileType, Mode, OFlags, Stat, fstat, open, openat, statat};
use semctx_cli_args::parse_args;
use serde_json::{Value, json};

#[cfg(unix)]
use crate::anchored_local_read::{open_nofollow_directory_chain, same_node, same_snapshot};
use crate::index_read::{color_enabled, paint};

#[cfg(unix)]
const DIRECTORY: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);
#[cfg(unix)]
const FILE: OFlags = OFlags::RDONLY
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK)
    .union(OFlags::CLOEXEC);
const MAX_STORE_BYTES: u64 = 4 * 1024 * 1024;

pub(crate) struct Outcome {
    pub stdout: Option<String>,
    pub stderr: Option<String>,
    pub code: i32,
}

impl Outcome {
    fn success(stdout: String) -> Self {
        Self {
            stdout: Some(stdout),
            stderr: None,
            code: 0,
        }
    }

    fn failure(error: impl AsRef<str>, details: Option<Value>) -> Self {
        let color = color_enabled();
        Self {
            stdout: details.map(|details| paint(&format!("{details:#}"), 2, color)),
            stderr: Some(format!("{} {}", paint("ERROR", 31, color), error.as_ref())),
            code: 1,
        }
    }
}

#[cfg(all(
    feature = "native-only",
    any(unix, all(windows, target_arch = "x86_64"))
))]
fn serialize_aggregate(records: &[Value]) -> Option<String> {
    let aggregate = aggregate_export(records, time::OffsetDateTime::now_utc())?;
    Some(format!("{aggregate:#}"))
}

#[cfg(all(
    feature = "native-only",
    any(unix, all(windows, target_arch = "x86_64"))
))]
fn aggregate_export(records: &[Value], now: time::OffsetDateTime) -> Option<Value> {
    use semctx_config_projection::blocking_condition;
    use std::collections::BTreeMap;

    let timestamp = time::macros::format_description!(
        "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z"
    );
    let generated_at = now.format(timestamp).ok()?;
    let mut known = 0;
    let mut outcomes = BTreeMap::<_, usize>::new();
    let mut rule_outcomes = BTreeMap::<_, usize>::new();
    let mut reasons = BTreeMap::<_, usize>::new();
    for record in records {
        let condition = blocking_condition(record["finding"]["rule"].as_str()?);
        known += usize::from(condition.is_some());
        let outcome = record["outcome"].as_str()?;
        *outcomes.entry(outcome).or_default() += 1;
        *rule_outcomes
            .entry((condition.unwrap_or("other"), outcome))
            .or_default() += 1;
        if let Some(reason) = record.get("reason") {
            *reasons.entry(reason.as_str()?).or_default() += 1;
        }
    }
    let by_outcome: Vec<_> = outcomes
        .into_iter()
        .map(|(outcome, count)| json!({"outcome": outcome, "count": count}))
        .collect();
    let by_rule_outcome: Vec<_> = rule_outcomes
        .into_iter()
        .map(|((rule, outcome), count)| json!({"rule": rule, "outcome": outcome, "count": count}))
        .collect();
    let by_reason: Vec<_> = reasons
        .into_iter()
        .map(|(reason, count)| json!({"reason": reason, "count": count}))
        .collect();
    Some(json!({
        "schemaVersion": 1,
        "kind": "feedback_aggregate",
        "generatedAt": generated_at,
        "totals": { "total": records.len(), "known": known, "absent": records.len() - known },
        "byOutcome": by_outcome,
        "byRuleOutcome": by_rule_outcome,
        "byReason": by_reason,
    }))
}

#[cfg(any(
    all(unix, feature = "native-only"),
    all(windows, feature = "windows-feedback-remove-preview")
))]
fn serialize(records: &[Value]) -> String {
    format!("{:#}\n", json!({"schemaVersion": 1, "records": records}))
}

#[cfg(any(
    all(unix, feature = "native-only"),
    all(windows, feature = "windows-feedback-remove-preview")
))]
fn timestamp(now: time::OffsetDateTime) -> Option<String> {
    let utc = now.to_offset(time::UtcOffset::UTC);
    if utc.year() < 0 {
        return None;
    }
    utc.format(TIMESTAMP).ok()
}

#[cfg(any(
    all(unix, feature = "native-only"),
    all(windows, feature = "windows-feedback-remove-preview")
))]
const TIMESTAMP: &[time::format_description::BorrowedFormatItem<'static>] = time::macros::format_description!(
    "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z"
);

enum StoreError {
    #[cfg(unix)]
    MissingRoot,
    #[cfg(unix)]
    Linked(&'static str, PathBuf),
    Corrupted(PathBuf),
    Changed(PathBuf),
    Unsupported,
}

#[cfg(all(unix, feature = "native-only"))]
mod export;
#[cfg(any(
    all(unix, feature = "native-only"),
    all(windows, feature = "windows-feedback-update-preview")
))]
mod feedback_answer;
#[cfg(all(unix, feature = "native-only"))]
mod first_record;
#[cfg(all(windows, feature = "windows-feedback-remove-preview"))]
mod windows_remove;

pub(crate) fn run(args: &[OsString]) -> Option<Outcome> {
    let utf8 = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()?;
    let parsed = parse_args(&utf8);
    #[cfg(all(unix, feature = "native-only"))]
    if parsed.positionals() == ["feedback", "record"] {
        return first_record::run(&parsed);
    }
    #[cfg(all(windows, target_arch = "x86_64", feature = "native-only"))]
    if parsed.positionals() == ["feedback", "export"]
        && (parsed.flag_bool("windows-feedback-export-preview")
            || cfg!(feature = "windows-feedback-external-export-preview")
                && ordinary_windows_export(&parsed))
    {
        return windows_export(&parsed);
    }
    #[cfg(all(windows, feature = "windows-feedback-remove-preview"))]
    if let ["feedback", "remove", id] = parsed.positionals()
        && parsed
            .flags()
            .contains(&("json", semctx_cli_args::FlagValue::Present))
        && parsed
            .flags()
            .iter()
            .all(|(name, _)| matches!(*name, "json" | "root"))
        && parsed.duplicate_flags().is_empty()
    {
        return windows_remove::run(Path::new(parsed.flag_string("root")?), id);
    }
    #[cfg(all(windows, feature = "windows-feedback-update-preview"))]
    if let ["feedback", "update", id] = parsed.positionals()
        && parsed
            .flags()
            .contains(&("json", semctx_cli_args::FlagValue::Present))
        && parsed
            .flags()
            .iter()
            .all(|(name, _)| matches!(*name, "json" | "root" | "outcome" | "reason" | "note"))
        && parsed.duplicate_flags().is_empty()
    {
        let root = Path::new(parsed.flag_string("root")?);
        return match feedback_answer::update_answer(&parsed) {
            Ok(answer) => windows_remove::run_update(root, id, answer),
            Err(outcome) => Some(outcome),
        };
    }
    let windows_export_stdout = cfg!(all(
        windows,
        target_arch = "x86_64",
        feature = "windows-feedback-read-preview"
    )) && parsed.positionals() == ["feedback", "export"];
    #[cfg(windows)]
    {
        let json = parsed
            .flags()
            .contains(&("json", semctx_cli_args::FlagValue::Present));
        let ordinary = cfg!(target_arch = "x86_64")
            && (windows_export_stdout
                || parsed.positionals() == ["feedback", "list"] && json
                || cfg!(feature = "windows-feedback-read-preview")
                    && matches!(
                        parsed.positionals(),
                        ["feedback", "list"] | ["feedback", "show"] | ["feedback", "show", _]
                    ))
            && parsed
                .flags()
                .iter()
                .all(|(name, _)| *name == "root" || *name == "json" && json);
        let explicit_preview = parsed.flag_bool("windows-feedback-preview")
            && (!parsed.flags().iter().any(|(name, _)| *name == "json")
                || parsed.flag_bool("json"))
            && matches!(
                parsed.positionals(),
                ["feedback", "list"] | ["feedback", "show", ..]
            );
        if !ordinary && !explicit_preview {
            return None;
        }
    }
    let export_output_preview =
        parsed.flag_bool("unix-feedback-export-preview") && parsed.flag_string("output").is_some();
    let export = windows_export_stdout
        || cfg!(all(unix, feature = "native-only"))
            && parsed.positionals() == ["feedback", "export"]
            && (parsed.flag_string("output").is_none() || export_output_preview);
    let remove_preview = cfg!(all(unix, feature = "native-only"))
        && matches!(parsed.positionals(), ["feedback", "remove", ..])
        && parsed.flag_bool("unix-feedback-remove-preview")
        && parsed.flag_bool("json");
    let update = cfg!(all(unix, feature = "native-only"))
        && matches!(parsed.positionals(), ["feedback", "update", _])
        && (parsed
            .flags()
            .contains(&("json", semctx_cli_args::FlagValue::Present))
            || parsed.flag_bool("unix-feedback-update-preview") && parsed.flag_bool("json"));
    if !parsed.duplicate_flags().is_empty()
        || parsed.flags().iter().any(|(name, _)| {
            !(matches!(*name, "json" | "root")
                || cfg!(windows) && *name == "windows-feedback-preview"
                || export
                    && (*name == "output"
                        || export_output_preview && *name == "unix-feedback-export-preview")
                || remove_preview && *name == "unix-feedback-remove-preview"
                || update
                    && (matches!(*name, "outcome" | "reason" | "note")
                        || *name == "unix-feedback-update-preview"
                            && parsed.flag_bool("unix-feedback-update-preview")))
        })
    {
        return None;
    }
    #[cfg(windows)]
    let (root, inherited) = {
        use crate::anchored_local_read::windows::InheritedDirectory;

        let inherited = if parsed.flags().iter().all(|(name, _)| *name != "root") {
            Some(InheritedDirectory::open().ok()?)
        } else {
            None
        };
        let supplied = match &inherited {
            Some(directory) => directory.root(),
            None => Path::new(parsed.flag_string("root")?),
        };
        if !supplied.is_absolute() || !crate::readiness::ordinary_path(supplied) {
            return None;
        }
        let root: PathBuf = supplied.components().collect();
        if supplied.as_os_str() != root.as_os_str() {
            return None;
        }
        (root, inherited)
    };
    let json_output = parsed.flags().iter().any(|(flag, _)| *flag == "json");
    #[cfg(all(unix, feature = "native-only"))]
    let update_answer = if update {
        match feedback_answer::update_answer(&parsed) {
            Ok(answer) => Some(answer),
            Err(outcome) => return Some(outcome),
        }
    } else {
        None
    };
    let (id, remove) = match parsed.positionals() {
        ["feedback", "list"] => (None, false),
        ["feedback", "export"] if export => (None, false),
        ["feedback", "show", id] => (Some(*id), false),
        ["feedback", "update", id] if update => (Some(*id), false),
        ["feedback", "remove", id] if json_output => (Some(*id), true),
        ["feedback", command @ ("show" | "remove")] if *command == "show" || json_output => {
            return Some(Outcome::failure(
                format!("[INVALID_TASK_INPUT] usage: semctx feedback {command} <record-id>"),
                None,
            ));
        }
        _ => return None,
    };
    #[cfg(unix)]
    let (root, cwd) = match parsed.flag_string("root") {
        Some(root)
            if Path::new(root).is_absolute()
                && Path::new(root)
                    .components()
                    .all(|part| matches!(part, Component::RootDir | Component::Normal(_))) =>
        {
            (PathBuf::from(root), None)
        }
        None if !parsed.flags().iter().any(|(flag, _)| *flag == "root") => {
            let (path, directory) =
                locate_current_dir(Path::new("."), std::env::current_dir).ok()?;
            (path, Some(directory))
        }
        _ => return None,
    };
    #[cfg(all(unix, feature = "native-only"))]
    let reserved_output = export
        && parsed.flag_string("output").is_some_and(|output| {
            crate::report_output::absolute(Path::new(output))
                .is_ok_and(|output| names_feedback_journal(&root, &output))
        });
    #[cfg(all(unix, feature = "native-only"))]
    let output = if export && !reserved_output {
        parsed
            .flag_string("output")
            .map(|path| export::OutsideDestination::prepare(&root, path))
            .transpose()
            .ok()?
    } else {
        None
    };
    #[cfg(unix)]
    let records = StoreAnchor::capture(&root, cwd.as_ref()).and_then(|anchor| {
        let (records, raw) = read_anchored_store(&anchor, &root, cwd.as_ref())?;
        Ok((records, raw, anchor))
    });
    #[cfg(windows)]
    let records = read_windows_records(&root, inherited.as_ref());
    let records = match records {
        Ok(records) => records,
        #[cfg(unix)]
        Err(StoreError::MissingRoot) => {
            return Some(Outcome::failure(
                "[STORE_ERROR] repository root does not exist",
                None,
            ));
        }
        #[cfg(unix)]
        Err(StoreError::Linked(label, path)) => {
            return Some(Outcome::failure(
                format!("[STORE_ERROR] {label} must not be a symlink"),
                Some(json!({"path":path.to_str()?})),
            ));
        }
        Err(StoreError::Corrupted(path)) => {
            let path = path.to_str()?;
            return Some(Outcome::failure(
                format!(
                    "[STORE_ERROR] feedback store is malformed at {path}; inspect or remove it manually before continuing"
                ),
                Some(json!({"path":path})),
            ));
        }
        Err(StoreError::Changed(path)) => {
            return Some(Outcome::failure(
                "[STORE_ERROR] feedback store changed while reading",
                Some(json!({"path":path.to_str()?})),
            ));
        }
        Err(StoreError::Unsupported) => return None,
    };
    #[cfg(unix)]
    let (records, _raw, _anchor) = records;
    #[cfg(all(unix, feature = "native-only"))]
    if export {
        if reserved_output {
            return Some(reserved_feedback_output());
        }
        if output.is_none() && parsed.flags().iter().any(|(name, _)| *name == "output") {
            return Some(Outcome::failure(
                "[INVALID_TASK_INPUT] --output requires a new local file path",
                None,
            ));
        }
        let serialized = serialize_aggregate(&records)?;
        return match output {
            Some(destination) => destination.publish(_anchor.repository_directory()?, serialized),
            None => Some(Outcome::success(serialized)),
        };
    }
    #[cfg(all(
        windows,
        target_arch = "x86_64",
        feature = "windows-feedback-read-preview"
    ))]
    if windows_export_stdout {
        return Some(Outcome::success(serialize_aggregate(&records)?));
    }
    let stdout = if let Some(id) = id {
        let Some(index) = records.iter().position(|record| record["recordId"] == id) else {
            return Some(Outcome::failure(
                "[INVALID_TASK_INPUT] feedback record was not found",
                None,
            ));
        };
        if remove {
            #[cfg(all(unix, feature = "native-only"))]
            if remove_preview
                || parsed
                    .flags()
                    .contains(&("json", semctx_cli_args::FlagValue::Present))
            {
                return first_record::remove(&_anchor, &root, cwd.as_ref(), records, &_raw, index);
            }
            return None;
        }
        #[cfg(all(unix, feature = "native-only"))]
        if let Some(answer) = update_answer {
            return first_record::update(
                &_anchor,
                &root,
                cwd.as_ref(),
                records,
                &_raw,
                index,
                answer,
            );
        }
        let record = &records[index];
        if json_output {
            format!("{:#}", json!({"record":record}))
        } else {
            render_show(record)
        }
    } else if json_output {
        format!("{:#}", json!({"records":records}))
    } else {
        render_list(&records)
    };
    Some(Outcome::success(stdout))
}

#[cfg(unix)]
fn locate_current_dir(
    current: &Path,
    path: impl FnOnce() -> io::Result<PathBuf>,
) -> io::Result<(PathBuf, OwnedFd)> {
    let directory = open(current, DIRECTORY, Mode::empty())?;
    Ok((path()?, directory))
}

#[cfg(all(unix, test))]
fn read_records(root: &Path, cwd: Option<&OwnedFd>) -> Result<Vec<Value>, StoreError> {
    let anchor = StoreAnchor::capture(root, cwd)?;
    read_anchored_store(&anchor, root, cwd).map(|(records, _)| records)
}

#[cfg(unix)]
fn read_anchored_store(
    anchor: &StoreAnchor,
    root: &Path,
    cwd: Option<&OwnedFd>,
) -> Result<(Vec<Value>, Vec<u8>), StoreError> {
    let Some(opened) = anchor.entry else {
        anchor.require_current(root, cwd, None)?;
        return Ok((Vec::new(), Vec::new()));
    };
    let path = root.join(".semctx/feedback/records.json");
    let file = openat(anchor.parent()?, "records.json", FILE, Mode::empty())
        .map_err(|_| StoreError::Unsupported)?;
    let status = fstat(&file).map_err(|_| StoreError::Unsupported)?;
    if !same_snapshot(&status, &opened)
        || FileType::from_raw_mode(status.st_mode) != FileType::RegularFile
    {
        return Err(StoreError::Changed(path));
    }
    let file = File::from(file);
    let mut bytes = Vec::new();
    (&file)
        .take(MAX_STORE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| StoreError::Unsupported)?;
    if bytes.len() as u64 > MAX_STORE_BYTES {
        return Err(StoreError::Unsupported);
    }
    anchor.require_current(root, cwd, Some(&file))?;
    Ok((decode_records(&bytes, &path)?, bytes))
}

#[cfg(all(windows, target_arch = "x86_64", feature = "native-only"))]
fn ordinary_windows_export(parsed: &semctx_cli_args::ParsedArgs<'_>) -> bool {
    parsed.flags().iter().all(|(name, value)| {
        matches!(*name, "root" | "output")
            || *name == "json" && *value == semctx_cli_args::FlagValue::Present
    }) && ["root", "output"].into_iter().all(|name| {
        parsed
            .flag_string(name)
            .map(Path::new)
            .is_some_and(|path| path.is_absolute() && crate::readiness::ordinary_path(path))
    })
}

#[cfg(all(windows, target_arch = "x86_64", feature = "native-only"))]
fn windows_export(parsed: &semctx_cli_args::ParsedArgs<'_>) -> Option<Outcome> {
    use crate::anchored_local_read::windows::FeedbackExport;
    use std::io;

    if !parsed.duplicate_flags().is_empty()
        || parsed.flags().iter().any(|(name, _)| {
            !matches!(
                *name,
                "root" | "output" | "json" | "windows-feedback-export-preview"
            )
        })
        || parsed.flags().iter().any(|(name, _)| *name == "json") && !parsed.flag_bool("json")
    {
        return None;
    }
    let root = Path::new(parsed.flag_string("root")?);
    let output = Path::new(parsed.flag_string("output")?);
    if names_feedback_journal(root, output) {
        return match read_windows_records(root, None) {
            Ok(_) => Some(reserved_feedback_output()),
            Err(StoreError::Corrupted(path)) => {
                let path = path.to_str()?;
                Some(Outcome::failure(
                    format!(
                        "[STORE_ERROR] feedback store is malformed at {path}; inspect or remove it manually before continuing"
                    ),
                    Some(json!({"path": path})),
                ))
            }
            Err(_) => None,
        };
    }
    let capture = FeedbackExport::open(root, output).ok()?;
    let path = root.join(".semctx").join("feedback").join("records.json");
    let records = match decode_records(&capture.read(MAX_STORE_BYTES).ok()?, &path) {
        Ok(records) => records,
        Err(StoreError::Corrupted(path)) => {
            return Some(Outcome::failure(
                format!(
                    "[STORE_ERROR] feedback store is malformed at {}; inspect or remove it manually before continuing",
                    path.display()
                ),
                Some(json!({"path": path.to_str()?})),
            ));
        }
        Err(_) => return None,
    };
    let serialized = serialize_aggregate(&records)?;
    let payload = format!("{serialized}\n");
    capture.revalidate(root, output).ok()?;
    Some(match capture.publish(payload.as_bytes()) {
        Ok(()) => Outcome::success(serialized),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            let path = output.display().to_string();
            Outcome::failure(
                format!("[IO_ERROR] refusing to overwrite an existing file: {path}"),
                Some(json!({"path": path})),
            )
        }
        Err(error) => Outcome::failure(
            format!("[IO_ERROR] failed to write feedback export: {error}"),
            None,
        ),
    })
}

#[cfg(windows)]
fn read_windows_records(
    root: &Path,
    inherited: Option<&crate::anchored_local_read::windows::InheritedDirectory>,
) -> Result<Vec<Value>, StoreError> {
    use crate::anchored_local_read::windows::{Refusal, read_bounded};

    let directories = &[".semctx", "feedback"];
    let name = "records.json";
    let path = root.join(".semctx").join("feedback").join(name);
    let bytes = match inherited {
        Some(directory) => directory.read_bounded(directories, name, MAX_STORE_BYTES),
        None => read_bounded(root, directories, name, MAX_STORE_BYTES),
    };
    match bytes {
        Ok(Some(bytes)) => decode_records(&bytes, &path),
        Ok(None) => Ok(Vec::new()),
        Err(Refusal::Changed) => Err(StoreError::Changed(path)),
        Err(_) => Err(StoreError::Unsupported),
    }
}

fn decode_records(bytes: &[u8], path: &Path) -> Result<Vec<Value>, StoreError> {
    let source = String::from_utf8_lossy(bytes);
    let parsed = parse_store(&source, path)?;
    let records = records(&parsed).ok_or_else(|| StoreError::Corrupted(path.to_owned()))?;
    if records.iter().any(|record| {
        [
            &record["finding"]["index"],
            &record["report"]["schemaVersion"],
        ]
        .iter()
        .any(|number| {
            number
                .as_f64()
                .is_some_and(|number| number > 9_007_199_254_740_991.0)
        })
    }) {
        return Err(StoreError::Unsupported);
    }
    Ok(records)
}

#[cfg(all(
    feature = "native-only",
    any(unix, all(windows, target_arch = "x86_64"))
))]
fn names_feedback_journal(root: &Path, output: &Path) -> bool {
    let journal = root.join(".semctx").join("feedback");
    let Some(parent) = output.parent() else {
        return false;
    };
    let Some(leaf) = output.file_name().and_then(|leaf| leaf.to_str()) else {
        return false;
    };
    let folded = leaf.to_uppercase().to_lowercase();
    #[cfg(unix)]
    let leaf = folded.as_str();
    #[cfg(windows)]
    let leaf = folded
        .split(':')
        .next()
        .unwrap_or_default()
        .trim_end_matches([' ', '.']);
    if !matches!(leaf, "records.json" | "records.json.lock") {
        return false;
    }
    #[cfg(unix)]
    let named_journal = parent == journal;
    #[cfg(windows)]
    let named_journal = root.is_absolute()
        && crate::readiness::ordinary_path(root)
        && parent
            .to_str()
            .zip(journal.to_str())
            .is_some_and(|(parent, journal)| parent.eq_ignore_ascii_case(journal));
    named_journal
}

#[cfg(all(
    feature = "native-only",
    any(unix, all(windows, target_arch = "x86_64"))
))]
fn reserved_feedback_output() -> Outcome {
    Outcome::failure(
        "[IO_ERROR] failed to write feedback export: refusing to write a report to the feedback journal",
        None,
    )
}

fn parse_store(source: &str, path: &Path) -> Result<Value, StoreError> {
    serde_json::from_str::<Value>(source).map_err(|error| {
        let diagnostic = error.to_string();
        let possibly_non_scalar = diagnostic.starts_with("lone leading surrogate")
            || diagnostic.starts_with("unexpected end of hex escape")
            || diagnostic.starts_with("invalid unicode code point");
        if possibly_non_scalar
            && serde_json::from_str::<&serde_json::value::RawValue>(source).is_ok()
        {
            StoreError::Unsupported
        } else {
            StoreError::Corrupted(path.to_owned())
        }
    })
}

#[cfg(unix)]
struct StoreAnchor {
    physical: PathBuf,
    directories: Vec<OwnedFd>,
    entry: Option<Stat>,
}

#[cfg(unix)]
impl StoreAnchor {
    fn capture(root: &Path, cwd: Option<&OwnedFd>) -> Result<Self, StoreError> {
        let physical = fs::canonicalize(root).map_err(|error| {
            if error.kind() == io::ErrorKind::NotFound {
                StoreError::MissingRoot
            } else {
                StoreError::Unsupported
            }
        })?;
        let directories =
            open_nofollow_directory_chain(&physical).map_err(|_| StoreError::Unsupported)?;
        let mut anchor = Self {
            physical,
            directories,
            entry: None,
        };
        if let Some(cwd) = cwd {
            let opened = fstat(anchor.parent()?).map_err(|_| StoreError::Unsupported)?;
            let retained = fstat(cwd).map_err(|_| StoreError::Unsupported)?;
            if !same_node(&opened, &retained) {
                return Err(StoreError::Changed(
                    root.join(".semctx/feedback/records.json"),
                ));
            }
        }
        let mut path = root.to_path_buf();
        for (name, label) in [
            (".semctx", "Semctx directory"),
            ("feedback", "feedback directory"),
        ] {
            path.push(name);
            let parent = anchor.parent()?;
            let Some(status) = lookup_entry(parent, name, &path, label, FileType::Directory)?
            else {
                return Ok(anchor);
            };
            let next = openat(parent, name, DIRECTORY, Mode::empty())
                .map_err(|_| StoreError::Unsupported)?;
            if !same_node(&status, &fstat(&next).map_err(|_| StoreError::Unsupported)?) {
                return Err(StoreError::Changed(path));
            }
            anchor.directories.push(next);
        }
        path.push("records.json");
        anchor.entry = lookup_entry(
            anchor.parent()?,
            "records.json",
            &path,
            "feedback store file",
            FileType::RegularFile,
        )?;
        Ok(anchor)
    }

    #[cfg(feature = "native-only")]
    fn repository_directory(&self) -> Option<&OwnedFd> {
        self.directories
            .get(self.physical.components().count().checked_sub(1)?)
    }

    fn parent(&self) -> Result<&OwnedFd, StoreError> {
        self.directories.last().ok_or(StoreError::Unsupported)
    }

    fn require_current(
        &self,
        root: &Path,
        cwd: Option<&OwnedFd>,
        file: Option<&File>,
    ) -> Result<(), StoreError> {
        let changed = || StoreError::Changed(root.join(".semctx/feedback/records.json"));
        let current = match Self::capture(root, cwd) {
            Ok(current) => current,
            Err(StoreError::MissingRoot | StoreError::Linked(_, _) | StoreError::Changed(_)) => {
                return Err(changed());
            }
            Err(error) => return Err(error),
        };
        if self.physical != current.physical || self.directories.len() != current.directories.len()
        {
            return Err(changed());
        }
        for (before, after) in self.directories.iter().zip(&current.directories) {
            if !same_node(
                &fstat(before).map_err(|_| StoreError::Unsupported)?,
                &fstat(after).map_err(|_| StoreError::Unsupported)?,
            ) {
                return Err(changed());
            }
        }
        match (&self.entry, &current.entry, file) {
            (Some(before), Some(after), Some(file))
                if same_snapshot(before, after)
                    && same_snapshot(
                        before,
                        &fstat(file).map_err(|_| StoreError::Unsupported)?,
                    ) =>
            {
                Ok(())
            }
            (None, None, None) => Ok(()),
            _ => Err(changed()),
        }
    }
}

#[cfg(unix)]
fn lookup_entry(
    directory: &OwnedFd,
    name: &str,
    path: &Path,
    label: &'static str,
    expected: FileType,
) -> Result<Option<Stat>, StoreError> {
    let status = match statat(directory, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(status) => status,
        Err(rustix::io::Errno::NOENT) => return Ok(None),
        Err(_) => return Err(StoreError::Unsupported),
    };
    let observed = FileType::from_raw_mode(status.st_mode);
    if observed == FileType::Symlink {
        return Err(StoreError::Linked(label, path.to_owned()));
    }
    if observed != expected {
        return Err(StoreError::Unsupported);
    }
    Ok(Some(status))
}

fn records(file: &Value) -> Option<Vec<Value>> {
    if !shape(file, &["schemaVersion", "records"], &[]) || file["schemaVersion"].as_f64()? != 1.0 {
        return None;
    }
    let mut seen = BTreeSet::new();
    file["records"]
        .as_array()?
        .iter()
        .map(|record| {
            let normalized = record_projection(record)?;
            seen.insert(normalized["recordId"].as_str()?.to_owned())
                .then_some(normalized)
        })
        .collect()
}

fn record_projection(record: &Value) -> Option<Value> {
    if !shape(
        record,
        &[
            "schemaVersion",
            "recordId",
            "report",
            "finding",
            "source",
            "outcome",
            "recordedAt",
            "updatedAt",
        ],
        &["reason", "note"],
    ) || record["schemaVersion"].as_f64()? != 1.0
    {
        return None;
    }
    let record_id = record["recordId"].as_str()?;
    let index = integer(&record["finding"]["index"])?;
    let report_version = integer(&record["report"]["schemaVersion"])?;
    let rule = record["finding"]["rule"]
        .as_str()
        .filter(|rule| !rule.is_empty())?;
    let outcome = record["outcome"].as_str()?;
    if !digest(record_id, "fb:")
        || !matches!(
            outcome,
            "useful" | "ignored" | "unclear" | "suspected-error"
        )
        || !shape(&record["report"], &["schemaVersion", "contentDigest"], &[])
        || !shape(&record["finding"], &["index", "rule", "digest"], &[])
        || !shape(&record["source"], &["base", "head", "range"], &[])
    {
        return None;
    }
    let content_digest = record["report"]["contentDigest"]
        .as_str()
        .filter(|value| digest(value, "sha256:"))?;
    let finding_digest = record["finding"]["digest"]
        .as_str()
        .filter(|value| digest(value, "sha256:"))?;
    let source = &record["source"];
    if !(source["base"].is_null() || source["base"].is_string())
        || !(source["range"].is_null() || source["range"].is_string())
        || !source["head"].is_string()
    {
        return None;
    }
    let recorded_at = record["recordedAt"].as_str()?;
    let updated_at = record["updatedAt"].as_str()?;
    if datetime(updated_at)? < datetime(recorded_at)? {
        return None;
    }
    let report = json!({"schemaVersion":report_version,"contentDigest":content_digest});
    let finding = json!({"index":index,"rule":rule,"digest":finding_digest});
    let source = json!({"base":source["base"],"head":source["head"],"range":source["range"]});
    let digest = semctx_canonical::digest_canonical(
        &json!({"report":report,"finding":finding,"source":source}),
    )
    .ok()?;
    if record_id.strip_prefix("fb:")? != digest.strip_prefix("sha256:")? {
        return None;
    }
    let mut result = json!({
        "schemaVersion":1,"recordId":record_id,"report":report,
        "finding":finding,"source":source,"outcome":outcome
    });
    if let Some(reason) = record.get("reason") {
        let reason = reason.as_str()?;
        if !matches!(
            reason,
            "false-positive"
                | "already-known"
                | "not-relevant"
                | "too-noisy"
                | "confirmed-correct"
                | "other"
        ) {
            return None;
        }
        result["reason"] = json!(reason);
    }
    if let Some(note) = record.get("note") {
        let note = note.as_str()?;
        if note.encode_utf16().count() > 500 {
            return None;
        }
        result["note"] = json!(note);
    }
    result["recordedAt"] = json!(recorded_at);
    result["updatedAt"] = json!(updated_at);
    Some(result)
}

fn shape(value: &Value, required: &[&str], optional: &[&str]) -> bool {
    value.as_object().is_some_and(|object| {
        required.iter().all(|key| object.contains_key(*key))
            && object
                .keys()
                .all(|key| required.contains(&key.as_str()) || optional.contains(&key.as_str()))
    })
}

fn digest(value: &str, prefix: &str) -> bool {
    value.strip_prefix(prefix).is_some_and(|hex| {
        hex.len() == 64
            && hex
                .bytes()
                .all(|byte| matches!(byte,b'0'..=b'9'|b'a'..=b'f'))
    })
}

fn integer(value: &Value) -> Option<Value> {
    let number = value.as_f64()?;
    if !number.is_finite() || number < 0.0 || number.fract() != 0.0 {
        return None;
    }
    if number < 18_446_744_073_709_551_616.0 {
        Some(json!(number as u64))
    } else {
        Some(json!(number))
    }
}

fn datetime(value: &str) -> Option<(time::Date, u8, u8, u8, u16)> {
    let (date, clock) = value.strip_suffix('Z')?.split_once('T')?;
    if date.len() != 10
        || date.as_bytes().get(4) != Some(&b'-')
        || date.as_bytes().get(7) != Some(&b'-')
    {
        return None;
    }
    let date = time::Date::from_calendar_date(
        i32::from(digits(date.get(0..4)?, 4)?),
        time::Month::try_from(u8::try_from(digits(date.get(5..7)?, 2)?).ok()?).ok()?,
        u8::try_from(digits(date.get(8..10)?, 2)?).ok()?,
    )
    .ok()?;
    let mut clock = clock.split(':');
    let hour = u8::try_from(digits(clock.next()?, 2)?)
        .ok()
        .filter(|hour| *hour < 24)?;
    let minute = u8::try_from(digits(clock.next()?, 2)?)
        .ok()
        .filter(|minute| *minute < 60)?;
    let seconds = clock.next().unwrap_or("00");
    if clock.next().is_some() {
        return None;
    }
    let (seconds, milliseconds) = match seconds.split_once('.') {
        Some((seconds, subseconds))
            if !subseconds.is_empty() && subseconds.bytes().all(|byte| byte.is_ascii_digit()) =>
        {
            let mut first = subseconds
                .bytes()
                .take(3)
                .chain(std::iter::repeat(b'0'))
                .take(3);
            let milliseconds = (0..3).try_fold(0, |total, _| {
                Some(total * 10 + u16::from(first.next()? - b'0'))
            })?;
            (seconds, milliseconds)
        }
        Some(_) => return None,
        None => (seconds, 0),
    };
    let seconds = u8::try_from(digits(seconds, 2)?)
        .ok()
        .filter(|seconds| *seconds < 60)?;
    Some((date, hour, minute, seconds, milliseconds))
}

fn digits(value: &str, width: usize) -> Option<u16> {
    (value.len() == width && value.bytes().all(|byte| byte.is_ascii_digit()))
        .then(|| value.parse().ok())
        .flatten()
}

fn string<'a>(item: &'a Value, key: &str) -> &'a str {
    item[key].as_str().unwrap_or_default()
}

fn render_list(records: &[Value]) -> String {
    let mut lines = vec![format!(
        "\n{}",
        paint("Local feedback (private)", 1, color_enabled())
    )];
    if records.is_empty() {
        lines.push("  none".to_owned());
    }
    for record in records {
        lines.push(format!(
            "  {}  {:16} rule={} finding={}",
            string(record, "recordId"),
            string(record, "outcome"),
            string(&record["finding"], "rule"),
            record["finding"]["index"]
        ));
    }
    lines.join("\n")
}

fn render_show(record: &Value) -> String {
    let title = format!("Feedback {} (private)", string(record, "recordId"));
    let mut lines = vec![
        format!("\n{}", paint(&title, 1, color_enabled())),
        format!("  outcome    : {}", string(record, "outcome")),
    ];
    for key in ["reason", "note"] {
        if let Some(value) = record[key].as_str() {
            lines.push(format!("  {key:11}: {value}"));
        }
    }
    lines.extend([
        format!("  rule       : {}", string(&record["finding"], "rule")),
        format!("  finding idx: {}", record["finding"]["index"]),
        format!("  recorded at: {}", string(record, "recordedAt")),
        format!("  updated at : {}", string(record, "updatedAt")),
    ]);
    lines.join("\n")
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn rejects_a_detached_feedback_directory_and_a_linked_replacement() -> io::Result<()> {
        let temporary = tempfile::tempdir()?;
        let root = temporary.path().canonicalize()?;
        let workspace = root.join(".semctx");
        let feedback = workspace.join("feedback");
        let outside = root.join("outside");
        fs::create_dir_all(&feedback)?;
        fs::create_dir(&outside)?;
        fs::write(feedback.join("records.json"), b"original-fictitious")?;
        fs::write(outside.join("records.json"), b"outside-fictitious")?;

        let anchor = StoreAnchor::capture(&root, None).ok().unwrap();
        let file = File::from(openat(
            anchor.parent().ok().unwrap(),
            "records.json",
            FILE,
            Mode::empty(),
        )?);
        fs::rename(&feedback, workspace.join("detached"))?;
        symlink(&outside, &feedback)?;

        assert!(matches!(
            anchor.require_current(&root, None, Some(&file)),
            Err(StoreError::Changed(_))
        ));
        assert!(matches!(
            read_records(&root, None),
            Err(StoreError::Linked("feedback directory", _))
        ));
        assert_eq!(
            fs::read(outside.join("records.json"))?,
            b"outside-fictitious"
        );
        Ok(())
    }

    #[test]
    fn rejects_a_regular_replacement_and_keeps_stable_requested_root_aliases() -> io::Result<()> {
        let temporary = tempfile::tempdir()?;
        let base = temporary.path().canonicalize()?;
        let root = base.join("root");
        let alias = base.join("alias");
        let parent = root.join(".semctx/feedback");
        fs::create_dir_all(&parent)?;
        symlink(&root, &alias)?;
        fs::write(
            parent.join("records.json"),
            br#"{"schemaVersion":1,"records":[]}"#,
        )?;
        assert!(read_records(&alias, None).ok().unwrap().is_empty());
        let anchor = StoreAnchor::capture(&alias, None).ok().unwrap();
        let file = File::from(openat(
            anchor.parent().ok().unwrap(),
            "records.json",
            FILE,
            Mode::empty(),
        )?);
        fs::write(parent.join("next"), br#"{"schemaVersion":1,"records":[]}"#)?;
        fs::rename(parent.join("next"), parent.join("records.json"))?;
        assert!(matches!(
            anchor.require_current(&alias, None, Some(&file)),
            Err(StoreError::Changed(_))
        ));
        Ok(())
    }

    #[test]
    fn refuses_implicit_path_replacement_before_first_store_capture() -> io::Result<()> {
        let temporary = tempfile::tempdir()?;
        let base = temporary.path().canonicalize()?;
        let cwd = base.join("cwd");
        let retired = base.join("retired");
        fs::create_dir(&cwd)?;
        let replacement = b"fixture that must not be read";
        let (path, directory) = locate_current_dir(&cwd, || {
            fs::rename(&cwd, &retired)?;
            fs::create_dir_all(cwd.join(".semctx/feedback"))?;
            fs::write(cwd.join(".semctx/feedback/records.json"), replacement)?;
            Ok(cwd.clone())
        })?;

        assert!(matches!(
            read_records(&path, Some(&directory)),
            Err(StoreError::Changed(_))
        ));
        assert_eq!(
            fs::read(cwd.join(".semctx/feedback/records.json"))?,
            replacement
        );
        Ok(())
    }

    #[test]
    fn a_static_unconfirmable_store_type_is_not_reported_as_identity_drift() -> io::Result<()> {
        let temporary = tempfile::tempdir()?;
        let root = temporary.path().canonicalize()?;
        fs::write(root.join(".semctx"), b"ordinary file")?;
        assert!(matches!(
            read_records(&root, None),
            Err(StoreError::Unsupported)
        ));
        Ok(())
    }

    #[test]
    fn only_syntactically_valid_non_scalar_json_is_held() {
        let path = Path::new("records.json");
        for value in [r#"{"note":"\uD800"}"#, r#"{"note":"\uDC00"}"#] {
            assert!(matches!(
                parse_store(value, path),
                Err(StoreError::Unsupported)
            ));
        }
        for value in [
            r#"{"note":"\uD80"}"#,
            r#"{"note":"\uD800"#,
            r#"{"note":"\uDZ00"}"#,
        ] {
            assert!(matches!(
                parse_store(value, path),
                Err(StoreError::Corrupted(_))
            ));
        }
    }
}

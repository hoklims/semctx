mod model;
#[cfg(windows)]
mod windows;

use std::ffi::OsString;
#[cfg(unix)]
use std::fs::File;
use std::io;
#[cfg(unix)]
use std::io::Read;
use std::path::Path;
use std::path::PathBuf;

#[cfg(unix)]
use rustix::fd::OwnedFd;
#[cfg(unix)]
use rustix::fs::{AtFlags, FileType, Mode, OFlags, Stat, fstat, openat, statat};
#[cfg(unix)]
use rustix::io::Errno;
use semctx_cli_args::parse_args;
use serde_json::{Value, json};

use super::{ObservedModel, change_inspect::change_id, parse_document};
#[cfg(unix)]
use crate::anchored_local_read::{open_nofollow_directory_chain, same_node, same_snapshot};
#[cfg(unix)]
use crate::context_artifacts::{replace_if, replace_if_with_cutoff};
use crate::{control_explain_cli::control_error, readiness};
use model::{Input, Patch, Refusal};
#[cfg(windows)]
use windows::update;

const CHANGES: &str = ".semctx/semantic/changes";
#[cfg(unix)]
const WORKING: &str = ".semctx/working";
const ACTIVE: &str = "active-change.sem";

pub(crate) fn run(args: &[OsString]) -> Option<i32> {
    let utf8 = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()?;
    let args = parse_args(&utf8);
    let ["change", "update", raw] = args.positionals() else {
        return None;
    };
    let as_json = args.flag_bool("json");
    let plain_output = cfg!(unix)
        && !args.flags().iter().any(|(name, _)| *name == "json")
        && !std::io::IsTerminal::is_terminal(&io::stdout());
    if (!as_json && !plain_output)
        || !args.duplicate_flags().is_empty()
        || args.flags().iter().any(|(key, _)| {
            !matches!(
                *key,
                "json"
                    | "root"
                    | "statement"
                    | "status"
                    | "serves"
                    | "preserves"
                    | "requires"
                    | "unknown"
                    | "resolve-unknown"
                    | "link"
                    | "tag"
                    | "provenance"
            )
        })
    {
        return None;
    }
    let id = change_id(raw)??;
    let root = match args.flag_string("root") {
        Some(root)
            if !root.is_empty()
                && !root.starts_with('-')
                && (!cfg!(windows) || Path::new(root).is_absolute()) =>
        {
            PathBuf::from(root)
        }
        None if args.flags().iter().all(|(name, _)| *name != "root") => {
            #[cfg(unix)]
            let root = std::env::current_dir().ok()?;
            #[cfg(windows)]
            let root = PathBuf::from(".");
            root
        }
        _ => return None,
    };
    if !readiness::ordinary_path(&root) {
        return None;
    }
    #[cfg(unix)]
    let root = semctx_index_publication::canonical_repository_path(&root).ok()?;
    #[cfg(unix)]
    let root = root.as_path();
    #[cfg(windows)]
    let anchor = semctx_index_write::FirstIndexWorkspace::from_root(&root).ok()?;
    #[cfg(windows)]
    let root = anchor.root_path();
    let list = |key| {
        args.flag_string(key)
            .into_iter()
            .flat_map(|value| value.split(','))
            .map(model::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .collect()
    };
    let patch = Patch {
        statement: args.flag_string("statement").map(str::to_owned),
        lifecycle: args.flag_string("status").map(str::to_owned),
        add_serves: list("serves"),
        add_preserves: list("preserves"),
        add_requires: list("requires"),
        add_unknowns: list("unknown"),
        resolve_unknowns: list("resolve-unknown"),
        add_links: list("link"),
        add_tags: list("tag"),
    };
    match update(root, &id, patch, "author", |publish| publish(), || ())? {
        Ok(report) => {
            if as_json {
                println!("{report:#}");
            } else {
                let Some(rendered) = super::change_inspect::render(&report["contract"]) else {
                    return Some(control_error(
                        "STORE_ERROR",
                        "cannot render updated change",
                        None,
                        1,
                    ));
                };
                println!("OK updated change {id}\n{rendered}");
            }
            Some(0)
        }
        Err(error) => Some(control_error(
            error.code,
            &error.message,
            error.details.as_ref(),
            1,
        )),
    }
}

#[cfg(any(
    feature = "unix-mcp-change-update-proof",
    feature = "windows-mcp-change-update-proof"
))]
const PATCH_LISTS: [&str; 7] = [
    "addServes",
    "addPreserves",
    "addRequires",
    "addUnknowns",
    "resolveUnknowns",
    "addLinks",
    "addTags",
];

#[cfg(any(
    feature = "unix-mcp-change-update-proof",
    feature = "windows-mcp-change-update-proof"
))]
pub(crate) fn valid_mcp_shape(arguments: &Value) -> bool {
    arguments["id"].as_str().is_some_and(|id| !id.is_empty())
        && arguments.get("statement").is_none_or(Value::is_string)
        && arguments.get("status").is_none_or(|value| {
            matches!(
                value.as_str(),
                Some("draft" | "active" | "partial" | "blocked" | "stale" | "superseded")
            )
        })
        && PATCH_LISTS.into_iter().all(|field| {
            arguments.get(field).is_none_or(|value| {
                value
                    .as_array()
                    .is_some_and(|items| items.iter().all(Value::is_string))
            })
        })
}

#[cfg(any(
    feature = "unix-mcp-change-update-proof",
    feature = "windows-mcp-change-update-proof"
))]
pub(crate) fn mcp_report(
    root: &Path,
    arguments: &Value,
    cutoff: impl FnOnce(&mut dyn FnMut() -> io::Result<()>) -> io::Result<()>,
) -> Option<Result<Value, &'static str>> {
    let id = change_id(arguments["id"].as_str()?)??;
    let list = |field| {
        arguments[field]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect()
    };
    let patch = Patch {
        statement: arguments["statement"].as_str().map(str::to_owned),
        lifecycle: arguments["status"].as_str().map(str::to_owned),
        add_serves: list("addServes"),
        add_preserves: list("addPreserves"),
        add_requires: list("addRequires"),
        add_unknowns: list("addUnknowns"),
        resolve_unknowns: list("resolveUnknowns"),
        add_links: list("addLinks"),
        add_tags: list("addTags"),
    };
    update(root, &id, patch, "agent", cutoff, || ()).map(|result| {
        result
            .map(|mut report| report["contract"].take())
            .map_err(|error| error.code)
    })
}

#[derive(Debug)]
struct Failure {
    code: &'static str,
    message: String,
    details: Option<Value>,
}

impl Failure {
    fn publication() -> Self {
        Self {
            code: "IO_ERROR",
            message: "change contract could not be published".to_owned(),
            details: None,
        }
    }

    fn from_model(error: Refusal) -> Option<Self> {
        let (message, details) = match error {
            Refusal::InvalidLifecycle(lifecycle) => (format!("--status must be a change lifecycle (draft|active|verified|partial|blocked|stale|superseded), got \"{lifecycle}\""), None),
            Refusal::MissingChange(id) => (format!("no change contract \"{id}\""), None),
            Refusal::VerifiedLifecycle => ("verified is proof-derived; use 'semctx change close' or use semctx_change_close after composed verification passes".into(), None),
            Refusal::UnknownProof(id) => (format!("cannot resolve unknown \"{id}\" without a proved_by relation to proved evidence"), Some(json!({"unknownId":id}))),
            Refusal::UnsupportedModel => return None,
        };
        Some(Self {
            code: "INVALID_TASK_INPUT",
            message,
            details,
        })
    }
}

fn prepare_update(
    observed: &ObservedModel,
    id: &str,
    patch: Patch,
    provenance: &str,
) -> Result<model::Prepared, Refusal> {
    model::prepare(Input {
        id,
        patch,
        provenance,
        change: observed.model.changes.get(id).cloned(),
        nodes: &observed.model.nodes,
    })
}

fn versioned_source<'a>(
    observed: &'a ObservedModel,
    id: &str,
    filename: &str,
) -> Option<Option<&'a str>> {
    let relative = format!("{CHANGES}/{filename}");
    if let Some((_, source)) = observed
        .inputs
        .versioned
        .iter()
        .find(|(file, _)| file == &relative)
    {
        let declarations = parse_document(&relative, source)?;
        let [(true, contract)] = declarations.as_slice() else {
            return None;
        };
        return (contract["id"] == id).then_some(Some(source.as_str()));
    }
    observed.inputs.versioned.is_empty().then_some(None)
}

#[cfg(unix)]
fn update(
    root: &Path,
    id: &str,
    patch: Patch,
    provenance: &str,
    cutoff: impl FnOnce(&mut dyn FnMut() -> io::Result<()>) -> io::Result<()>,
    after_versioned: impl FnOnce(),
) -> Option<Result<Value, Failure>> {
    let observed = ObservedModel::read(root).ok()?;
    let prepared = match prepare_update(&observed, id, patch, provenance) {
        Ok(prepared) => prepared,
        Err(error) => return Some(Err(Failure::from_model(error)?)),
    };
    let filename = format!("{id}.sem");
    let path = root.join(CHANGES);
    let anchor = open_nofollow_directory_chain(&path).ok()?;
    let directory = anchor.last()?;
    let workspace = &anchor[..anchor.len().checked_sub(2)?];
    let existing = ordinary_entry(directory, &filename).ok()?;
    if versioned_source(&observed, id, &filename)?.is_some() != existing.is_some() {
        return None;
    }
    if !observed.still_matches(root) {
        return None;
    }
    if replace_if_with_cutoff(
        directory,
        &path,
        &filename,
        prepared.source.as_bytes(),
        || {
            current_directory(&path, &anchor)?;
            current_entry(directory, &filename, existing.as_ref())
        },
        cutoff,
    )
    .is_err()
    {
        return Some(Err(Failure::publication()));
    }

    after_versioned();
    Some(
        update_active(root, workspace, id, &prepared.source)
            .map(|()| json!({"updated":id,"contract":prepared.contract})),
    )
}

#[cfg(unix)]
fn update_active(
    root: &Path,
    workspace: &[OwnedFd],
    id: &str,
    source: &str,
) -> Result<(), Failure> {
    current_directory(&root.join(".semctx"), workspace).map_err(|_| Failure::publication())?;
    let path = root.join(WORKING);
    let anchor = match open_nofollow_directory_chain(&path) {
        Ok(anchor) => anchor,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err(Failure::publication()),
    };
    let directory = anchor.last().ok_or_else(Failure::publication)?;
    let named = match statat(directory, ACTIVE, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(named) => named,
        Err(Errno::NOENT) => return Ok(()),
        Err(_) => return Err(Failure::publication()),
    };
    match FileType::from_raw_mode(named.st_mode) {
        FileType::RegularFile if named.st_nlink == 1 => (),
        FileType::Symlink => {
            return Err(Failure {
                code: "CONFIG_INVALID",
                message: "semantic model symlinks are unsupported".to_owned(),
                details: Some(json!({"path":path.join(ACTIVE)})),
            });
        }
        FileType::RegularFile => return Err(Failure::publication()),
        _ => {
            return Err(Failure {
                code: "CONFIG_INVALID",
                message: "semantic model entry must be a file".to_owned(),
                details: Some(json!({"path":path.join(ACTIVE),"expected":"file"})),
            });
        }
    }
    let descriptor = openat(
        directory,
        ACTIVE,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
        Mode::empty(),
    )
    .map_err(|_| Failure::publication())?;
    let status = fstat(&descriptor).map_err(|_| Failure::publication())?;
    if !same_snapshot(&named, &status) {
        return Err(Failure::publication());
    }
    let mut file = File::from(descriptor);
    let mut text = String::new();
    (&mut file)
        .take(1024 * 1024 + 1)
        .read_to_string(&mut text)
        .map_err(|_| Failure::publication())?;
    if text.len() > 1024 * 1024 {
        return Err(Failure::publication());
    }
    let declarations =
        parse_document("working/active-change.sem", &text).ok_or_else(Failure::publication)?;
    let [(true, pointer)] = declarations.as_slice() else {
        return Err(Failure::publication());
    };
    if pointer["id"] != id {
        return Ok(());
    }
    replace_if(directory, &path, ACTIVE, source.as_bytes(), || {
        current_directory(&root.join(".semctx"), workspace)?;
        current_directory(&path, &anchor)?;
        current_entry(directory, ACTIVE, Some(&named))
    })
    .map_err(|_| Failure::publication())
}

#[cfg(unix)]
fn ordinary_entry(directory: &OwnedFd, name: &str) -> io::Result<Option<Stat>> {
    match statat(directory, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(stat)
            if FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile
                && stat.st_nlink == 1 =>
        {
            Ok(Some(stat))
        }
        Err(Errno::NOENT) => Ok(None),
        _ => Err(io::Error::other("expected an ordinary change contract")),
    }
}

#[cfg(unix)]
fn current_entry(directory: &OwnedFd, name: &str, expected: Option<&Stat>) -> io::Result<()> {
    let current = ordinary_entry(directory, name)?;
    match (expected, current) {
        (Some(expected), Some(current)) if same_node(expected, &current) => Ok(()),
        (None, None) => Ok(()),
        _ => Err(io::Error::other(
            "change publication entry identity changed",
        )),
    }
}

#[cfg(unix)]
fn current_directory(path: &Path, expected: &[OwnedFd]) -> io::Result<()> {
    let current = open_nofollow_directory_chain(path)?;
    if current.len() == expected.len()
        && expected.iter().zip(&current).all(|(left, right)| {
            fstat(left)
                .and_then(|left| fstat(right).map(|right| same_node(&left, &right)))
                .unwrap_or(false)
        })
    {
        return Ok(());
    }
    Err(io::Error::other(
        "change publication directory identity changed",
    ))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn cancellation_cutoff_preserves_or_completes_both_files() {
        for cancelled_before in [true, false] {
            let temporary = tempfile::tempdir().unwrap();
            let root = temporary.path().canonicalize().unwrap();
            let contract = root.join(CHANGES).join("change.account.sem");
            let pointer = root.join(WORKING).join(ACTIVE);
            let original = "change change.account\n  statement: Initial statement\n  status: active\n  provenance: agent\n";
            for path in [&contract, &pointer] {
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, original).unwrap();
            }
            let cancelled = std::cell::Cell::new(cancelled_before);
            let projected = std::cell::Cell::new(false);
            let result = update(
                &root,
                "change.account",
                Patch {
                    statement: Some("New statement".to_owned()),
                    ..Patch::default()
                },
                "agent",
                |publish| {
                    assert_eq!(fs::read_to_string(&contract).unwrap(), original);
                    assert_eq!(fs::read_to_string(&pointer).unwrap(), original);
                    assert_eq!(fs::read_dir(root.join(CHANGES)).unwrap().count(), 2);
                    if cancelled.get() {
                        return Err(io::Error::from(io::ErrorKind::Interrupted));
                    }
                    publish()?;
                    cancelled.set(true);
                    assert_ne!(fs::read_to_string(&contract).unwrap(), original);
                    assert_eq!(fs::read_to_string(&pointer).unwrap(), original);
                    Ok(())
                },
                || {
                    assert!(cancelled.get());
                    projected.set(true);
                },
            )
            .expect("admitted ordinary change");
            assert_eq!(projected.get(), !cancelled_before);
            assert_eq!(result.is_err(), cancelled_before);
            let surviving = fs::read_to_string(contract).unwrap();
            assert_eq!(fs::read_to_string(pointer).unwrap(), surviving);
            assert_eq!(surviving == original, cancelled_before);
            assert_eq!(fs::read_dir(root.join(CHANGES)).unwrap().count(), 1);
            assert_eq!(fs::read_dir(root.join(WORKING)).unwrap().count(), 1);
        }
    }

    #[test]
    fn versioned_publication_precedes_active_pointer_reread() {
        for (scenario, receipt) in [
            ("other", include_str!("change_update/fixtures/other.json")),
            (
                "disappear",
                include_str!("change_update/fixtures/disappear.json"),
            ),
            (
                "invalid",
                include_str!("change_update/fixtures/invalid.json"),
            ),
        ] {
            let temporary = tempfile::tempdir().unwrap();
            let root = temporary.path().canonicalize().unwrap();
            let contract = root.join(CHANGES).join("change.account.sem");
            let pointer = root.join(WORKING).join(ACTIVE);
            let original = "change change.account\n  statement: Initial statement\n  status: active\n  provenance: agent\n";
            for path in [&contract, &pointer] {
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, original).unwrap();
            }
            let result = update(&root, "change.account", Patch {
                statement: Some("New statement".to_owned()), ..Patch::default()
            }, "author", |publish| publish(), || {
                assert_ne!(fs::read_to_string(&contract).unwrap(), original);
                match scenario {
                    "other" => fs::write(&pointer, "change change.other\n  statement: New active selection\n  status: active\n  provenance: author\n").unwrap(),
                    "disappear" => fs::remove_file(&pointer).unwrap(),
                    "invalid" => {
                        fs::remove_file(&pointer).unwrap();
                        fs::create_dir(&pointer).unwrap();
                    }
                    _ => unreachable!(),
                }
            }).expect("admitted ordinary change");
            let (exit, stdout, stderr) = match result {
                Ok(report) => (0, format!("{report:#}\n"), String::new()),
                Err(error) => {
                    let stdout = error
                        .details
                        .map_or(String::new(), |details| format!("{details:#}\n"));
                    (
                        1,
                        stdout.replace(root.to_str().unwrap(), "<ROOT>"),
                        format!("ERROR [{}] {}\n", error.code, error.message),
                    )
                }
            };
            let pointer = if pointer.is_dir() {
                Some("directory".to_owned())
            } else {
                fs::read_to_string(pointer).ok()
            };
            let leftovers = [CHANGES, WORKING]
                .iter()
                .flat_map(|path| fs::read_dir(root.join(path)).unwrap())
                .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
                .filter(|name| name != "change.account.sem" && name != ACTIVE)
                .collect::<Vec<_>>();
            let actual = json!({"exit":exit,"stdout":stdout,"stderr":stderr,
                "contract":fs::read_to_string(contract).unwrap(),"pointer":pointer,"leftovers":leftovers});
            assert_eq!(
                actual,
                serde_json::from_str::<Value>(receipt).unwrap(),
                "{scenario}"
            );
        }
    }
}

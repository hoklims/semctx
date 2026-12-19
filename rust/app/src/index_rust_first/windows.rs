use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, Prefix};

use semctx_cli_args::{FlagValue, parse_args};
use semctx_index_write::FirstIndexWorkspace;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
};

pub(crate) fn run(args: &[OsString]) -> Option<i32> {
    let utf8 = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()?;
    let parsed = parse_args(&utf8);
    if !parsed
        .flags()
        .iter()
        .any(|(name, _)| *name == "rust-index-preview")
    {
        #[cfg(all(
            target_arch = "x86_64",
            feature = "windows-rust-ordinary-status-preview"
        ))]
        if let Some(result) = ordinary_recorded_status(&parsed) {
            return Some(result);
        }
        #[cfg(all(
            target_arch = "x86_64",
            feature = "windows-rust-ordinary-first-record-preview"
        ))]
        return ordinary_first_record(&parsed);
        #[cfg(not(all(
            target_arch = "x86_64",
            feature = "windows-rust-ordinary-first-record-preview"
        )))]
        return None;
    }
    let record = parsed.positionals() == ["index"] && parsed.flag_bool("record");
    let valid_flags = parsed.flags().iter().all(|(name, value)| match *name {
        "json" | "rust-index-preview" => *value == FlagValue::Present,
        "record" => record && *value == FlagValue::Present,
        "root" => value
            .as_str()
            .is_some_and(|root| !root.is_empty() && !root.starts_with('-')),
        _ => false,
    });
    if (parsed.positionals() != ["status"] && !record)
        || !parsed.duplicate_flags().is_empty()
        || !parsed.flag_bool("json")
        || !valid_flags
    {
        if record {
            eprintln!(
                "semctx: expected index --json --rust-index-preview --record [--root <path>]"
            );
        } else {
            eprintln!("semctx: expected status --json --rust-index-preview [--root <path>]");
        }
        return Some(2);
    }
    let root = Path::new(parsed.flag_string("root").unwrap_or("."));
    let Some(version) = crate::index_v2_shared::tool_version() else {
        let command = if record { "index" } else { "status" };
        eprintln!("semctx: Rust {command} preview: missing app services version");
        return Some(1);
    };
    if record {
        return Some(
            match semctx_rust_markdown_observe::index_first_record(root, &version) {
                Ok(payload) => {
                    println!("{payload:#}");
                    if payload["verification"]["report"]["verdict"] == "BLOCK" {
                        3
                    } else {
                        0
                    }
                }
                Err(error) => {
                    eprintln!("semctx: Rust index preview: {error}");
                    1
                }
            },
        );
    }
    Some(match anchored_status(root, &version) {
        Ok(code) => code,
        Err(error) => {
            eprintln!("semctx: Rust status preview: {error}");
            1
        }
    })
}

#[cfg(all(
    target_arch = "x86_64",
    feature = "windows-rust-ordinary-first-record-preview"
))]
fn ordinary_first_record(parsed: &semctx_cli_args::ParsedArgs<'_>) -> Option<i32> {
    use crate::index_record::Outcome;
    use semctx_rust_markdown_observe::FirstRecordOutcome;

    if parsed.positionals() != ["index"]
        || !parsed.flag_bool("record")
        || !parsed.duplicate_flags().is_empty()
        || !parsed.flags().iter().all(|(name, value)| match *name {
            "record" | "json" => *value == FlagValue::Present,
            "root" => value
                .as_str()
                .is_some_and(|root| !root.is_empty() && !root.starts_with('-')),
            _ => false,
        })
    {
        return None;
    }
    let root = Path::new(parsed.flag_string("root").unwrap_or("."));
    let anchor = FirstIndexWorkspace::from_root(root).ok()?;
    let inputs = RetainedRustInputs::open(anchor.root_path()).ok()?;
    let version = crate::index_v2_shared::tool_version()?;
    #[cfg(feature = "windows-rust-ordinary-repeat-record-preview")]
    let repeated = ordinary_repeat(&anchor, &inputs, &version);
    #[cfg(not(feature = "windows-rust-ordinary-repeat-record-preview"))]
    let repeated = None;
    let result = if let Some(repeated) = repeated {
        repeated
    } else {
        semctx_rust_markdown_observe::try_windows_first_record(
            anchor,
            &inputs.config_bytes,
            |anchor| inputs.check_config(anchor),
            |path| inputs.read_source(path),
            &version,
        )?
    };
    Some(match result {
        Ok(FirstRecordOutcome::Recorded {
            payload,
            destination,
        }) => Outcome::Recorded {
            payload,
            destination,
            json: parsed.flag_bool("json"),
        }
        .write(),
        Ok(FirstRecordOutcome::IndexPublishedWithoutEvidence(error)) => {
            Outcome::Rebuilt(error.to_string()).write()
        }
        Err(error) => {
            eprintln!("semctx: Rust index preview: {error}");
            1
        }
    })
}

#[cfg(all(
    target_arch = "x86_64",
    feature = "windows-rust-ordinary-repeat-record-preview"
))]
fn ordinary_repeat(
    anchor: &FirstIndexWorkspace,
    inputs: &RetainedRustInputs,
    version: &str,
) -> Option<Result<semctx_rust_markdown_observe::FirstRecordOutcome, Box<dyn std::error::Error>>> {
    use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_WRITE;

    let root = anchor.root_path();
    let database = root.join(".semctx").join("semctx.db");
    match database.symlink_metadata() {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return None,
        Err(error) => return Some(Err(error.into())),
        Ok(_) => {}
    }
    let open = |path: &Path| {
        OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
    };
    let held = match open(&database) {
        Ok(file) => file,
        Err(error) => return Some(Err(error.into())),
    };
    let expected = match repeat_file_stamp(&held) {
        Ok(stamp) => stamp.identity,
        Err(error) => return Some(Err(error.into())),
    };
    semctx_rust_markdown_observe::try_windows_repeat_same_head(
        anchor,
        &inputs.config_bytes,
        || inputs.check_config(anchor),
        |path| inputs.read_source(path),
        |path| {
            let current_file = open(path)?;
            let current = repeat_file_stamp(&current_file)?;
            if path.file_name() == database.file_name() {
                if current.identity != expected {
                    return Err(io::Error::other(
                        "Rust index identity changed during replacement",
                    ));
                }
                check_repeat_database_header(&current_file)?;
            }
            Ok(current)
        },
        version,
        crate::index_v2_shared::canonical_recorded_time,
    )
}

#[cfg(all(
    target_arch = "x86_64",
    feature = "windows-rust-ordinary-repeat-record-preview"
))]
fn check_repeat_database_header(file: &File) -> io::Result<()> {
    use std::os::windows::fs::FileExt;

    let mut header = [0; 20];
    if file.seek_read(&mut header, 0)? != header.len()
        || &header[..16] != b"SQLite format 3\0"
        || header[18..] != [1, 1]
    {
        return Err(io::Error::other(
            "Rust index is not rollback-journal checkpointed",
        ));
    }
    Ok(())
}

#[cfg(all(
    target_arch = "x86_64",
    feature = "windows-rust-ordinary-repeat-record-preview"
))]
#[derive(PartialEq, Eq)]
struct RepeatFileStamp {
    identity: (u64, [u8; 16]),
    length: u64,
    modified: u64,
}

#[cfg(all(
    target_arch = "x86_64",
    feature = "windows-rust-ordinary-repeat-record-preview"
))]
fn repeat_file_stamp(file: &File) -> io::Result<RepeatFileStamp> {
    use std::{mem::size_of, os::windows::io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ID_INFO, FILE_STANDARD_INFO, FileIdInfo, FileStandardInfo,
        GetFileInformationByHandleEx,
    };

    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::other(
            "expected ordinary Rust index or journal file",
        ));
    }
    let mut standard = FILE_STANDARD_INFO::default();
    let mut id = FILE_ID_INFO::default();
    if unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle(),
            FileStandardInfo,
            std::ptr::from_mut(&mut standard).cast(),
            size_of::<FILE_STANDARD_INFO>() as u32,
        )
    } == 0
        || unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle(),
                FileIdInfo,
                std::ptr::from_mut(&mut id).cast(),
                size_of::<FILE_ID_INFO>() as u32,
            )
        } == 0
    {
        return Err(io::Error::last_os_error());
    }
    if standard.NumberOfLinks != 1 {
        return Err(io::Error::other(
            "expected a single-link Rust index or journal file",
        ));
    }
    Ok(RepeatFileStamp {
        identity: (id.VolumeSerialNumber, id.FileId.Identifier),
        length: metadata.file_size(),
        modified: metadata.last_write_time(),
    })
}

#[cfg(all(
    target_arch = "x86_64",
    feature = "windows-rust-ordinary-first-record-preview"
))]
struct RetainedRustInputs {
    root: std::path::PathBuf,
    config: HeldRegular,
    config_bytes: Vec<u8>,
    sources: std::cell::RefCell<std::collections::BTreeMap<String, (HeldRegular, String)>>,
}

#[cfg(all(
    target_arch = "x86_64",
    feature = "windows-rust-ordinary-first-record-preview"
))]
use crate::anchored_local_read::windows::HeldRegular;

#[cfg(all(
    target_arch = "x86_64",
    feature = "windows-rust-ordinary-first-record-preview"
))]
impl RetainedRustInputs {
    fn open(root: &Path) -> io::Result<Self> {
        let config_error = |error| {
            io::Error::other(format!(
                "unsupported retained Rust configuration: {error:?}"
            ))
        };
        let config = HeldRegular::open(root, &[".semctx"], "config.json").map_err(config_error)?;
        let config_bytes = config.read_bytes(1024 * 1024).map_err(config_error)?;
        Ok(Self {
            root: root.to_path_buf(),
            config,
            config_bytes,
            sources: Default::default(),
        })
    }

    fn check_config(&self, anchor: &FirstIndexWorkspace) -> io::Result<()> {
        self.config
            .revalidate(anchor.root_path(), &[".semctx"], "config.json")
            .map_err(|error| io::Error::other(format!("Rust configuration changed: {error:?}")))?;
        if !self.has_empty_semantic_inputs(anchor)? {
            return Err(io::Error::other("expected absent Rust semantic inputs"));
        }
        Ok(())
    }

    fn has_empty_semantic_inputs(&self, anchor: &FirstIndexWorkspace) -> io::Result<bool> {
        for name in ["semantic", "working"] {
            match std::fs::symlink_metadata(anchor.root_path().join(".semctx").join(name)) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => (),
                Err(error) => return Err(error),
                Ok(_) => return Ok(false),
            }
        }
        Ok(true)
    }

    fn read_source(&self, relative: &str) -> io::Result<String> {
        let mut components = relative.split('/').collect::<Vec<_>>();
        let name = components
            .pop()
            .ok_or_else(|| io::Error::other("missing source path"))?;
        let source_error = |error| {
            io::Error::other(format!(
                "unsupported retained Rust source {relative}: {error:?}"
            ))
        };
        let mut sources = self.sources.borrow_mut();
        if let Some((held, contents)) = sources.get(relative) {
            held.revalidate(&self.root, &components, name)
                .map_err(source_error)?;
            return Ok(contents.clone());
        }
        let held = HeldRegular::open(&self.root, &components, name).map_err(source_error)?;
        let bytes = held.read_bytes(1024 * 1024).map_err(source_error)?;
        let contents = String::from_utf8(bytes).map_err(io::Error::other)?;
        sources.insert(relative.to_owned(), (held, contents.clone()));
        Ok(contents)
    }
}

#[cfg(all(
    target_arch = "x86_64",
    feature = "windows-rust-ordinary-status-preview"
))]
fn ordinary_recorded_status(parsed: &semctx_cli_args::ParsedArgs<'_>) -> Option<i32> {
    if parsed.positionals() != ["status"]
        || !parsed.flag_bool("json")
        || !parsed.duplicate_flags().is_empty()
        || !parsed.flags().iter().all(|(name, value)| match *name {
            "json" => *value == FlagValue::Present,
            "root" => value
                .as_str()
                .is_some_and(|root| !root.is_empty() && !root.starts_with('-')),
            _ => false,
        })
    {
        return None;
    }
    let root = Path::new(parsed.flag_string("root").unwrap_or("."));
    let workspace = status_workspace(root).ok()?;
    let inputs = RetainedRustInputs::open(workspace.root_path()).ok()?;
    if !semctx_rust_markdown_observe::supports_windows_ordinary_config(
        workspace.root_path(),
        &inputs.config_bytes,
    ) {
        return None;
    }
    let empty_semantic_inputs = inputs.has_empty_semantic_inputs(&workspace);
    if matches!(empty_semantic_inputs, Ok(false)) {
        return None;
    }
    let baseline_metadata = std::fs::symlink_metadata(
        workspace
            .root_path()
            .join(".semctx")
            .join("verification-state.json"),
    );
    if baseline_metadata
        .as_ref()
        .is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
    {
        return None;
    }
    let result = baseline_metadata
        .and(empty_semantic_inputs)
        .and_then(|_| recorded_status(&workspace, &inputs));
    Some(match result {
        Ok(code) => code,
        Err(error) => {
            eprintln!("semctx: Rust status preview: {error}");
            1
        }
    })
}

#[cfg(all(
    target_arch = "x86_64",
    feature = "windows-rust-ordinary-status-preview"
))]
fn recorded_status(
    workspace: &FirstIndexWorkspace,
    inputs: &RetainedRustInputs,
) -> io::Result<i32> {
    let _baseline = HeldRegular::open(
        workspace.root_path(),
        &[".semctx"],
        "verification-state.json",
    )
    .map_err(|error| io::Error::other(format!("verification state unavailable: {error:?}")))?;
    inputs.check_config(workspace)?;
    let version = crate::index_v2_shared::tool_version()
        .ok_or_else(|| io::Error::other("missing app services version"))?;
    status_in_workspace(workspace, &version)
}

fn anchored_status(root: &Path, version: &str) -> io::Result<i32> {
    status_in_workspace(&status_workspace(root)?, version)
}

fn status_workspace(root: &Path) -> io::Result<FirstIndexWorkspace> {
    if root != Path::new(".")
        && (!root.is_absolute()
            || !matches!(root.components().next(), Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_))))
    {
        return Err(io::Error::other("status requires an ordinary local path"));
    }
    FirstIndexWorkspace::from_root(root)
}

fn status_in_workspace(workspace: &FirstIndexWorkspace, version: &str) -> io::Result<i32> {
    let _database = open_database(workspace.root_path())?;
    Ok(super::status(workspace.root_path(), version, true))
}

fn open_database(root: &Path) -> io::Result<File> {
    let database = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(root.join(".semctx/semctx.db"))?;
    let metadata = database.metadata()?;
    if !metadata.is_file() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::other(
            "expected an ordinary retained SQLite index",
        ));
    }
    Ok(database)
}

#[cfg(all(
    test,
    target_arch = "x86_64",
    feature = "windows-rust-ordinary-first-record-preview"
))]
mod tests {
    use super::*;
    use std::{cell::Cell, fs, process::Command};
    use windows_sys::Win32::Storage::FileSystem::{DELETE, FILE_SHARE_DELETE, FILE_SHARE_WRITE};

    #[test]
    fn ordinary_first_record_retains_config_and_sources_at_both_publications()
    -> Result<(), Box<dyn std::error::Error>> {
        let temp = tempfile::tempdir_in(std::env::current_dir()?)?;
        let root = temp.path().join("fixture");
        let workspace = root.join(".semctx");
        fs::create_dir_all(&workspace)?;
        fs::create_dir(root.join("src"))?;
        fs::write(root.join(".gitignore"), ".semctx/\n")?;
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"ledger\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
        )?;
        fs::write(root.join("src/lib.rs"), "pub fn amount() -> u64 { 1 }\n")?;
        let config_path = workspace.join("config.json");
        let mut config: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../packages/core/src/config-defaults-v1.json"
        ))?;
        config["version"] = serde_json::json!(2);
        config["selectionMode"] = serde_json::json!("globs-v1");
        config["languages"] = serde_json::json!({"rust": "on"});
        config["include"] = serde_json::json!(["src/**/*.rs"]);
        config["exclude"] = serde_json::json!(["**/target/**"]);
        fs::write(&config_path, config.to_string())?;
        for arguments in [
            &["init", "-q"][..],
            &["config", "core.autocrlf", "false"],
            &["add", "-f", ".gitignore", "Cargo.toml", "src/lib.rs"],
            &[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.test",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "maintenance.auto=false",
                "commit",
                "-qm",
                "Rust",
            ],
        ] {
            let output = Command::new("git")
                .current_dir(&root)
                .args(arguments)
                .output()?;
            assert!(output.status.success(), "{output:?}");
        }
        let anchor = FirstIndexWorkspace::from_root(&root)?;
        let inputs = RetainedRustInputs::open(anchor.root_path())?;
        let sqlite_stage = Cell::new(false);
        let state_stage = Cell::new(false);
        let check = |anchor: &FirstIndexWorkspace| -> io::Result<()> {
            inputs.check_config(anchor)?;
            for entry in fs::read_dir(&workspace)? {
                let name = entry?.file_name();
                let name = name.to_string_lossy();
                for (prefix, seen) in [
                    (".python-index-", &sqlite_stage),
                    (".verification-state-", &state_stage),
                ] {
                    if !seen.get() && name.starts_with(prefix) {
                        seen.set(true);
                        for path in [&config_path, &root.join("src/lib.rs")] {
                            let sharing = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
                            let write = OpenOptions::new()
                                .write(true)
                                .share_mode(sharing)
                                .open(path)
                                .unwrap_err();
                            let delete = OpenOptions::new()
                                .access_mode(DELETE)
                                .share_mode(sharing)
                                .open(path)
                                .unwrap_err();
                            assert_eq!(write.raw_os_error(), Some(32));
                            assert_eq!(delete.raw_os_error(), Some(32));
                        }
                    }
                }
            }
            Ok(())
        };
        let observed = semctx_rust_markdown_observe::try_windows_first_record(
            anchor,
            &inputs.config_bytes,
            check,
            |path| inputs.read_source(path),
            "semctx-test",
        )
        .ok_or("did not select Windows Rust fixture")??;
        match observed {
            semctx_rust_markdown_observe::FirstRecordOutcome::Recorded { payload, .. } => {
                assert_eq!(payload["verification"]["report"]["verdict"], "PASS");
            }
            semctx_rust_markdown_observe::FirstRecordOutcome::IndexPublishedWithoutEvidence(
                error,
            ) => {
                return Err(error);
            }
        }
        assert!(sqlite_stage.get() && state_stage.get());
        assert_eq!(fs::read(config_path)?, inputs.config_bytes);

        #[cfg(feature = "windows-rust-ordinary-repeat-record-preview")]
        {
            let database = workspace.join("semctx.db");
            let state = workspace.join("verification-state.json");
            let incumbent = fs::read(&state)?;
            fs::remove_file(&state)?;
            let previous_database = fs::read(&database)?;
            let previous_identity = repeat_file_stamp(&File::open(&database)?)?.identity;
            let journal_observations = Cell::new(0);
            let anchor = FirstIndexWorkspace::from_root(&root)?;
            let result = semctx_rust_markdown_observe::try_windows_repeat_same_head(
                &anchor,
                &inputs.config_bytes,
                || inputs.check_config(&anchor),
                |path| inputs.read_source(path),
                |path| {
                    let file = OpenOptions::new()
                        .read(true)
                        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                        .open(path)?;
                    let stamp = repeat_file_stamp(&file)?;
                    if path.file_name().and_then(|name| name.to_str()) == Some("semctx.db-journal")
                    {
                        journal_observations.set(journal_observations.get() + 1);
                        if journal_observations.get() == 2 {
                            let mut baseline = OpenOptions::new()
                                .write(true)
                                .create_new(true)
                                .open(&state)?;
                            std::io::Write::write_all(&mut baseline, &incumbent)?;
                        }
                    }
                    Ok(stamp)
                },
                "semctx-test",
                crate::index_v2_shared::canonical_recorded_time,
            )
            .ok_or("did not select Windows missing-v3 repeat fixture")?;
            let Err(error) = result else {
                panic!("late verification state did not abort SQLite replacement");
            };
            assert_eq!(journal_observations.get(), 2);
            assert!(
                error
                    .to_string()
                    .contains("unsupported verification baseline scope"),
                "{error}"
            );
            assert_eq!(fs::read(&state)?, incumbent);
            assert_eq!(fs::read(&database)?, previous_database);
            assert_eq!(
                repeat_file_stamp(&File::open(&database)?)?.identity,
                previous_identity
            );
            assert!(!workspace.join("semctx.db-journal").exists());
        }
        Ok(())
    }
}

#[cfg(unix)]
use crate::anchored_local_read::{RetainedInput, open_nofollow_directory_chain};
#[cfg(unix)]
use rustix::fs::{AtFlags, FileType, Mode, OFlags, fstat, openat, statat};
use semctx_cli_args::parse_args;
use semctx_index_publication::{
    PublicationInput, observe_clean_status, prepare_plane_a, prepare_publication,
};
use semctx_index_write::{FirstIndexWorkspace, IndexSnapshot, SCHEMA_VERSION};
use semctx_legacy_ts_observe::observation::{Request, observe};
use semctx_sql_index::PreparedIndex;
use semctx_verification_state_native::capture_clean_git_state;
use serde_json::{Value, json};
use std::error::Error;
use std::ffi::OsString;
use std::fs;
use std::path::Path;
#[cfg(unix)]
use std::{
    fs::File,
    io::Read,
    os::fd::AsFd,
    path::{Component, PathBuf},
};

use super::index_read::tool_version;

#[cfg(all(unix, feature = "legacy-typescript-dirty-worktree-preview"))]
#[path = "index_typescript_first_dirty.rs"]
mod dirty;

#[cfg(all(
    windows,
    target_arch = "x86_64",
    feature = "legacy-typescript-windows-ordinary-first-record-preview"
))]
mod ordinary_windows;

#[cfg(all(
    windows,
    target_arch = "x86_64",
    feature = "typescript-v8-windows-flat-test-record-preview"
))]
pub(crate) mod flat_windows;

#[cfg(all(unix, feature = "typescript-python-ordinary-first-record-preview"))]
mod mixed_python;

#[cfg(any(
    all(
        feature = "typescript-v8-linux-x64-flat-record-preview",
        target_os = "linux",
        target_arch = "x86_64"
    ),
    any(
        all(
            target_os = "linux",
            target_arch = "aarch64",
            feature = "typescript-v8-overlay-shadow-witness"
        ),
        all(
            target_os = "macos",
            any(target_arch = "aarch64", target_arch = "x86_64"),
            feature = "typescript-v8-darwin-closed-claimless-record-preview"
        )
    )
))]
pub(crate) mod exact_v8;

#[cfg(any(
    all(
        feature = "typescript-v8-linux-x64-flat-test-record-preview",
        target_os = "linux",
        target_arch = "x86_64"
    ),
    all(
        feature = "typescript-v8-linux-arm64-flat-test-record-preview",
        target_os = "linux",
        target_arch = "aarch64",
        target_env = "gnu"
    ),
    all(
        feature = "typescript-v8-darwin-flat-test-record-preview",
        target_os = "macos",
        target_arch = "aarch64"
    ),
    all(
        windows,
        target_arch = "x86_64",
        feature = "typescript-v8-windows-flat-test-record-preview"
    )
))]
mod flat_test_documents;

const ROOT_ADR_CLAIMS: &str = "direct-types-and-root-adr";

#[cfg(unix)]
#[derive(Clone, Copy, PartialEq, Eq)]
enum UnixPublication {
    Explicit,
    Ordinary,
    SingleMigration,
}

#[cfg(unix)]
#[derive(Clone, Copy)]
enum GuardedTypeScriptProfile {
    DirectTypes,
    RootAdr,
    SingleMigration,
}

#[cfg(unix)]
impl GuardedTypeScriptProfile {
    fn request(self, at: &str) -> Request<'_> {
        match self {
            Self::DirectTypes | Self::RootAdr => Request::OrdinaryFirstRecordAt(at),
            Self::SingleMigration => Request::OrdinaryFirstMigrationAt(at),
        }
    }

    fn retain_sources(
        self,
        root: &Path,
        at: &str,
        digest: [u8; 32],
    ) -> Result<semctx_legacy_ts_observe::observation::LocalSourceFence, Box<dyn Error>> {
        use semctx_legacy_ts_observe::observation::{
            retain_local_sources, retain_migration_sources,
        };
        match self {
            Self::DirectTypes | Self::RootAdr => retain_local_sources(root, at, digest),
            Self::SingleMigration => retain_migration_sources(root, at, digest),
        }
    }

    fn decode_rows(
        self,
        rows: semctx_index_write::IndexRows,
        graph_hash: &str,
    ) -> Result<Value, Box<dyn Error>> {
        match self {
            Self::RootAdr => decode_root_adr_rows(rows, graph_hash),
            Self::DirectTypes | Self::SingleMigration => decode_record_rows(rows, graph_hash),
        }
    }
}

#[cfg(unix)]
struct GuardedTypeScriptDatabase {
    profile: Option<GuardedTypeScriptProfile>,
    input: GuardedDatabaseInput,
}

#[cfg(unix)]
mod retained_database;

#[cfg(unix)]
const DIRECT_TYPES_DATABASE: retained_database::DatabaseDiagnostics =
    retained_database::DatabaseDiagnostics {
        not_ordinary: "expected an ordinary TypeScript SQLite database",
        replaced: "published TypeScript SQLite replaced",
    };

#[cfg(unix)]
enum GuardedDatabaseInput {
    Bounded(RetainedInput),
    Retained(retained_database::Database),
}

#[cfg(unix)]
impl GuardedDatabaseInput {
    fn matches_named(&self, parent: std::os::fd::BorrowedFd<'_>) -> Result<bool, Box<dyn Error>> {
        match self {
            Self::Bounded(input) => Ok(input.matches(RetainedInput::open(
                parent,
                std::ffi::OsStr::new("semctx.db"),
            )?)?),
            Self::Retained(input) => Ok(input.matches_named(parent)?),
        }
    }

    fn opened_file(&self) -> &File {
        match self {
            Self::Bounded(input) => input.opened_file(),
            Self::Retained(input) => &input.file,
        }
    }
}

#[cfg(unix)]
struct PublicationFence<'a> {
    profile: Option<GuardedTypeScriptProfile>,
    published: &'a mut Option<GuardedTypeScriptDatabase>,
}

const TIMESTAMP: &[time::format_description::BorrowedFormatItem<'static>] = time::macros::format_description!(
    "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]Z"
);

pub(crate) fn run(args: &[OsString]) -> Option<i32> {
    let utf8 = args
        .iter()
        .map(|arg| arg.to_str())
        .collect::<Option<Vec<_>>>()?;
    let parsed = parse_args(&utf8);
    #[cfg(all(
        feature = "typescript-v8-darwin-flat-test-repeat-preview",
        target_os = "macos",
        target_arch = "aarch64"
    ))]
    if parsed.flag_bool(exact_v8::FLAT_TEST_REPEAT_FLAG) {
        return Some(exact_v8::run_flat_test_repeat(&parsed));
    }

    #[cfg(all(
        feature = "typescript-v8-overlay-shadow-witness",
        target_os = "linux",
        target_arch = "aarch64"
    ))]
    if parsed.flag_bool("legacy-typescript-v8-record-preview") {
        return Some(exact_v8::run(&parsed));
    }
    #[cfg(any(
        all(
            target_os = "linux",
            target_arch = "aarch64",
            feature = "typescript-v8-dependency-free-record-preview"
        ),
        all(
            target_os = "macos",
            any(target_arch = "aarch64", target_arch = "x86_64"),
            feature = "typescript-v8-darwin-closed-claimless-record-preview"
        )
    ))]
    if parsed.flag_bool(exact_v8::CLOSED_CLAIMLESS_FLAG) {
        return Some(exact_v8::run_closed_claimless(&parsed));
    }
    #[cfg(any(
        all(
            target_os = "linux",
            target_arch = "aarch64",
            feature = "typescript-v8-dependency-free-record-preview"
        ),
        all(
            target_os = "macos",
            any(target_arch = "aarch64", target_arch = "x86_64"),
            feature = "typescript-v8-darwin-closed-claimless-record-preview"
        )
    ))]
    if parsed.flag_bool(exact_v8::CLOSED_DIRECT_TYPES_FLAG) {
        return Some(exact_v8::run_closed_direct_types(&parsed));
    }
    #[cfg(all(
        target_os = "macos",
        target_arch = "aarch64",
        feature = "typescript-v8-darwin-closed-claimless-record-preview"
    ))]
    if parsed.flag_bool(exact_v8::INSTALLED_ZOD_FLAG) {
        return Some(exact_v8::run_installed_zod(&parsed));
    }
    #[cfg(any(
        all(
            feature = "typescript-v8-linux-x64-flat-test-record-preview",
            target_os = "linux",
            target_arch = "x86_64"
        ),
        all(
            feature = "typescript-v8-linux-arm64-flat-test-record-preview",
            target_os = "linux",
            target_arch = "aarch64",
            target_env = "gnu"
        ),
        all(
            target_os = "macos",
            target_arch = "aarch64",
            feature = "typescript-v8-darwin-flat-test-record-preview"
        )
    ))]
    if parsed.flag_bool(exact_v8::FLAT_TEST_COVERAGE_FLAG) {
        return Some(exact_v8::run_flat_test_coverage(&parsed));
    }
    #[cfg(all(
        target_os = "macos",
        target_arch = "aarch64",
        feature = "typescript-v8-darwin-flat-record-preview"
    ))]
    if parsed.flag_bool(exact_v8::FLAT_WORKSPACE_FLAG) {
        return Some(exact_v8::run_flat_workspace(&parsed));
    }
    #[cfg(all(
        feature = "typescript-v8-linux-x64-flat-record-preview",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    if parsed.flag_bool(exact_v8::FLAT_WORKSPACE_FLAG) {
        return Some(exact_v8::run_flat_linux_x64(&parsed));
    }
    #[cfg(all(
        feature = "typescript-v8-dependency-free-record-preview",
        target_os = "linux",
        target_arch = "aarch64"
    ))]
    if let Some(code) = exact_v8::run_ordinary(&parsed) {
        return Some(code);
    }
    #[cfg(all(unix, feature = "legacy-typescript-dirty-worktree-preview"))]
    if parsed.flag_bool("legacy-typescript-dirty-preview") {
        return Some(dirty::run(&parsed));
    }

    if parsed.positionals() != ["index"] {
        return None;
    }
    #[cfg(all(
        windows,
        target_arch = "x86_64",
        feature = "typescript-v8-windows-flat-test-record-preview"
    ))]
    if parsed
        .flags()
        .iter()
        .any(|(name, _)| *name == flat_windows::FLAG)
    {
        return Some(ordinary_windows::run_flat(&parsed));
    }
    let explicit = parsed.flag_bool("legacy-typescript-index-preview");
    #[cfg(all(
        windows,
        target_arch = "x86_64",
        feature = "legacy-typescript-windows-ordinary-first-record-preview"
    ))]
    if !explicit {
        return ordinary_windows::run(&parsed);
    }
    let ordinary = cfg!(all(
        unix,
        feature = "legacy-typescript-ordinary-record-preview"
    )) && !explicit
        && parsed.flags().iter().all(|(name, value)| match *name {
            "record" | "json" => *value == semctx_cli_args::FlagValue::Present,
            "root" => true,
            _ => false,
        });
    if !explicit && !ordinary {
        return v8_ordinary_candidate(&parsed, None);
    }
    let record = cfg!(any(
        unix,
        all(
            windows,
            feature = "legacy-typescript-windows-verify-preview"
        )
    )) && (ordinary || parsed.flag_bool("legacy-typescript-record-preview"))
        && parsed.flag_bool("record");
    let valid_options = (ordinary || parsed.flag_bool("json"))
        && parsed.duplicate_flags().is_empty()
        && parsed.flags().iter().all(|(name, value)| match *name {
            "json" | "root" | "legacy-typescript-index-preview" => true,
            "record" | "legacy-typescript-record-preview" => {
                record && *value == semctx_cli_args::FlagValue::Present
            }
            _ => false,
        });
    if !valid_options {
        return explicit.then(|| refuse("requires a plain first index with --json"));
    }
    let requested_root = if parsed.flags().iter().any(|(name, _)| *name == "root") {
        let root = parsed
            .flag_string("root")
            .filter(|root| !root.is_empty() && !root.starts_with('-'));
        let Some(root) = root else {
            return explicit.then(|| refuse("invalid root"));
        };
        Some(Path::new(root))
    } else {
        None
    };
    #[cfg(windows)]
    let configuration = match semctx_legacy_ts_observe::WindowsStatusRoot::open(
        requested_root.unwrap_or_else(|| Path::new(".")),
    ) {
        Ok(root) if !root.has_database() => root,
        _ => {
            return Some(refuse(
                "requires an ordinary initialized workspace with absent database",
            ));
        }
    };
    let anchor = requested_root.map_or_else(
        FirstIndexWorkspace::from_current_dir,
        FirstIndexWorkspace::from_root,
    );
    let Ok(anchor) = anchor else {
        return explicit.then(|| refuse("requires an ordinary initialized workspace"));
    };
    #[cfg(all(unix, feature = "typescript-python-ordinary-first-record-preview"))]
    if ordinary && record && mixed_python::first_candidate(&anchor) {
        return Some(
            match mixed_python::record(&anchor, parsed.flag_bool("json")) {
                Ok(outcome) => outcome.write(),
                Err(error) => refuse(&error.to_string()),
            },
        );
    }
    #[cfg(unix)]
    let publication = if !ordinary {
        UnixPublication::Explicit
    } else if semctx_legacy_ts_observe::observation::matches_ordinary_record(anchor.root_path()) {
        UnixPublication::Ordinary
    } else if record
        && layout(anchor.root_path(), None, false, false).is_ok()
        && semctx_legacy_ts_observe::observation::matches_ordinary_migration_record(
            anchor.root_path(),
        )
    {
        UnixPublication::SingleMigration
    } else {
        return v8_ordinary_candidate(&parsed, Some(&anchor));
    };
    let json = parsed.flag_bool("json");
    let default_base = if record || json {
        String::new()
    } else {
        let Some(base) = super::index_record::default_branch_base(anchor.root_path()) else {
            return Some(refuse("unsupported default branch reference"));
        };
        base
    };
    #[cfg(unix)]
    let result = publish(
        &anchor,
        anchor.root_path(),
        requested_root,
        record,
        publication,
    );
    #[cfg(windows)]
    let result = publish(
        &anchor,
        configuration.path(),
        record,
        #[cfg(all(
            windows,
            target_arch = "x86_64",
            feature = "legacy-typescript-windows-ordinary-first-record-preview"
        ))]
        None,
    );
    match result {
        Ok(PublicationOutcome::Indexed(payload)) => Some(
            super::index_record::Outcome::Indexed {
                payload,
                json,
                stale_baseline: false,
                default_base,
            }
            .write(),
        ),
        #[cfg(any(
            unix,
            all(windows, feature = "legacy-typescript-windows-verify-preview")
        ))]
        Ok(PublicationOutcome::Recorded(payload)) => Some(
            super::index_record::Outcome::Recorded {
                payload,
                destination: anchor.root_path().join(".semctx/verification-state.json"),
                json,
            }
            .write(),
        ),
        #[cfg(any(
            unix,
            all(windows, feature = "legacy-typescript-windows-verify-preview")
        ))]
        Ok(PublicationOutcome::Rebuilt(message)) => {
            Some(super::index_record::Outcome::Rebuilt(message).write())
        }
        #[cfg(unix)]
        Ok(PublicationOutcome::TruncatedConfig(details)) => {
            eprintln!("ERROR [CONFIG_INVALID] config.json is not valid JSON");
            println!("{details}");
            Some(1)
        }
        Err(error) => Some(refuse(&error.to_string())),
    }
}

fn v8_ordinary_candidate(
    args: &semctx_cli_args::ParsedArgs<'_>,
    retained_anchor: Option<&FirstIndexWorkspace>,
) -> Option<i32> {
    #[cfg(any(
        all(
            target_os = "macos",
            any(
                all(
                    any(target_arch = "aarch64", target_arch = "x86_64"),
                    feature = "typescript-v8-darwin-closed-ordinary-record-preview"
                ),
                all(
                    target_arch = "aarch64",
                    feature = "typescript-v8-darwin-flat-record-preview"
                )
            )
        ),
        all(
            feature = "typescript-v8-linux-x64-flat-test-ordinary-record-preview",
            target_os = "linux",
            target_arch = "x86_64",
            target_env = "gnu"
        ),
        all(
            feature = "typescript-v8-linux-arm64-flat-test-ordinary-record-preview",
            target_os = "linux",
            target_arch = "aarch64",
            target_env = "gnu"
        )
    ))]
    {
        let json = args.flag_bool("json");
        if !exact_v8::ordinary_record(args)
            || (!json
                && !cfg!(any(
                    all(
                        target_os = "macos",
                        target_arch = "aarch64",
                        feature = "typescript-v8-darwin-flat-test-ordinary-record-preview"
                    ),
                    all(
                        feature = "typescript-v8-linux-x64-flat-test-ordinary-record-preview",
                        target_os = "linux",
                        target_arch = "x86_64",
                        target_env = "gnu"
                    ),
                    all(
                        feature = "typescript-v8-linux-arm64-flat-test-ordinary-record-preview",
                        target_os = "linux",
                        target_arch = "aarch64",
                        target_env = "gnu"
                    )
                )))
        {
            return None;
        }
        let owned_anchor;
        let anchor = if let Some(anchor) = retained_anchor {
            anchor
        } else {
            owned_anchor = args
                .flag_string("root")
                .map_or_else(FirstIndexWorkspace::from_current_dir, |root| {
                    FirstIndexWorkspace::from_root(Path::new(root))
                })
                .ok()?;
            &owned_anchor
        };
        #[cfg(all(
            feature = "typescript-v8-linux-x64-flat-test-ordinary-record-preview",
            target_os = "linux",
            target_arch = "x86_64",
            target_env = "gnu"
        ))]
        return exact_v8::run_flat_test_linux_x64_ordinary(anchor, json);
        #[cfg(all(
            feature = "typescript-v8-linux-arm64-flat-test-ordinary-record-preview",
            target_os = "linux",
            target_arch = "aarch64",
            target_env = "gnu"
        ))]
        return exact_v8::run_flat_test_linux_arm64_ordinary(anchor, json);
        #[cfg(all(
            target_os = "macos",
            feature = "typescript-v8-darwin-closed-ordinary-record-preview"
        ))]
        if json && let Some(result) = exact_v8::run_closed_ordinary(anchor) {
            return Some(result);
        }
        #[cfg(all(
            target_os = "macos",
            target_arch = "aarch64",
            feature = "typescript-v8-darwin-flat-test-ordinary-record-preview"
        ))]
        if let Some(result) = exact_v8::run_flat_test_ordinary(anchor, json) {
            return Some(result);
        }
        #[cfg(all(
            target_os = "macos",
            target_arch = "aarch64",
            feature = "typescript-v8-darwin-flat-record-preview"
        ))]
        return json.then(|| exact_v8::run_flat_ordinary(anchor)).flatten();
        #[cfg(all(
            target_os = "macos",
            not(all(
                target_arch = "aarch64",
                feature = "typescript-v8-darwin-flat-record-preview"
            ))
        ))]
        return None;
    }
    #[cfg(not(any(
        all(
            target_os = "macos",
            any(
                all(
                    any(target_arch = "aarch64", target_arch = "x86_64"),
                    feature = "typescript-v8-darwin-closed-ordinary-record-preview"
                ),
                all(
                    target_arch = "aarch64",
                    feature = "typescript-v8-darwin-flat-record-preview"
                )
            )
        ),
        all(
            feature = "typescript-v8-linux-x64-flat-test-ordinary-record-preview",
            target_os = "linux",
            target_arch = "x86_64",
            target_env = "gnu"
        ),
        all(
            feature = "typescript-v8-linux-arm64-flat-test-ordinary-record-preview",
            target_os = "linux",
            target_arch = "aarch64",
            target_env = "gnu"
        )
    )))]
    {
        let _ = (args, retained_anchor);
        None
    }
}

fn refuse(message: &str) -> i32 {
    eprintln!("semctx: [LEGACY_TYPESCRIPT_INDEX_PREVIEW_REFUSED] {message}");
    1
}

enum PublicationOutcome {
    Indexed(Value),
    #[cfg(any(
        unix,
        all(windows, feature = "legacy-typescript-windows-verify-preview")
    ))]
    Recorded(Value),
    #[cfg(any(
        unix,
        all(windows, feature = "legacy-typescript-windows-verify-preview")
    ))]
    Rebuilt(String),
    #[cfg(unix)]
    TruncatedConfig(String),
}

fn layout(
    root: &Path,
    staging: Option<&Path>,
    indexed: bool,
    replacing: bool,
) -> Result<(), Box<dyn Error>> {
    let workspace = root.join(".semctx");
    if !fs::symlink_metadata(&workspace)?.is_dir() {
        return Err("unsupported workspace".into());
    }
    let mut config = false;
    let mut database = false;
    let mut baseline = false;
    for entry in fs::read_dir(workspace)? {
        let entry = entry?;
        if staging.is_some_and(|path| path.file_name() == Some(&entry.file_name())) {
            continue;
        }
        let name = entry.file_name();
        if entry.file_type()?.is_file() && name == "config.json" {
            config = true;
        } else if indexed && entry.file_type()?.is_file() && name == "semctx.db" {
            database = true;
        } else if replacing && entry.file_type()?.is_file() && name == "verification-state.json" {
            baseline = true;
        } else if replacing && entry.file_type()?.is_dir() && name == "context-packs" {
            continue;
        } else if indexed {
            return Err(
                "recording requires .semctx/config.json and its checkpointed database alone".into(),
            );
        } else {
            return Err("first index requires .semctx/config.json alone".into());
        }
    }
    if !config {
        return Err("missing config.json".into());
    }
    if indexed && !database {
        return Err("missing semctx.db".into());
    }
    if replacing && !baseline {
        return Err("missing prior verification state".into());
    }
    Ok(())
}

#[cfg(unix)]
struct RecordedIndexReplacement {
    prior: semctx_verification_state_native::PriorBaseline,
    generation: semctx_index_write::IndexGeneration,
    verified: super::index_typescript_status::VerifiedIndex,
    database: std::os::fd::OwnedFd,
}

#[cfg(unix)]
impl RecordedIndexReplacement {
    fn capture(
        anchor: &FirstIndexWorkspace,
        root: &Path,
        ordinary: bool,
    ) -> Result<Self, Box<dyn Error>> {
        use super::index_typescript_status::{ReadProfile, assess_replacement};
        layout(root, None, true, true)?;
        let database = openat(
            anchor.current_workspace()?,
            "semctx.db",
            OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOFOLLOW,
            Mode::empty(),
        )?;
        if FileType::from_raw_mode(fstat(&database)?.st_mode) != FileType::RegularFile {
            return Err("the prior TypeScript index must be an ordinary file".into());
        }
        let prior = semctx_verification_state_native::capture_baseline(root)?;
        let generation =
            semctx_index_write::capture_index_generation(&root.join(".semctx/semctx.db"))?;
        let profile = if ordinary {
            ReadProfile::Ordinary
        } else {
            ReadProfile::Explicit
        };
        let verified = assess_replacement(root, &prior, &generation, profile)?;
        let replacement = Self {
            prior,
            generation,
            verified,
            database,
        };
        replacement.revalidate(anchor, root)?;
        Ok(replacement)
    }

    fn revalidate(&self, anchor: &FirstIndexWorkspace, root: &Path) -> Result<(), Box<dyn Error>> {
        self.verified.revalidate_replacement_inputs(root)?;
        self.prior.revalidate(root)?;
        self.revalidate_database(anchor)
    }

    fn revalidate_database(&self, anchor: &FirstIndexWorkspace) -> Result<(), Box<dyn Error>> {
        let current = statat(
            anchor.current_workspace()?,
            "semctx.db",
            AtFlags::SYMLINK_NOFOLLOW,
        )?;
        let database = fstat(&self.database)?;
        if (current.st_dev, current.st_ino) != (database.st_dev, database.st_ino) {
            return Err("the prior TypeScript index changed before replacement".into());
        }
        Ok(())
    }
}

#[cfg(unix)]
fn is_single_opening_brace(anchor: &FirstIndexWorkspace) -> Result<bool, Box<dyn Error>> {
    let file = openat(
        anchor.current_workspace()?,
        "config.json",
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC | OFlags::NOFOLLOW,
        Mode::empty(),
    )?;
    let file = File::from(file);
    if !file.metadata()?.is_file() {
        return Err("unsupported config.json".into());
    }
    let mut bytes = Vec::new();
    file.take(2).read_to_end(&mut bytes)?;
    Ok(bytes == b"{")
}

fn observe_rows(root: &Path, request: Request<'_>) -> Result<(Value, [u8; 32]), Box<dyn Error>> {
    let observation = observe(root, request)?;
    Ok((
        serde_json::from_str(&observation.json)?,
        observation.source_digest,
    ))
}

#[cfg(unix)]
fn diagnostic_config_path(root: &Path) -> PathBuf {
    let mut path = PathBuf::new();
    for component in root.join(".semctx/config.json").components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir if path.file_name().is_some_and(|last| last != "..") => {
                path.pop();
            }
            Component::ParentDir if path.has_root() => {}
            _ => path.push(component.as_os_str()),
        }
    }
    path
}

fn publish(
    anchor: &FirstIndexWorkspace,
    root: &Path,
    #[cfg(unix)] requested_root: Option<&Path>,
    _record: bool,
    #[cfg(unix)] publication: UnixPublication,
    #[cfg(all(
        windows,
        target_arch = "x86_64",
        feature = "legacy-typescript-windows-ordinary-first-record-preview"
    ))]
    retained: Option<&ordinary_windows::Inputs>,
) -> Result<PublicationOutcome, Box<dyn Error>> {
    #[cfg(unix)]
    let ordinary = publication != UnixPublication::Explicit;
    #[cfg(unix)]
    let replacement = if publication != UnixPublication::SingleMigration
        && _record
        && root
            .join(".semctx/verification-state.json")
            .symlink_metadata()
            .is_ok()
    {
        Some(RecordedIndexReplacement::capture(anchor, root, ordinary)?)
    } else {
        layout(root, None, false, false)?;
        None
    };
    #[cfg(windows)]
    layout(root, None, false, false)?;
    #[cfg(unix)]
    if is_single_opening_brace(anchor)? {
        let config_path = diagnostic_config_path(requested_root.unwrap_or(root));
        let details = json!({
            "path": config_path.to_str().ok_or("unsupported config path")?,
            "cause": "SyntaxError: JSON Parse error: Expected '}'"
        });
        return Ok(PublicationOutcome::TruncatedConfig(
            serde_json::to_string_pretty(&details)?,
        ));
    }
    let before = capture_clean_git(root)?;
    let head = observe_clean_status(&before.1).map_err(|error| format!("{error:?}"))?;
    let at = time::OffsetDateTime::now_utc().format(TIMESTAMP)?;
    #[cfg(unix)]
    let request = if publication == UnixPublication::SingleMigration {
        Request::OrdinaryFirstMigrationAt(&at)
    } else if ordinary && _record && replacement.is_none() {
        Request::OrdinaryFirstRecordAt(&at)
    } else if ordinary {
        Request::OrdinaryPublicationAt(&at)
    } else {
        Request::PublicationAt(&at)
    };
    #[cfg(windows)]
    let request = Request::PublicationAt(&at);
    #[cfg(all(
        windows,
        target_arch = "x86_64",
        feature = "legacy-typescript-windows-ordinary-first-record-preview"
    ))]
    let observed = match retained {
        Some(inputs) => inputs.observe(root, &at)?,
        None => observe_rows(root, request)?,
    };
    #[cfg(not(all(
        windows,
        target_arch = "x86_64",
        feature = "legacy-typescript-windows-ordinary-first-record-preview"
    )))]
    let observed = observe_rows(root, request)?;
    #[cfg(unix)]
    let guarded_profile = if publication == UnixPublication::SingleMigration {
        verify_migration_profile(root, &observed.0)?;
        Some(GuardedTypeScriptProfile::SingleMigration)
    } else if observed.0["claimVerdict"] == ROOT_ADR_CLAIMS {
        Some(GuardedTypeScriptProfile::RootAdr)
    } else if ordinary
        && _record
        && replacement.is_none()
        && observed.0["claimVerdict"] == "direct-types"
    {
        Some(GuardedTypeScriptProfile::DirectTypes)
    } else {
        None
    };
    #[cfg(unix)]
    if let Some(replacement) = &replacement {
        let prior: Value = serde_json::from_slice(replacement.prior.bytes())?;
        let prior_time = prior["recordedAt"]
            .as_str()
            .ok_or("prior capture time is missing")?;
        if observed.0["claimVerdict"] != "direct-types" || at.as_str() <= prior_time {
            return Err(
                "requires fresh directly exported TypeScript contracts for replacement".into(),
            );
        }
    }
    #[cfg(all(
        windows,
        target_arch = "x86_64",
        feature = "typescript-v8-windows-flat-test-record-preview"
    ))]
    if let Some(inputs) = retained {
        inputs.require_flat_head(head)?;
    }
    let publication = PublicationObservation::from(&observed.0);
    #[cfg(all(
        windows,
        target_arch = "x86_64",
        feature = "legacy-typescript-windows-ordinary-first-record-preview"
    ))]
    let publication = if retained.is_some() {
        PublicationObservation::windows_first_record(&observed.0)
    } else {
        publication
    };
    let version = tool_version().ok_or("missing tool version")?;
    let prepared = prepare(root, publication, &at, &version, head, &before.1, &[])?;
    let report = super::index_record::index_payload(&prepared, json!(1))?;
    let mut rows = prepared.rows.clone();
    rows["metadata"] = serde_json::to_value(&prepared.metadata)?;
    let snapshot: IndexSnapshot = serde_json::from_value(rows)?;
    #[cfg(unix)]
    let mut guarded_database = None;
    #[cfg(unix)]
    if let Some(replacement) = &replacement {
        layout(root, None, true, true)?;
        anchor.replace_existing_if(&replacement.generation, &snapshot, || {
            if capture_clean_git(root)? != before
                || semctx_legacy_ts_observe::observation::source_digest(root, &at)? != observed.1
            {
                return Err("TypeScript analysis inputs changed before replacement".into());
            }
            replacement.revalidate(anchor, root)
        })?;
    } else {
        publish_first(
            anchor,
            root,
            &snapshot,
            &before,
            &observed,
            &at,
            PublicationFence {
                profile: guarded_profile,
                published: &mut guarded_database,
            },
        )?;
    }
    #[cfg(windows)]
    publish_first(
        anchor,
        root,
        &snapshot,
        &before,
        &observed,
        &at,
        #[cfg(all(
            windows,
            target_arch = "x86_64",
            feature = "legacy-typescript-windows-ordinary-first-record-preview"
        ))]
        retained,
    )?;

    #[cfg(any(
        unix,
        all(windows, feature = "legacy-typescript-windows-verify-preview")
    ))]
    if _record {
        let result = (|| {
            #[cfg(unix)]
            if let Some(GuardedTypeScriptDatabase {
                input: GuardedDatabaseInput::Retained(input),
                ..
            }) = guarded_database.as_mut()
            {
                input.keep_published(anchor.current_workspace()?)?;
            }
            record(
                #[cfg(unix)]
                anchor,
                #[cfg(unix)]
                replacement.as_ref(),
                &snapshot,
                root,
                &before,
                RecordedInputs {
                    at: &at,
                    source: observed.1,
                    #[cfg(unix)]
                    guarded_database: guarded_database.as_ref(),
                    #[cfg(unix)]
                    overlay_inputs: None,
                },
                report,
                #[cfg(all(
                    windows,
                    target_arch = "x86_64",
                    feature = "legacy-typescript-windows-ordinary-first-record-preview"
                ))]
                retained,
            )
        })();
        return Ok(match result {
            Ok(payload) => PublicationOutcome::Recorded(payload),
            Err(error) => PublicationOutcome::Rebuilt(error.to_string()),
        });
    }
    Ok(PublicationOutcome::Indexed(report))
}

fn publish_first(
    anchor: &FirstIndexWorkspace,
    root: &Path,
    snapshot: &IndexSnapshot,
    before: &(Value, Vec<u8>),
    observed: &(Value, [u8; 32]),
    at: &str,
    #[cfg(unix)] fence: PublicationFence<'_>,
    #[cfg(all(
        windows,
        target_arch = "x86_64",
        feature = "legacy-typescript-windows-ordinary-first-record-preview"
    ))]
    retained: Option<&ordinary_windows::Inputs>,
) -> Result<(), Box<dyn Error>> {
    anchor.publish_first_if(snapshot, |staging| {
        #[cfg(unix)]
        let request = fence
            .profile
            .map_or(Request::PublicationAt(at), |profile| profile.request(at));
        #[cfg(windows)]
        let request = Request::PublicationAt(at);
        if capture_clean_git(root)? != *before {
            return Err("TypeScript analysis inputs changed before first publication".into());
        }
        #[cfg(all(
            windows,
            target_arch = "x86_64",
            feature = "legacy-typescript-windows-ordinary-first-record-preview"
        ))]
        let matches = match retained {
            Some(inputs) => inputs.matches_observation(root, at, observed)?,
            None => observe_rows(root, request)? == *observed,
        };
        #[cfg(unix)]
        let matches = if matches!(fence.profile, Some(GuardedTypeScriptProfile::DirectTypes)) {
            true
        } else {
            observe_rows(root, request)? == *observed
        };
        #[cfg(all(
            windows,
            not(all(
                target_arch = "x86_64",
                feature = "legacy-typescript-windows-ordinary-first-record-preview"
            ))
        ))]
        let matches = observe_rows(root, request)? == *observed;
        if !matches {
            return Err("TypeScript analysis inputs changed before first publication".into());
        }
        #[cfg(all(
            windows,
            target_arch = "x86_64",
            feature = "legacy-typescript-windows-ordinary-first-record-preview"
        ))]
        if let Some(inputs) = retained {
            inputs.revalidate(root)?;
        }
        #[cfg(unix)]
        if let Some(profile) = fence.profile {
            let sources = profile
                .retain_sources(root, at, observed.1)
                .map_err(|error| {
                    if matches!(profile, GuardedTypeScriptProfile::DirectTypes)
                        && error.is::<semctx_legacy_ts_observe::observation::SourceDigestMismatch>()
                    {
                        "TypeScript analysis inputs changed before first publication".into()
                    } else {
                        error
                    }
                })?;
            let chain = open_nofollow_directory_chain(staging)?;
            let directory = chain
                .last()
                .ok_or("missing anchored TypeScript index stage")?;
            let name = std::ffi::OsStr::new("semctx.db");
            let database = if matches!(profile, GuardedTypeScriptProfile::DirectTypes) {
                GuardedDatabaseInput::Retained(retained_database::Database::open(
                    directory.as_fd(),
                    DIRECT_TYPES_DATABASE,
                )?)
            } else {
                GuardedDatabaseInput::Bounded(RetainedInput::open(directory.as_fd(), name)?)
            };
            let metadata = record_metadata(snapshot);
            let graph_hash = observed.0["repositoryGraphHash"]
                .as_str()
                .ok_or("missing guarded TypeScript graph binding")?;
            let raw = read_guarded_stage(staging, database.opened_file(), &metadata)?;
            profile.decode_rows(raw, graph_hash)?;
            sources.revalidate(root)?;
            layout(root, Some(staging), false, false)?;
            anchor.current_workspace()?;
            let current = match &database {
                GuardedDatabaseInput::Retained(input) => input.matches_staged(directory.as_fd())?,
                GuardedDatabaseInput::Bounded(_) => database.matches_named(directory.as_fd())?,
            };
            if !current {
                return Err("staged TypeScript SQLite changed before publication".into());
            }
            *fence.published = Some(GuardedTypeScriptDatabase {
                profile: Some(profile),
                input: database,
            });
        }
        layout(root, Some(staging), false, false)
    })
}

#[cfg(unix)]
fn read_guarded_stage(
    staging: &Path,
    database: &File,
    metadata: &std::collections::BTreeMap<String, String>,
) -> Result<semctx_index_write::IndexRows, Box<dyn Error>> {
    let (persisted, raw) =
        semctx_index_snapshot::read_immutable_staged_index(staging, database, |connection| {
            let extra: bool = connection.query_row(
                "SELECT EXISTS(SELECT 1 FROM task_frames) OR EXISTS(SELECT 1 FROM context_packs)",
                [],
                |row| row.get(0),
            )?;
            if extra {
                return Err("staged TypeScript SQLite contains unexpected workspace rows".into());
            }
            semctx_index_write::read_checkpointed_generation(connection)
        })?;
    if &persisted != metadata {
        return Err("staged TypeScript metadata differs from the analyzed generation".into());
    }
    Ok(raw)
}

#[cfg(any(
    unix,
    all(windows, feature = "legacy-typescript-windows-verify-preview")
))]
struct RecordedInputs<'a> {
    at: &'a str,
    source: [u8; 32],
    #[cfg(unix)]
    guarded_database: Option<&'a GuardedTypeScriptDatabase>,
    #[cfg(unix)]
    overlay_inputs: Option<OverlayRecordInputs<'a>>,
}

#[cfg(unix)]
struct OverlayRecordInputs<'a> {
    config: &'a Value,
    revalidate_local: &'a dyn Fn() -> Result<(), Box<dyn Error>>,
}

#[cfg(any(
    unix,
    all(windows, feature = "legacy-typescript-windows-verify-preview")
))]
fn record(
    #[cfg(unix)] workspace: &FirstIndexWorkspace,
    #[cfg(unix)] replacement: Option<&RecordedIndexReplacement>,
    snapshot: &IndexSnapshot,
    root: &Path,
    before: &(Value, Vec<u8>),
    captured: RecordedInputs<'_>,
    mut report: Value,
    #[cfg(all(
        windows,
        target_arch = "x86_64",
        feature = "legacy-typescript-windows-ordinary-first-record-preview"
    ))]
    retained: Option<&ordinary_windows::Inputs>,
) -> Result<Value, Box<dyn Error>> {
    #[cfg(windows)]
    use semctx_legacy_ts_observe::WindowsStatusRoot;
    use semctx_legacy_ts_observe::observation::{source_digest, verified_config};
    let at = captured.at;
    let source = captured.source;
    #[cfg(unix)]
    let guarded_database = captured.guarded_database;
    #[cfg(unix)]
    let overlay_inputs = captured.overlay_inputs.as_ref();

    #[cfg(unix)]
    workspace.current_workspace()?;

    let git = capture_clean_git(root)?;
    if &git != before {
        return Err("the rebuilt index inputs changed during recovery verification".into());
    }
    #[cfg(windows)]
    let anchor = WindowsStatusRoot::open(root)?;
    #[cfg(windows)]
    if !anchor.has_database() {
        return Err("the rebuilt index is no longer available".into());
    }
    #[cfg(windows)]
    let root = anchor.path();
    #[cfg(unix)]
    {
        layout(root, None, true, replacement.is_some())?;
        if let Some(replacement) = replacement {
            replacement.revalidate_database(workspace)?;
        }
    }
    #[cfg(windows)]
    layout(root, None, true, false)?;
    #[cfg(unix)]
    let checked_sources = || -> Result<Option<semctx_legacy_ts_observe::observation::LocalSourceFence>, Box<dyn Error>> {
        if let Some(overlay) = overlay_inputs {
            (overlay.revalidate_local)()?;
            return Ok(None);
        }
        if guarded_database
            .is_some_and(|database| matches!(database.profile, Some(GuardedTypeScriptProfile::SingleMigration)))
        {
            return GuardedTypeScriptProfile::SingleMigration.retain_sources(root, at, source).map(Some);
        }
        if source_digest(root, at)? != source {
            return Err("the rebuilt index inputs changed during recovery verification".into());
        }
        Ok(None)
    };
    #[cfg(unix)]
    checked_sources()?;
    #[cfg(windows)]
    let windows_sources_match = || -> Result<bool, Box<dyn Error>> {
        #[cfg(all(
            target_arch = "x86_64",
            feature = "typescript-v8-windows-flat-test-record-preview"
        ))]
        if let Some(inputs) = retained
            && let Some(matches) = inputs.matches_flat_digest(source)?
        {
            return Ok(matches);
        }
        Ok(source_digest(root, at)? == source)
    };
    #[cfg(windows)]
    if !windows_sources_match()? {
        return Err("the rebuilt index inputs changed during recovery verification".into());
    }
    let metadata = record_metadata(snapshot);
    let graph_hash = report["freshnessSeal"]["repositoryGraphHash"]
        .as_str()
        .ok_or("missing rebuilt graph binding")?
        .to_owned();
    #[cfg(unix)]
    let require_guarded_database =
        |database: &GuardedTypeScriptDatabase| -> Result<(), Box<dyn Error>> {
            if !database
                .input
                .matches_named(workspace.current_workspace()?)?
            {
                return Err(match database.profile {
                    Some(GuardedTypeScriptProfile::DirectTypes) => {
                        "TypeScript SQLite changed before direct-type verification publication"
                    }
                    Some(GuardedTypeScriptProfile::RootAdr) => {
                        "TypeScript SQLite changed before root ADR verification publication"
                    }
                    Some(GuardedTypeScriptProfile::SingleMigration) => {
                        "TypeScript and SQL SQLite changed before verification publication"
                    }
                    None => "V8 TypeScript SQLite changed before verification publication",
                }
                .into());
            }
            Ok(())
        };
    let read_rows = || {
        #[cfg(unix)]
        if replacement.is_some() || guarded_database.is_some() {
            if let Some(database) = guarded_database {
                require_guarded_database(database)?;
            }
            let (persisted, raw) = semctx_index_snapshot::read_immutable_checkpointed_index(
                root,
                semctx_index_write::read_checkpointed_generation,
            )?;
            if persisted != metadata {
                return Err(
                    "the rebuilt index metadata differs from the published generation".into(),
                );
            }
            if let Some(database) = guarded_database {
                let rows = match database.profile {
                    Some(profile) => profile.decode_rows(raw, &graph_hash)?,
                    None => decode_record_rows(raw, &graph_hash)?,
                };
                require_guarded_database(database)?;
                return Ok(rows);
            }
            return decode_record_rows(raw, &graph_hash);
        }
        persisted_record_rows(root, &metadata, &graph_hash)
    };
    let rows = read_rows()?;
    let config = || -> Result<Value, Box<dyn Error>> {
        #[cfg(unix)]
        if let Some(overlay) = overlay_inputs {
            return Ok(overlay.config.clone());
        }
        #[cfg(all(
            windows,
            target_arch = "x86_64",
            feature = "typescript-v8-windows-flat-test-record-preview"
        ))]
        if let Some(inputs) = retained
            && let Some(config) = inputs.flat_configuration()?
        {
            return Ok(config.clone());
        }
        verified_config(root)
    };
    let config = config()?;
    let verification = semctx_verify_diff::compute_legacy_diff(&[], &rows, &config, &[])?.report;
    if !matches!(
        verification["verdict"].as_str(),
        Some("PASS" | "WARN" | "BLOCK")
    ) {
        return Err("invalid verification verdict".into());
    }
    let input = json!({
        "before": before.0, "after": git.0,
        "analyzedSourceHash": git.0["analyzedSourceHash"],
        "verdict": verification["verdict"], "recordedAt": at,
    });
    report["verification"] = json!({ "recorded": true, "report": verification });
    let check_unretained_config = || -> Result<(), Box<dyn Error>> {
        #[cfg(unix)]
        if overlay_inputs.is_some() {
            return Ok(());
        }
        if verified_config(root)? != config {
            return Err("the analyzed index changed during recovery verification".into());
        }
        Ok(())
    };
    let validate_publication = |staging: Option<&Path>| {
        let validate = || -> Result<(), Box<dyn Error>> {
            if capture_clean_git(root)? != git {
                return Err("the rebuilt index inputs changed during recovery verification".into());
            }
            #[cfg(unix)]
            let guarded_sources = match checked_sources()? {
                Some(sources) => Some(sources),
                None => guarded_database
                    .and_then(|database| database.profile)
                    .map(|profile| profile.retain_sources(root, at, source))
                    .transpose()?,
            };
            #[cfg(windows)]
            if !windows_sources_match()? {
                return Err("the rebuilt index inputs changed during recovery verification".into());
            }
            if let Some(staging) = staging {
                layout(root, Some(staging), true, false)?;
            } else {
                check_unretained_config()?;
            }
            #[cfg(unix)]
            if let Some(replacement) = replacement {
                if semctx_index_publication::observe_empty_model(root)
                    .map_err(|error| format!("{error:?}"))?
                    != report["freshnessSeal"]["semanticModelHash"]
                {
                    return Err("the semantic model changed during recovery verification".into());
                }
                replacement.revalidate_database(workspace)?;
            }
            if read_rows()? != rows {
                return Err("the analyzed index changed during recovery verification".into());
            }
            if let Some(staging) = staging {
                check_unretained_config()?;
                #[cfg(all(
                    windows,
                    target_arch = "x86_64",
                    feature = "legacy-typescript-windows-ordinary-first-record-preview"
                ))]
                if let Some(inputs) = retained {
                    inputs.revalidate(root)?;
                }
                layout(root, Some(staging), true, false)?;
            }
            #[cfg(unix)]
            {
                if let Some(replacement) = replacement {
                    replacement.revalidate_database(workspace)?;
                }
                if let (Some(database), Some(sources)) = (guarded_database, &guarded_sources) {
                    sources.revalidate(root)?;
                    require_guarded_database(database)?;
                }
                if let Some(overlay) = overlay_inputs {
                    let staging = staging.ok_or("V8 TypeScript replacement is unsupported")?;
                    let database = guarded_database.ok_or("missing retained V8 SQLite database")?;
                    (overlay.revalidate_local)()?;
                    require_overlay_model(root, &report["freshnessSeal"]["semanticModelHash"])?;
                    layout(root, Some(staging), true, false)?;
                    require_guarded_database(database)?;
                }
                workspace.current_workspace()?;
            }
            Ok(())
        };
        validate().map_err(|error| std::io::Error::other(error.to_string()))
    };
    #[cfg(unix)]
    if let Some(replacement) = replacement {
        semctx_verification_state_native::replace_baseline_if(
            root,
            &replacement.prior,
            &input.to_string(),
            || validate_publication(None),
        )?;
    } else {
        semctx_verification_state_native::publish_first_in_workspace_with_stage_if(
            workspace.current_workspace()?,
            &input.to_string(),
            |staging| validate_publication(Some(Path::new(staging))),
        )?;
    }
    #[cfg(windows)]
    semctx_verification_state_native::publish_first_if(root, &input.to_string(), |staging| {
        validate_publication(Some(staging))
    })?;
    Ok(report)
}

#[cfg(unix)]
fn require_overlay_model(root: &Path, expected: &Value) -> Result<(), Box<dyn Error>> {
    let observed = semctx_index_publication::observe_empty_model(root)
        .map_err(|error| format!("{error:?}"))?;
    if observed != *expected {
        return Err("the V8 TypeScript semantic model changed".into());
    }
    Ok(())
}

#[cfg(any(
    unix,
    all(windows, feature = "legacy-typescript-windows-verify-preview")
))]
pub(super) fn record_metadata(
    snapshot: &IndexSnapshot,
) -> std::collections::BTreeMap<String, String> {
    let mut metadata = snapshot.metadata.clone();
    metadata.extend([
        ("schema_version".to_owned(), SCHEMA_VERSION.to_owned()),
        (
            "node_count".to_owned(),
            snapshot.graph.nodes.len().to_string(),
        ),
        (
            "edge_count".to_owned(),
            snapshot.graph.edges.len().to_string(),
        ),
    ]);
    metadata
}

#[cfg(unix)]
fn decode_root_adr_rows(
    raw: semctx_index_write::IndexRows,
    expected_graph_hash: &str,
) -> Result<Value, Box<dyn Error>> {
    let rows = semctx_index_snapshot::decode_typescript_root_adr_rows(
        raw.nodes,
        raw.edges,
        raw.evidence,
        raw.claims,
    )?;
    require_record_graph(rows, expected_graph_hash)
}

#[cfg(any(
    unix,
    all(windows, feature = "legacy-typescript-windows-verify-preview")
))]
fn persisted_record_rows(
    root: &Path,
    expected_metadata: &std::collections::BTreeMap<String, String>,
    expected_graph_hash: &str,
) -> Result<Value, Box<dyn Error>> {
    let generation = semctx_index_write::capture_index_generation(&root.join(".semctx/semctx.db"))?;
    if generation.metadata() != expected_metadata {
        return Err("the rebuilt index metadata differs from the published generation".into());
    }
    decode_record_rows(generation.raw_repository_rows()?, expected_graph_hash)
}

#[cfg(any(
    unix,
    all(windows, feature = "legacy-typescript-windows-verify-preview")
))]
pub(super) fn decode_record_rows(
    raw: semctx_index_write::IndexRows,
    expected_graph_hash: &str,
) -> Result<Value, Box<dyn Error>> {
    let rows = semctx_index_snapshot::decode_index_fact_rows(
        raw.nodes,
        raw.edges,
        raw.evidence,
        raw.claims,
    )?;
    require_record_graph(rows, expected_graph_hash)
}

#[cfg(any(
    unix,
    all(windows, feature = "legacy-typescript-windows-verify-preview")
))]
fn require_record_graph(rows: Value, expected_graph_hash: &str) -> Result<Value, Box<dyn Error>> {
    if semctx_index_publication::repository_facts_hash(&rows)? != expected_graph_hash {
        return Err("the rebuilt index facts differ from the published generation".into());
    }
    Ok(rows)
}

fn capture_clean_git(root: &Path) -> Result<(Value, Vec<u8>), Box<dyn Error>> {
    let state = capture_clean_git_state(root)?;
    let status = semctx_git_observation::git_object_output(
        root,
        &[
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
        ],
        1024 * 1024,
    )?;
    if !status.status.success()
        || !status.stderr.is_empty()
        || state["headCommit"]
            != observe_clean_status(&status.stdout).map_err(|error| format!("{error:?}"))?
    {
        return Err("first index requires clean tracked TypeScript sources".into());
    }
    Ok((state, status.stdout))
}

#[cfg(unix)]
pub(super) fn verify_migration_profile(
    root: &Path,
    observed: &Value,
) -> Result<(), Box<dyn Error>> {
    if observed["claimVerdict"] != "direct-types" {
        return Err("unsupported claims in the TypeScript and SQL first index".into());
    }
    let files = observed["discovery"]["files"]
        .as_array()
        .ok_or("missing TypeScript discovery")?;
    let mut migrations = files.iter().filter(|file| file["role"] == "migration");
    let migration = migrations.next().ok_or("missing selected SQL migration")?;
    if migrations.next().is_some() {
        return Err("first TypeScript and SQL index requires one migration".into());
    }
    semctx_sql_index::verify_single_plain_migration_rows(
        root,
        migration["relPath"]
            .as_str()
            .ok_or("missing migration path")?,
        migration["content"]
            .as_str()
            .ok_or("missing retained migration bytes")?,
        &observed["rows"],
    )
}

enum ClaimsAdmission {
    Legacy,
    #[cfg(all(
        target_os = "macos",
        target_arch = "aarch64",
        feature = "typescript-v8-darwin-closed-claimless-record-preview"
    ))]
    InstalledZodV8,
    #[cfg(all(
        feature = "typescript-v8-dependency-free-record-preview",
        target_os = "linux",
        target_arch = "aarch64"
    ))]
    DependencyFreeV8,
    #[cfg(all(
        windows,
        target_arch = "x86_64",
        feature = "legacy-typescript-windows-ordinary-first-record-preview"
    ))]
    WindowsOrdinaryFirstRecord,
}

pub(super) struct PublicationObservation<'a> {
    facts: &'a Value,
    claims: ClaimsAdmission,
}

#[cfg(all(
    windows,
    target_arch = "x86_64",
    feature = "legacy-typescript-windows-ordinary-first-record-preview"
))]
impl<'a> PublicationObservation<'a> {
    pub(crate) fn windows_first_record(facts: &'a Value) -> Self {
        Self {
            facts,
            claims: ClaimsAdmission::WindowsOrdinaryFirstRecord,
        }
    }
}

impl<'a> From<&'a Value> for PublicationObservation<'a> {
    fn from(facts: &'a Value) -> Self {
        Self {
            facts,
            claims: ClaimsAdmission::Legacy,
        }
    }
}

pub(super) fn prepare<'a>(
    root: &Path,
    observation: impl Into<PublicationObservation<'a>>,
    at: &str,
    version: &str,
    head: &str,
    git_status: &[u8],
    tracked_patch: &[u8],
) -> Result<PreparedIndex, Box<dyn Error>> {
    let PublicationObservation {
        facts: observed,
        claims,
    } = observation.into();
    let captured = &observed["snapshot"];
    let rows = &observed["rows"];
    let references = &observed["references"]["references"];
    let claimless = rows["claims"] == json!([]);
    let verdict = observed["claimVerdict"].as_str();
    let claims_admitted = match claims {
        ClaimsAdmission::Legacy if cfg!(unix) => {
            (claimless && verdict == Some("claimless"))
                || (!claimless && matches!(verdict, Some("direct-types" | ROOT_ADR_CLAIMS)))
        }
        ClaimsAdmission::Legacy => claimless,
        #[cfg(all(
            target_os = "macos",
            target_arch = "aarch64",
            feature = "typescript-v8-darwin-closed-claimless-record-preview"
        ))]
        ClaimsAdmission::InstalledZodV8 => !claimless && verdict == Some("refused"),
        #[cfg(all(
            feature = "typescript-v8-dependency-free-record-preview",
            target_os = "linux",
            target_arch = "aarch64"
        ))]
        ClaimsAdmission::DependencyFreeV8 => !claimless && verdict == Some("refused"),
        #[cfg(all(
            windows,
            target_arch = "x86_64",
            feature = "legacy-typescript-windows-ordinary-first-record-preview"
        ))]
        ClaimsAdmission::WindowsOrdinaryFirstRecord => claimless || verdict == Some("direct-types"),
    };
    if !claims_admitted
        || references != &json!([])
        || observed["toolVersion"] != version
        || captured["workspace"]["diagnostics"] != json!([])
    {
        return Err("unsupported legacy TypeScript first-index facts".into());
    }
    let plane = prepare_plane_a(
        rows,
        &captured["sidecar"],
        &captured["workspace"],
        references,
        at,
        head,
    )?;
    let bound: Value = serde_json::from_str(
        plane
            .metadata
            .get("plane_a_index_snapshot_v1")
            .ok_or("missing Plane A")?,
    )?;
    if plane.graph_hash != observed["repositoryGraphHash"] || bound != *captured {
        return Err("TypeScript observations do not bind the same facts".into());
    }
    let control = prepare_publication(
        root,
        PublicationInput {
            captured_at: at.to_owned(),
            repository_identity: captured["workspace"]["repositoryId"]
                .as_str()
                .ok_or("missing repository identity")?
                .into(),
            git_status: git_status.to_vec(),
            repository_graph_hash: plane.graph_hash,
            analysis_input_hash: observed["analysisInputHash"]
                .as_str()
                .ok_or("missing analysis inputs")?
                .into(),
            tracked_patch: tracked_patch.to_vec(),
            plane_a_index_snapshot_hash: plane.snapshot_hash,
            store_schema_version: SCHEMA_VERSION.parse()?,
            tool_version: version.to_owned(),
            attestation_absent: true,
        },
    )
    .map_err(|error| format!("{error:?}"))?;
    let mut metadata = plane.metadata;
    metadata.extend(control.metadata);
    Ok(PreparedIndex {
        rows: rows.clone(),
        metadata,
        seal: control.seal,
    })
}

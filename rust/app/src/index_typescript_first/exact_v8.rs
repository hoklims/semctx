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
    )
))]
use super::flat_test_documents::validate_flat_test_documents;
use super::retained_database::{Database, DatabaseDiagnostics};
use super::{
    Error, FirstIndexWorkspace, GuardedDatabaseInput, GuardedTypeScriptDatabase, IndexSnapshot,
    OverlayRecordInputs, Path, PathBuf, PublicationObservation, RecordedInputs, TIMESTAMP,
    capture_clean_git, decode_record_rows, json, layout, observe_clean_status,
    open_nofollow_directory_chain, prepare, read_guarded_stage, record, record_metadata, refuse,
    require_overlay_model, tool_version,
};
use crate::index_record::{Outcome, index_payload};
use rustix::fs::{AtFlags, statat};
use semctx_cli_args::{FlagValue, ParsedArgs};
#[cfg(any(
    all(
        target_arch = "aarch64",
        feature = "typescript-v8-dependency-free-record-preview"
    ),
    target_os = "macos"
))]
use semctx_legacy_ts_observe::observation::ClosedProof;
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
use semctx_legacy_ts_observe::observation::observe_installed_zod_darwin;
#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
use semctx_legacy_ts_observe::observation::observe_overlay_shadow;
#[cfg(all(
    target_os = "linux",
    target_arch = "aarch64",
    feature = "typescript-v8-dependency-free-record-preview"
))]
use semctx_legacy_ts_observe::observation::{
    DEPENDENCY_FREE_V8_HEAD, observe_closed_workspace_v8_with_proof,
    observe_dependency_free_v8_shadow, private_v8_first_record_head_for_config,
};
#[cfg(target_os = "macos")]
use semctx_legacy_ts_observe::{
    ClosedDarwinWorker, observation::observe_closed_workspace_darwin_v8_with_proof,
};
#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
use std::io::Read;
use std::os::fd::AsFd;

const V8_DATABASE: DatabaseDiagnostics = DatabaseDiagnostics {
    not_ordinary: "expected an ordinary V8 SQLite database",
    replaced: "published V8 TypeScript SQLite replaced",
};

#[cfg(any(
    all(
        target_arch = "aarch64",
        feature = "typescript-v8-dependency-free-record-preview"
    ),
    target_os = "macos"
))]
pub(super) const CLOSED_CLAIMLESS_FLAG: &str =
    "legacy-typescript-v8-closed-claimless-record-preview";

#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
pub(super) fn run(args: &ParsedArgs<'_>) -> i32 {
    run_explicit(args, "legacy-typescript-v8-record-preview", |anchor| {
        first_record(anchor, None)
    })
}

#[cfg(any(
    all(
        target_arch = "aarch64",
        feature = "typescript-v8-dependency-free-record-preview"
    ),
    target_os = "macos"
))]
pub(super) fn run_closed_claimless(args: &ParsedArgs<'_>) -> i32 {
    run_explicit(args, CLOSED_CLAIMLESS_FLAG, |anchor| {
        first_closed_record(anchor, ClosedProof::Claimless)
    })
}

#[cfg(any(
    all(
        target_arch = "aarch64",
        feature = "typescript-v8-dependency-free-record-preview"
    ),
    target_os = "macos"
))]
pub(super) const CLOSED_DIRECT_TYPES_FLAG: &str =
    "legacy-typescript-v8-closed-direct-types-record-preview";

#[cfg(any(
    all(
        target_arch = "aarch64",
        feature = "typescript-v8-dependency-free-record-preview"
    ),
    target_os = "macos"
))]
pub(super) fn run_closed_direct_types(args: &ParsedArgs<'_>) -> i32 {
    run_explicit(args, CLOSED_DIRECT_TYPES_FLAG, |anchor| {
        first_closed_record(anchor, ClosedProof::DirectTypes)
    })
}

#[cfg(any(
    all(
        target_os = "macos",
        any(
            feature = "typescript-v8-darwin-closed-ordinary-record-preview",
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
pub(super) fn ordinary_record(args: &ParsedArgs<'_>) -> bool {
    args.positionals() == ["index"]
        && args.flag_bool("record")
        && args.duplicate_flags().is_empty()
        && args.flags().iter().all(|(name, value)| match *name {
            "record" | "json" => *value == FlagValue::Present,
            "root" => args
                .flag_string("root")
                .is_some_and(|path| !path.is_empty() && !path.starts_with('-')),
            _ => false,
        })
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub(super) const INSTALLED_ZOD_FLAG: &str = "legacy-typescript-v8-installed-zod-record-preview";

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
pub(super) fn run_installed_zod(args: &ParsedArgs<'_>) -> i32 {
    run_explicit(args, INSTALLED_ZOD_FLAG, first_installed_zod_record)
}

#[cfg(all(
    target_os = "macos",
    feature = "typescript-v8-darwin-closed-ordinary-record-preview"
))]
pub(super) fn run_closed_ordinary(anchor: &FirstIndexWorkspace) -> Option<i32> {
    use semctx_legacy_ts_observe::observation::ClosedDarwinCandidate;

    if let Err(error) = anchor.current_workspace() {
        return Some(refuse(&error.to_string()));
    }
    let root = anchor.root_path();
    layout(root, None, false, false).ok()?;
    let before = capture_clean_git(root).ok()?;
    let head = observe_clean_status(&before.1).ok()?;
    let at = time::OffsetDateTime::now_utc().format(TIMESTAMP).ok()?;
    let candidate = ClosedDarwinCandidate::capture(root, &at).ok()?;
    let observe_and_publish = || -> Result<Outcome, Box<dyn Error>> {
        let (worker, frozen) = installed_paths()?;
        let member = darwin_member(&worker)?;
        let retained = candidate.observe(&at, &member, &frozen)?;
        if retained.head() != head {
            return Err("closed V8 Git HEAD changed during observation".into());
        }
        publish_record(
            anchor,
            &before,
            &at,
            PublicationObservation::from(retained.observation()),
            retained.request_digest(),
            OverlayRecordInputs {
                config: retained.config(),
                revalidate_local: &|| retained.revalidate_local(),
            },
        )
    };
    Some(match observe_and_publish() {
        Ok(outcome) => outcome.write(),
        Err(error) => refuse(&error.to_string()),
    })
}

#[cfg(any(
    all(
        feature = "typescript-v8-linux-x64-flat-record-preview",
        target_os = "linux",
        target_arch = "x86_64"
    ),
    all(
        target_os = "macos",
        target_arch = "aarch64",
        feature = "typescript-v8-darwin-flat-record-preview"
    )
))]
pub(super) const FLAT_WORKSPACE_FLAG: &str = "legacy-typescript-v8-flat-record-preview";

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
pub(super) const FLAT_TEST_COVERAGE_FLAG: &str = "legacy-typescript-v8-flat-test-record-preview";

#[cfg(all(
    target_os = "macos",
    target_arch = "aarch64",
    feature = "typescript-v8-darwin-flat-test-record-preview"
))]
pub(super) fn run_flat_test_coverage(args: &ParsedArgs<'_>) -> i32 {
    run_explicit(args, FLAT_TEST_COVERAGE_FLAG, |anchor| {
        first_flat_record(anchor, None, FlatRecordClaims::ExportFreeTests, || Ok(()))
    })
}

#[cfg(all(
    feature = "typescript-v8-linux-x64-flat-test-record-preview",
    target_os = "linux",
    target_arch = "x86_64"
))]
pub(super) fn run_flat_test_coverage(args: &ParsedArgs<'_>) -> i32 {
    run_flat_linux_x64_in_scope(
        args,
        FLAT_TEST_COVERAGE_FLAG,
        FlatRecordClaims::ExportFreeTests,
    )
}

#[cfg(all(
    feature = "typescript-v8-linux-arm64-flat-test-record-preview",
    target_os = "linux",
    target_arch = "aarch64",
    target_env = "gnu"
))]
mod linux_arm64;

#[cfg(all(
    feature = "typescript-v8-linux-arm64-flat-test-record-preview",
    target_os = "linux",
    target_arch = "aarch64",
    target_env = "gnu"
))]
pub(super) fn run_flat_test_coverage(args: &ParsedArgs<'_>) -> i32 {
    run_explicit(args, FLAT_TEST_COVERAGE_FLAG, linux_arm64::first_record)
}

#[cfg(all(
    feature = "typescript-v8-linux-arm64-flat-test-ordinary-record-preview",
    target_os = "linux",
    target_arch = "aarch64",
    target_env = "gnu"
))]
pub(super) fn run_flat_test_linux_arm64_ordinary(
    anchor: &FirstIndexWorkspace,
    json_output: bool,
) -> Option<i32> {
    linux_arm64::run_ordinary(anchor, json_output)
}

#[cfg(all(
    target_os = "macos",
    target_arch = "aarch64",
    feature = "typescript-v8-darwin-flat-test-ordinary-record-preview"
))]
pub(super) fn run_flat_test_ordinary(
    anchor: &FirstIndexWorkspace,
    json_output: bool,
) -> Option<i32> {
    use semctx_legacy_ts_observe::observation::FlatDarwinCandidate;

    if let Err(error) = anchor.current_workspace() {
        return Some(refuse(&error.to_string()));
    }
    let root = anchor.root_path();
    layout(root, None, false, false).ok()?;
    let before = capture_clean_git(root).ok()?;
    let head = observe_clean_status(&before.1).ok()?;
    let at = time::OffsetDateTime::now_utc().format(TIMESTAMP).ok()?;
    let candidate = FlatDarwinCandidate::capture_for_test_coverage(root, &at);
    if let Err(error) = anchor.current_workspace() {
        return Some(refuse(&error.to_string()));
    }
    let candidate = candidate.ok()?;
    if !candidate.has_paired_test_project() {
        return None;
    }
    let result = prove_flat_test_candidate(root, &at, candidate, None).and_then(|retained| {
        finish_flat_record(anchor, &before, head, &at, retained, None, || Ok(()))
    });
    Some(match result {
        Ok(mut outcome) => {
            if let Outcome::Recorded { json, .. } = &mut outcome {
                *json = json_output;
            }
            outcome.write()
        }
        Err(error) => refuse(&error.to_string()),
    })
}

#[cfg(all(
    target_os = "macos",
    target_arch = "aarch64",
    feature = "typescript-v8-darwin-flat-record-preview"
))]
pub(super) fn run_flat_workspace(args: &ParsedArgs<'_>) -> i32 {
    run_explicit(args, FLAT_WORKSPACE_FLAG, |anchor| {
        first_flat_record(anchor, None, FlatRecordClaims::Ordinary, || Ok(()))
    })
}

#[cfg(all(
    target_os = "macos",
    target_arch = "aarch64",
    feature = "typescript-v8-darwin-flat-record-preview"
))]
pub(super) fn run_flat_ordinary(anchor: &FirstIndexWorkspace) -> Option<i32> {
    use crate::anchored_local_read::RetainedInput;
    use rustix::fs::{Mode, OFlags, fstat, openat};
    use sha2::{Digest, Sha256};
    use std::ffi::OsStr;

    let config_name = OsStr::new("config.json");
    let workspace = anchor.current_workspace().ok()?;
    let config = RetainedInput::open(workspace, config_name).ok()?;
    let config_stat = fstat(config.opened_file()).ok()?;
    let (source_prefix, excludes) = flat_ordinary_include(&config.bytes)?;
    let root = openat(
        workspace,
        "..",
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .ok()?;
    let root_stat = fstat(&root).ok()?;
    match statat(&root, "node_modules", AtFlags::SYMLINK_NOFOLLOW) {
        Err(rustix::io::Errno::NOENT) => return None,
        Err(error) => return Some(refuse(&error.to_string())),
        Ok(_) => (),
    }
    let selected_path = flat_ordinary_source(anchor.root_path(), source_prefix, &excludes)?;
    let execute = || -> Result<Outcome, Box<dyn Error>> {
        let source = open_flat_source(root.as_fd(), &selected_path)?;
        let source_stat = fstat(source.opened_file())?;
        let revalidate = || -> Result<(), Box<dyn Error>> {
            let workspace = anchor.current_workspace()?;
            let held_workspace = fstat(workspace)?;
            let named_workspace = statat(&root, ".semctx", AtFlags::SYMLINK_NOFOLLOW)?;
            let same_config = config.matches(RetainedInput::open(workspace, config_name)?)?;
            let same_source = source.matches(open_flat_source(root.as_fd(), &selected_path)?)?;
            let current_source = fstat(source.opened_file())?;
            let current_root = fstat(&root)?;
            let current_config = fstat(config.opened_file())?;
            if (held_workspace.st_dev, held_workspace.st_ino)
                != (named_workspace.st_dev, named_workspace.st_ino)
                || !same_config
                || !same_source
                || (source_stat.st_ctime, source_stat.st_ctime_nsec)
                    != (current_source.st_ctime, current_source.st_ctime_nsec)
                || (root_stat.st_ctime, root_stat.st_ctime_nsec)
                    != (current_root.st_ctime, current_root.st_ctime_nsec)
                || (config_stat.st_ctime, config_stat.st_ctime_nsec)
                    != (current_config.st_ctime, current_config.st_ctime_nsec)
            {
                return Err("flat TypeScript candidate changed after selection".into());
            }
            Ok(())
        };
        first_flat_record(
            anchor,
            Some((&selected_path, Sha256::digest(&source.bytes).into())),
            FlatRecordClaims::Ordinary,
            revalidate,
        )
    };
    Some(match execute() {
        Ok(outcome) => outcome.write(),
        Err(error) => refuse(&error.to_string()),
    })
}

#[cfg(all(
    target_os = "macos",
    target_arch = "aarch64",
    feature = "typescript-v8-darwin-flat-record-preview"
))]
fn flat_ordinary_include(bytes: &[u8]) -> Option<(&'static str, Vec<String>)> {
    let mut observed = serde_json::from_slice::<serde_json::Value>(bytes).ok()?;
    let expected: serde_json::Value = serde_json::from_slice(include_bytes!(
        "../../../../packages/core/src/config-defaults-v1.json"
    ))
    .expect("valid built-in config");
    let [pattern] = observed["include"].as_array()?.as_slice() else {
        return None;
    };
    let prefix = match pattern.as_str()? {
        "src/**/*.ts" => "src/",
        "lib/**/*.ts" => "lib/",
        "**/*.ts" => "",
        _ => return None,
    };
    observed["include"] = expected["include"].clone();
    if observed != expected {
        return None;
    }
    let excludes = serde_json::from_value(expected["exclude"].clone()).ok()?;
    Some((prefix, excludes))
}

#[cfg(all(
    target_os = "macos",
    target_arch = "aarch64",
    feature = "typescript-v8-darwin-flat-record-preview"
))]
fn flat_ordinary_source(root: &Path, prefix: &str, excludes: &[String]) -> Option<String> {
    let listed = semctx_git_observation::git_object_output(
        root,
        &["ls-files", "--cached", "-z", "--", "*.ts"],
        1024 * 1024,
    )
    .ok()?;
    if !listed.status.success() || !listed.stderr.is_empty() {
        return None;
    }
    let listing = std::str::from_utf8(&listed.stdout).ok()?;
    listing
        .strip_suffix('\0')?
        .split('\0')
        .find(|path| {
            path.starts_with(prefix)
                && excludes.iter().all(|pattern| !path.contains(pattern))
                && path.ends_with(".ts")
                && !path.ends_with(".d.ts")
                && !path.ends_with(".test.ts")
                && !path.ends_with(".spec.ts")
                && path.split('/').all(|segment| {
                    !segment.is_empty()
                        && !segment.starts_with('.')
                        && !matches!(
                            segment,
                            "tests"
                                | "test"
                                | "__tests__"
                                | "node_modules"
                                | "migrations"
                                | "migration"
                        )
                })
        })
        .map(str::to_owned)
}

#[cfg(all(
    target_os = "macos",
    target_arch = "aarch64",
    feature = "typescript-v8-darwin-flat-record-preview"
))]
fn open_flat_source(
    root: std::os::fd::BorrowedFd<'_>,
    path: &str,
) -> std::io::Result<crate::anchored_local_read::RetainedInput> {
    use rustix::fs::{Mode, OFlags, openat};
    use std::ffi::OsStr;
    let mut components = path.split('/').peekable();
    let mut directories = Vec::new();
    while let Some(component) = components.next() {
        let parent = directories.last().map_or(root, AsFd::as_fd);
        if components.peek().is_none() {
            return crate::anchored_local_read::RetainedInput::open(parent, OsStr::new(component));
        }
        directories.push(openat(
            parent,
            component,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )?);
    }
    Err(std::io::Error::other("missing flat TypeScript source"))
}

#[cfg(any(
    all(
        target_os = "macos",
        target_arch = "aarch64",
        feature = "typescript-v8-darwin-flat-record-preview"
    ),
    all(
        target_os = "linux",
        target_arch = "x86_64",
        feature = "typescript-v8-linux-x64-flat-record-preview"
    )
))]
enum FlatRecordClaims {
    Ordinary,
    #[cfg(any(
        all(
            feature = "typescript-v8-darwin-flat-test-record-preview",
            target_os = "macos",
            target_arch = "aarch64"
        ),
        all(
            feature = "typescript-v8-linux-x64-flat-test-record-preview",
            target_os = "linux",
            target_arch = "x86_64"
        )
    ))]
    ExportFreeTests,
}

#[cfg(all(
    target_os = "macos",
    target_arch = "aarch64",
    feature = "typescript-v8-darwin-flat-record-preview"
))]
fn first_flat_record(
    anchor: &FirstIndexWorkspace,
    selected_source: Option<(&str, [u8; 32])>,
    claim_scope: FlatRecordClaims,
    revalidate_candidate: impl Fn() -> Result<(), Box<dyn Error>>,
) -> Result<Outcome, Box<dyn Error>> {
    revalidate_candidate()?;
    let root = anchor.root_path();
    layout(root, None, false, false)?;
    let before = capture_clean_git(root)?;
    let head = observe_clean_status(&before.1).map_err(|error| format!("{error:?}"))?;
    let at = time::OffsetDateTime::now_utc().format(TIMESTAMP)?;
    let retained = match claim_scope {
        FlatRecordClaims::Ordinary => {
            let (worker, frozen) = installed_paths()?;
            let member = darwin_member(&worker)?;
            let candidate =
                semctx_legacy_ts_observe::observation::FlatDarwinCandidate::capture(root, &at)?;
            if let Some((path, hash)) = selected_source {
                candidate.require_source(path, hash)?;
            }
            candidate.prove(&at, &member, &frozen)?
        }
        #[cfg(feature = "typescript-v8-darwin-flat-test-record-preview")]
        FlatRecordClaims::ExportFreeTests => {
            prove_flat_test_observation(root, &at, selected_source)?
        }
    };
    finish_flat_record(
        anchor,
        &before,
        head,
        &at,
        retained,
        selected_source,
        revalidate_candidate,
    )
}

#[cfg(any(
    all(
        target_os = "macos",
        target_arch = "aarch64",
        feature = "typescript-v8-darwin-flat-record-preview"
    ),
    all(
        feature = "typescript-v8-linux-arm64-flat-test-record-preview",
        target_os = "linux",
        target_arch = "aarch64",
        target_env = "gnu"
    ),
    all(
        feature = "typescript-v8-linux-x64-flat-test-ordinary-record-preview",
        target_os = "linux",
        target_arch = "x86_64",
        target_env = "gnu"
    )
))]
fn finish_flat_record(
    anchor: &FirstIndexWorkspace,
    before: &(serde_json::Value, Vec<u8>),
    head: &str,
    at: &str,
    retained: semctx_legacy_ts_observe::observation::ProvedFlatWorkspace,
    selected_source: Option<(&str, [u8; 32])>,
    revalidate_candidate: impl Fn() -> Result<(), Box<dyn Error>>,
) -> Result<Outcome, Box<dyn Error>> {
    if let Some((path, _)) = selected_source
        && !retained.observation()["discovery"]["files"]
            .as_array()
            .is_some_and(|files| {
                files
                    .iter()
                    .any(|file| file["relPath"] == path && file["role"] == "source")
            })
    {
        return Err("flat TypeScript proof omitted the selected source".into());
    }
    if retained.head() != head {
        return Err("retained flat TypeScript Git HEAD changed during observation".into());
    }
    revalidate_candidate()?;
    publish_record(
        anchor,
        before,
        at,
        PublicationObservation::from(retained.observation()),
        retained.request_digest(),
        OverlayRecordInputs {
            config: retained.config(),
            revalidate_local: &|| {
                retained.revalidate_local()?;
                revalidate_candidate()
            },
        },
    )
}

#[cfg(all(
    feature = "typescript-v8-darwin-flat-test-record-preview",
    target_os = "macos",
    target_arch = "aarch64"
))]
pub(crate) fn prove_flat_test_observation(
    root: &Path,
    at: &str,
    selected_source: Option<(&str, [u8; 32])>,
) -> Result<semctx_legacy_ts_observe::observation::ProvedFlatWorkspace, Box<dyn Error>> {
    let candidate =
        semctx_legacy_ts_observe::observation::FlatDarwinCandidate::capture_for_test_coverage(
            root, at,
        )?;
    prove_flat_test_candidate(root, at, candidate, selected_source)
}

#[cfg(all(
    feature = "typescript-v8-darwin-flat-test-record-preview",
    target_os = "macos",
    target_arch = "aarch64"
))]
fn prove_flat_test_candidate(
    root: &Path,
    at: &str,
    candidate: semctx_legacy_ts_observe::observation::FlatDarwinCandidate,
    selected_source: Option<(&str, [u8; 32])>,
) -> Result<semctx_legacy_ts_observe::observation::ProvedFlatWorkspace, Box<dyn Error>> {
    if let Some((path, hash)) = selected_source {
        candidate.require_source(path, hash)?;
    }
    let (worker, frozen) = installed_paths()?;
    let member = darwin_member(&worker)?;
    let retained = candidate.prove_zero_test_coverage(at, &member, &frozen)?;
    validate_flat_test_documents(retained.observation(), root)?;
    Ok(retained)
}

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
pub(crate) struct RecordedFlatDatabase(Database);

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
impl RecordedFlatDatabase {
    pub(crate) fn open(anchor: &FirstIndexWorkspace) -> Result<Self, Box<dyn Error>> {
        let directory = anchor.current_workspace()?;
        let mut database = Database::open(directory, V8_DATABASE)?;
        database.keep_published(directory)?;
        Ok(Self(database))
    }

    pub(crate) fn indexed_at(
        &self,
        anchor: &FirstIndexWorkspace,
    ) -> Result<String, Box<dyn Error>> {
        let path = anchor.root_path().join(".semctx");
        semctx_index_snapshot::read_immutable_staged_index(&path, &self.0.file, |connection| {
            Ok(connection.query_row(
                "SELECT value FROM meta WHERE key = 'indexed_at'",
                [],
                |row| row.get(0),
            )?)
        })
    }

    pub(crate) fn require_current(
        &self,
        anchor: &FirstIndexWorkspace,
    ) -> Result<(), Box<dyn Error>> {
        crate::index_record::require_sql_journals_absent(anchor.root_path())?;
        if !self.0.matches_named(anchor.current_workspace()?)? {
            return Err("retained TypeScript SQLite generation changed".into());
        }
        Ok(())
    }

    #[cfg(all(
        target_os = "macos",
        feature = "typescript-v8-darwin-flat-test-repeat-preview"
    ))]
    pub(crate) fn capture_for_replace(
        &self,
        anchor: &FirstIndexWorkspace,
    ) -> Result<semctx_index_write::IndexGeneration, Box<dyn Error>> {
        self.require_current(anchor)?;
        let generation = semctx_index_snapshot::read_immutable_staged_index(
            &anchor.root_path().join(".semctx"),
            &self.0.file,
            semctx_index_write::read_checkpointed_generation_for_replace,
        )?;
        self.require_current(anchor)?;
        Ok(generation)
    }

    #[cfg(all(
        target_os = "macos",
        feature = "typescript-v8-darwin-flat-test-repeat-preview"
    ))]
    pub(crate) fn require_same_named_inode(
        &self,
        anchor: &FirstIndexWorkspace,
    ) -> Result<(), Box<dyn Error>> {
        let named = Database::open(anchor.current_workspace()?, V8_DATABASE)?;
        if (self.0.initial.st_dev, self.0.initial.st_ino)
            != (named.initial.st_dev, named.initial.st_ino)
        {
            return Err("retained TypeScript SQLite inode was replaced".into());
        }
        Ok(())
    }

    pub(crate) fn require_generation(
        &self,
        anchor: &FirstIndexWorkspace,
        prepared: &semctx_sql_index::PreparedIndex,
    ) -> Result<serde_json::Value, Box<dyn Error>> {
        if !self.0.matches_named(anchor.current_workspace()?)? {
            return Err("retained TypeScript SQLite generation changed".into());
        }
        let (metadata, raw) = semctx_index_snapshot::read_immutable_staged_index(
            &anchor.root_path().join(".semctx"),
            &self.0.file,
            semctx_index_write::read_checkpointed_generation,
        )?;
        let rows = crate::index_typescript_status::flat_checkpoint::require_generation(
            prepared, metadata, raw,
        )?;
        if !self.0.matches_named(anchor.current_workspace()?)? {
            return Err("retained TypeScript SQLite generation changed after readback".into());
        }
        Ok(rows)
    }
}

#[cfg(all(
    feature = "typescript-v8-linux-x64-flat-test-ordinary-record-preview",
    target_os = "linux",
    target_arch = "x86_64",
    target_env = "gnu"
))]
pub(super) fn run_flat_test_linux_x64_ordinary(
    anchor: &FirstIndexWorkspace,
    json_output: bool,
) -> Option<i32> {
    use semctx_legacy_ts_observe::observation::FlatLinuxX64TestCandidate;

    if let Err(error) = anchor.current_workspace() {
        return Some(refuse(&error.to_string()));
    }
    let root = anchor.root_path();
    layout(root, None, false, false).ok()?;
    let before = capture_clean_git(root).ok()?;
    let head = observe_clean_status(&before.1).ok()?;
    let at = time::OffsetDateTime::now_utc().format(TIMESTAMP).ok()?;
    let candidate = FlatLinuxX64TestCandidate::capture(root, &at);
    if let Err(error) = anchor.current_workspace() {
        return Some(refuse(&error.to_string()));
    }
    let candidate = candidate.ok()?;
    if !candidate.has_paired_test_project() {
        return None;
    }
    let result = (|| {
        let (worker, frozen) = installed_paths()?;
        let _package_directories = open_nofollow_directory_chain(&frozen)?;
        let (length, pin) = installed_worker_pins()?;
        let retained = candidate.prove(&at, &worker, length, pin, &frozen)?;
        validate_flat_test_documents(retained.observation(), root)?;
        finish_flat_record(anchor, &before, head, &at, retained, None, || Ok(()))
    })();
    Some(match result {
        Ok(mut outcome) => {
            if let Outcome::Recorded { json, .. } = &mut outcome {
                *json = json_output;
            }
            outcome.write()
        }
        Err(error) => refuse(&error.to_string()),
    })
}

#[cfg(all(
    feature = "typescript-v8-linux-x64-flat-record-preview",
    target_os = "linux",
    target_arch = "x86_64"
))]
pub(super) fn run_flat_linux_x64(args: &ParsedArgs<'_>) -> i32 {
    run_flat_linux_x64_in_scope(args, FLAT_WORKSPACE_FLAG, FlatRecordClaims::Ordinary)
}

#[cfg(all(
    feature = "typescript-v8-linux-x64-flat-record-preview",
    target_os = "linux",
    target_arch = "x86_64"
))]
fn run_flat_linux_x64_in_scope(args: &ParsedArgs<'_>, flag: &str, scope: FlatRecordClaims) -> i32 {
    run_explicit(args, flag, |anchor| {
        let root = anchor.root_path();
        layout(root, None, false, false)?;
        let before = capture_clean_git(root)?;
        let head = observe_clean_status(&before.1).map_err(|error| format!("{error:?}"))?;
        let at = time::OffsetDateTime::now_utc().format(TIMESTAMP)?;
        let retained = prove_flat_linux_x64(root, &at, scope)?;
        if retained.head() != head {
            return Err("retained flat TypeScript Git HEAD changed during observation".into());
        }
        publish_record(
            anchor,
            &before,
            &at,
            PublicationObservation::from(retained.observation()),
            retained.request_digest(),
            OverlayRecordInputs {
                config: retained.config(),
                revalidate_local: &|| retained.revalidate_local(),
            },
        )
    })
}

#[cfg(all(
    feature = "typescript-v8-linux-x64-flat-record-preview",
    target_os = "linux",
    target_arch = "x86_64"
))]
fn prove_flat_linux_x64(
    root: &Path,
    at: &str,
    scope: FlatRecordClaims,
) -> Result<semctx_legacy_ts_observe::observation::ProvedFlatWorkspace, Box<dyn Error>> {
    let (worker, frozen) = installed_paths()?;
    let _package_directories = open_nofollow_directory_chain(&frozen)?;
    let (length, worker_pin) = installed_worker_pins()?;
    let prove = match scope {
        FlatRecordClaims::Ordinary => {
            semctx_legacy_ts_observe::observation::prove_flat_workspace_linux_x64
        }
        #[cfg(feature = "typescript-v8-linux-x64-flat-test-record-preview")]
        FlatRecordClaims::ExportFreeTests => {
            semctx_legacy_ts_observe::observation::prove_flat_test_workspace_linux_x64
        }
    };
    let retained = prove(root, at, &worker, length, worker_pin, &frozen)?;
    #[cfg(feature = "typescript-v8-linux-x64-flat-test-record-preview")]
    if matches!(scope, FlatRecordClaims::ExportFreeTests) {
        validate_flat_test_documents(retained.observation(), root)?;
    }
    Ok(retained)
}

#[cfg(all(
    feature = "typescript-v8-linux-arm64-flat-test-read-preview",
    target_os = "linux",
    target_arch = "aarch64"
))]
pub(crate) use linux_arm64::prove_flat_test_observation;

#[cfg(all(
    feature = "typescript-v8-linux-x64-flat-test-read-preview",
    target_os = "linux",
    target_arch = "x86_64"
))]
pub(crate) fn prove_flat_test_observation(
    root: &Path,
    at: &str,
) -> Result<semctx_legacy_ts_observe::observation::ProvedFlatWorkspace, Box<dyn Error>> {
    prove_flat_linux_x64(root, at, FlatRecordClaims::ExportFreeTests)
}

#[cfg(all(
    feature = "typescript-v8-darwin-flat-test-repeat-preview",
    target_os = "macos",
    target_arch = "aarch64"
))]
pub(super) const FLAT_TEST_REPEAT_FLAG: &str = "legacy-typescript-v8-flat-test-repeat-preview";

#[cfg(all(
    feature = "typescript-v8-darwin-flat-test-repeat-preview",
    target_os = "macos",
    target_arch = "aarch64"
))]
pub(super) fn run_flat_test_repeat(args: &ParsedArgs<'_>) -> i32 {
    run_explicit(
        args,
        FLAT_TEST_REPEAT_FLAG,
        crate::index_typescript_status::flat_test::record,
    )
}

fn run_explicit(
    args: &ParsedArgs<'_>,
    flag: &str,
    run_record: impl FnOnce(&FirstIndexWorkspace) -> Result<Outcome, Box<dyn Error>>,
) -> i32 {
    if args.positionals() != ["index"]
        || !args.flag_bool("record")
        || !args.flag_bool("json")
        || !args.duplicate_flags().is_empty()
        || !args.flags().iter().all(|(name, value)| match *name {
            "record" | "json" => *value == FlagValue::Present,
            name if name == flag => *value == FlagValue::Present,
            "root" => args
                .flag_string("root")
                .is_some_and(|path| !path.is_empty() && !path.starts_with('-')),
            _ => false,
        })
    {
        return refuse("requires the private V8 first index --record --json");
    }
    let anchor = args
        .flag_string("root")
        .map_or_else(FirstIndexWorkspace::from_current_dir, |root| {
            FirstIndexWorkspace::from_root(Path::new(root))
        });
    let result = anchor
        .map_err(Box::<dyn Error>::from)
        .and_then(|anchor| run_record(&anchor));
    match result {
        Ok(outcome) => outcome.write(),
        Err(error) => refuse(&error.to_string()),
    }
}

#[cfg(all(
    target_os = "linux",
    target_arch = "aarch64",
    feature = "typescript-v8-dependency-free-record-preview"
))]
pub(super) fn run_ordinary(args: &ParsedArgs<'_>) -> Option<i32> {
    use rustix::fs::{Mode, OFlags, openat};
    use std::fs::File;
    if args.positionals() != ["index"]
        || !args.flag_bool("record")
        || !args.flag_bool("json")
        || !args.duplicate_flags().is_empty()
        || !args.flags().iter().all(|(name, value)| match *name {
            "record" | "json" => *value == FlagValue::Present,
            "root" => args
                .flag_string("root")
                .is_some_and(|path| !path.is_empty() && !path.starts_with('-')),
            _ => false,
        })
    {
        return None;
    }
    let worker_pin = option_env!("SEMCTX_PRIVATE_V8_WORKER_SHA256")?;
    let worker_length = option_env!("SEMCTX_PRIVATE_V8_WORKER_LENGTH")?
        .parse::<u64>()
        .ok()?;
    if worker_pin.len() != 64
        || !worker_pin.bytes().all(|byte| byte.is_ascii_hexdigit())
        || worker_length == 0
    {
        return None;
    }
    let anchor = args
        .flag_string("root")
        .map_or_else(FirstIndexWorkspace::from_current_dir, |root| {
            FirstIndexWorkspace::from_root(Path::new(root))
        })
        .ok()?;
    let root = anchor.root_path();
    layout(root, None, false, false).ok()?;
    let config = File::from(
        openat(
            anchor.current_workspace().ok()?,
            "config.json",
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .ok()?,
    );
    if !config.metadata().ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    config.take(32 * 1024 + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() > 32 * 1024 {
        return None;
    }
    let expected_head = private_v8_first_record_head_for_config(&bytes)?;
    let git = semctx_git_observation::git_object_output(
        root,
        &["rev-parse", "--show-prefix", "--verify", "HEAD"],
        1024,
    )
    .ok()?;
    if !git.status.success()
        || !git.stderr.is_empty()
        || git.stdout != format!("\n{expected_head}\n").as_bytes()
    {
        return None;
    }
    Some(match first_record(&anchor, Some(expected_head)) {
        Ok(outcome) => outcome.write(),
        Err(error) => refuse(&error.to_string()),
    })
}

#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
fn first_record(
    anchor: &FirstIndexWorkspace,
    expected_head: Option<&str>,
) -> Result<Outcome, Box<dyn Error>> {
    let root = anchor.root_path();
    layout(root, None, false, false)?;
    #[cfg(not(feature = "typescript-v8-dependency-free-record-preview"))]
    let assets = installed_assets(false)?;
    let before = capture_clean_git(root)?;
    let head = observe_clean_status(&before.1).map_err(|error| format!("{error:?}"))?;
    if expected_head.is_some_and(|expected| expected != head) {
        return Err("V8 TypeScript fixture HEAD changed before first record".into());
    }
    #[cfg(feature = "typescript-v8-dependency-free-record-preview")]
    let dependency_free = head == DEPENDENCY_FREE_V8_HEAD;
    #[cfg(feature = "typescript-v8-dependency-free-record-preview")]
    let assets = installed_assets(dependency_free)?;
    let at = time::OffsetDateTime::now_utc().format(TIMESTAMP)?;
    let retained = match assets.ledger.as_deref() {
        Some(ledger) => observe_overlay_shadow(
            root,
            &at,
            &assets.worker,
            assets.length,
            assets.pin,
            &assets.frozen,
            ledger,
        )?,
        #[cfg(feature = "typescript-v8-dependency-free-record-preview")]
        None if dependency_free => observe_dependency_free_v8_shadow(
            root,
            &at,
            &assets.worker,
            assets.length,
            assets.pin,
            &assets.frozen,
        )?,
        None => return Err("missing V8 overlay ledger".into()),
    };
    let observation = PublicationObservation::from(retained.observation());
    #[cfg(feature = "typescript-v8-dependency-free-record-preview")]
    let observation = if dependency_free {
        if !retained.proves_dependency_free_claims() {
            return Err("missing retained V8 dependency-free claim proof".into());
        }
        PublicationObservation {
            claims: super::ClaimsAdmission::DependencyFreeV8,
            ..observation
        }
    } else {
        observation
    };
    publish_record(
        anchor,
        &before,
        &at,
        observation,
        retained.request_digest(),
        OverlayRecordInputs {
            config: retained.config(),
            revalidate_local: &|| retained.revalidate_local(),
        },
    )
}

#[cfg(any(
    all(
        target_arch = "aarch64",
        feature = "typescript-v8-dependency-free-record-preview"
    ),
    target_os = "macos"
))]
fn first_closed_record(
    anchor: &FirstIndexWorkspace,
    proof: ClosedProof,
) -> Result<Outcome, Box<dyn Error>> {
    let root = anchor.root_path();
    layout(root, None, false, false)?;
    let before = capture_clean_git(root)?;
    let head = observe_clean_status(&before.1).map_err(|error| format!("{error:?}"))?;
    let at = time::OffsetDateTime::now_utc().format(TIMESTAMP)?;
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    let retained = {
        let assets = installed_assets(true)?;
        observe_closed_workspace_v8_with_proof(
            root,
            &at,
            &assets.worker,
            assets.length,
            assets.pin,
            &assets.frozen,
            proof,
        )?
    };
    #[cfg(target_os = "macos")]
    let retained = {
        let (worker, frozen) = installed_paths()?;
        let member = darwin_member(&worker)?;
        observe_closed_workspace_darwin_v8_with_proof(root, &at, &member, &frozen, proof)?
    };
    if retained.head() != head {
        return Err("closed claimless V8 Git HEAD changed during observation".into());
    }
    publish_record(
        anchor,
        &before,
        &at,
        PublicationObservation::from(retained.observation()),
        retained.request_digest(),
        OverlayRecordInputs {
            config: retained.config(),
            revalidate_local: &|| retained.revalidate_local(),
        },
    )
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
fn first_installed_zod_record(anchor: &FirstIndexWorkspace) -> Result<Outcome, Box<dyn Error>> {
    let root = anchor.root_path();
    layout(root, None, false, false)?;
    let before = capture_clean_git(root)?;
    let head = observe_clean_status(&before.1).map_err(|error| format!("{error:?}"))?;
    let at = time::OffsetDateTime::now_utc().format(TIMESTAMP)?;
    let (worker, frozen) = installed_paths()?;
    let member = darwin_member(&worker)?;
    let retained = observe_installed_zod_darwin(root, &at, &member, &frozen)?;
    if retained.head() != head {
        return Err("installed Zod Git HEAD changed during observation".into());
    }
    publish_record(
        anchor,
        &before,
        &at,
        PublicationObservation {
            facts: retained.observation(),
            claims: super::ClaimsAdmission::InstalledZodV8,
        },
        retained.request_digest(),
        OverlayRecordInputs {
            config: retained.config(),
            revalidate_local: &|| retained.revalidate_local(),
        },
    )
}

#[cfg(target_os = "macos")]
fn darwin_member(worker: &Path) -> Result<ClosedDarwinWorker<'_>, Box<dyn Error>> {
    let length = option_env!("SEMCTX_PRIVATE_V8_WORKER_LENGTH")
        .ok_or("missing package V8 worker length")?
        .parse()?;
    let sha256 = parse_hex(
        option_env!("SEMCTX_PRIVATE_V8_WORKER_SHA256").ok_or("missing package V8 worker pin")?,
    )?;
    let cdhash = parse_hex(
        option_env!("SEMCTX_PRIVATE_V8_WORKER_CDHASH").ok_or("missing package V8 worker CDHash")?,
    )?;
    Ok(ClosedDarwinWorker::from_package_pins(
        worker, length, sha256, cdhash,
    )?)
}

#[cfg(target_os = "macos")]
fn parse_hex<const N: usize>(pin: &str) -> Result<[u8; N], Box<dyn Error>> {
    if pin.len() != 2 * N || !pin.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err("invalid Darwin V8 package digest".into());
    }
    let mut bytes = [0; N];
    for (offset, byte) in bytes.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&pin[offset * 2..offset * 2 + 2], 16)?;
    }
    Ok(bytes)
}

fn publish_record(
    anchor: &FirstIndexWorkspace,
    before: &(serde_json::Value, Vec<u8>),
    at: &str,
    observation: PublicationObservation<'_>,
    source: [u8; 32],
    overlay_inputs: OverlayRecordInputs<'_>,
) -> Result<Outcome, Box<dyn Error>> {
    let root = anchor.root_path();
    let head = observe_clean_status(&before.1).map_err(|error| format!("{error:?}"))?;
    let version = tool_version().ok_or("missing tool version")?;
    let prepared = prepare(root, observation, at, &version, head, &before.1, &[])?;
    let report = index_payload(&prepared, json!(1))?;
    let mut rows = prepared.rows.clone();
    rows["metadata"] = serde_json::to_value(&prepared.metadata)?;
    let snapshot: IndexSnapshot = serde_json::from_value(rows)?;

    let mut guarded = None;
    anchor.publish_first_if(&snapshot, |stage| {
        if &capture_clean_git(root)? != before {
            return Err("V8 TypeScript Git coordinates changed".into());
        }
        let chain = open_nofollow_directory_chain(stage)?;
        let directory = chain.last().ok_or("missing V8 TypeScript index stage")?;
        let database = Database::open(directory.as_fd(), V8_DATABASE)?;
        decode_record_rows(
            read_guarded_stage(stage, &database.file, &record_metadata(&snapshot))?,
            report["freshnessSeal"]["repositoryGraphHash"]
                .as_str()
                .ok_or("missing V8 TypeScript graph binding")?,
        )?;
        (overlay_inputs.revalidate_local)()?;
        require_overlay_model(root, &report["freshnessSeal"]["semanticModelHash"])?;
        layout(root, Some(stage), false, false)?;
        anchor.current_workspace()?;
        if !database.matches_named(directory.as_fd())? {
            return Err("staged V8 TypeScript SQLite changed".into());
        }
        for name in ["semctx.db-wal", "semctx.db-shm", "semctx.db-journal"] {
            match statat(directory.as_fd(), name, AtFlags::SYMLINK_NOFOLLOW) {
                Err(rustix::io::Errno::NOENT) => (),
                _ => return Err("unexpected staged V8 TypeScript SQLite sidecar".into()),
            }
        }
        guarded = Some(GuardedTypeScriptDatabase {
            profile: None,
            input: GuardedDatabaseInput::Retained(database),
        });
        Ok(())
    })?;

    let result = (|| {
        let database = guarded
            .as_mut()
            .ok_or("missing published V8 TypeScript index")?;
        if let GuardedDatabaseInput::Retained(input) = &mut database.input {
            input.keep_published(anchor.current_workspace()?)?;
        }
        record(
            anchor,
            None,
            &snapshot,
            root,
            before,
            RecordedInputs {
                at,
                source,
                guarded_database: Some(database),
                overlay_inputs: Some(overlay_inputs),
            },
            report,
        )
    })();
    Ok(match result {
        Ok(payload) => Outcome::Recorded {
            payload,
            destination: root.join(".semctx/verification-state.json"),
            json: true,
        },
        Err(error) => Outcome::Rebuilt(error.to_string()),
    })
}

#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
struct InstalledAssets {
    worker: PathBuf,
    length: u64,
    pin: &'static str,
    frozen: PathBuf,
    ledger: Option<String>,
}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
fn installed_worker_pins() -> Result<(u64, &'static str), Box<dyn Error>> {
    let pin =
        option_env!("SEMCTX_PRIVATE_V8_WORKER_SHA256").ok_or("missing package V8 worker pin")?;
    let length = option_env!("SEMCTX_PRIVATE_V8_WORKER_LENGTH")
        .ok_or("missing package V8 worker length")?
        .parse()?;
    Ok((length, pin))
}

#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
fn installed_assets(dependency_free: bool) -> Result<InstalledAssets, Box<dyn Error>> {
    use rustix::fs::{Mode, OFlags, openat};
    use std::fs::File;
    let (length, pin) = installed_worker_pins()?;
    let (worker, frozen) = installed_paths()?;
    let parents = open_nofollow_directory_chain(&frozen)?;
    let directory = parents.last().ok_or("missing V8 package inputs")?;
    let ledger = if dependency_free {
        None
    } else {
        let ledger = File::from(openat(
            directory,
            "inventory.json",
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
        )?);
        if !ledger.metadata()?.is_file() {
            return Err("expected ordinary V8 dependency ledger".into());
        }
        let mut contents = String::new();
        ledger.take(1024 * 1024 + 1).read_to_string(&mut contents)?;
        if contents.len() > 1024 * 1024 {
            return Err("V8 dependency ledger exceeds its byte limit".into());
        }
        let canonical = contents
            .strip_suffix('\n')
            .ok_or("invalid V8 dependency ledger encoding")?;
        Some(canonical.to_owned())
    };
    Ok(InstalledAssets {
        worker,
        length,
        pin,
        frozen,
        ledger,
    })
}

fn installed_paths() -> Result<(PathBuf, PathBuf), Box<dyn Error>> {
    let executable = std::env::current_exe()?.canonicalize()?;
    let libexec = executable
        .parent()
        .ok_or("missing V8 package directory")?
        .join("libexec");
    let frozen = libexec.join("v8-inputs");
    if !libexec.symlink_metadata()?.is_dir() || !frozen.symlink_metadata()?.is_dir() {
        return Err("expected ordinary V8 package directories".into());
    }
    Ok((libexec.join("v8-overlay"), frozen))
}

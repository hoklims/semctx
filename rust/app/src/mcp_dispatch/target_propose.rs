mod model;
#[cfg(unix)]
mod store;
#[cfg(windows)]
#[path = "target_propose/windows_store.rs"]
mod store;

use std::io;
use std::path::Path;

use semctx_mcp_root::RepositoryRootResolver;
use semctx_mcp_stdio::Cancellation;
use serde_json::Value;

use super::arguments::input_within_public_budget;
use super::response::{
    MCP_RESULT_MAX_BYTES, error_result, internal_error, invalid_arguments, response_too_large,
    root_error, successful_result,
};
use crate::index_read::target_sql::TargetSqlObservation;
use model::{Refusal, ValidatedCommand};

pub(crate) enum CliOutcome {
    Proposed(String),
    Error {
        code: &'static str,
        message: &'static str,
    },
    Unsupported,
}

pub(crate) fn propose_cli(root: &Path, command: Value) -> CliOutcome {
    if !root.is_absolute() || !input_within_public_budget(&command) {
        return CliOutcome::Unsupported;
    }
    let Ok(command) = ValidatedCommand::parse(command) else {
        return CliOutcome::Unsupported;
    };
    let Ok(mut resolver) = RepositoryRootResolver::new(None) else {
        return CliOutcome::Unsupported;
    };
    let Some(requested_root) = root.to_str() else {
        return CliOutcome::Unsupported;
    };
    let resolved = match resolver.resolve(requested_root) {
        Ok(resolved) => resolved,
        Err(_) => return CliOutcome::Unsupported,
    };
    #[cfg(windows)]
    if !admit_windows_root(requested_root, resolved) {
        crate::index_read::target_sql::trace_target_refusal("root-spelling");
        return CliOutcome::Unsupported;
    }
    let cancellation = Cancellation::active();
    match propose_text(resolved, command, &cancellation) {
        Ok((_, text)) => CliOutcome::Proposed(text),
        Err(Failure::ControlInputsUnsafe) => CliOutcome::Error {
            code: "CONTROL_INPUTS_UNSAFE",
            message: "Control inputs are unsafe",
        },
        #[cfg(windows)]
        Err(Failure::ConfigInvalid) => CliOutcome::Error {
            code: "CONFIG_INVALID",
            message: "Semctx configuration is invalid",
        },
        Err(Failure::Io) => CliOutcome::Error {
            code: "IO_ERROR",
            message: "Repository data could not be read or written",
        },
        Err(Failure::Unsupported | Failure::TooLarge | Failure::Cancelled | Failure::Internal) => {
            CliOutcome::Unsupported
        }
    }
}

pub(crate) fn call(
    resolver: &mut RepositoryRootResolver,
    arguments: &Value,
    cancellation: &Cancellation,
) -> Value {
    let Some(requested_root) = arguments["repositoryRoot"]
        .as_str()
        .filter(|root| Path::new(root).is_absolute())
    else {
        return invalid_arguments();
    };
    if !input_within_public_budget(arguments) {
        return invalid_arguments();
    }
    let Ok(command) = ValidatedCommand::parse(arguments["command"].clone()) else {
        return invalid_arguments();
    };
    let root = match resolver.resolve(requested_root) {
        Ok(root) => root,
        Err(error) => return root_error(error),
    };
    #[cfg(windows)]
    if !admit_windows_root(requested_root, root) {
        crate::index_read::target_sql::trace_target_refusal("root-spelling");
        return error_result("UNSUPPORTED", "Operation is unsupported");
    }
    match propose(root, command, cancellation) {
        Ok(result) => result,
        Err(Failure::ControlInputsUnsafe) => {
            error_result("CONTROL_INPUTS_UNSAFE", "Control inputs are unsafe")
        }
        #[cfg(windows)]
        Err(Failure::ConfigInvalid) => {
            error_result("CONFIG_INVALID", "Semctx configuration is invalid")
        }
        Err(Failure::Unsupported) => error_result("UNSUPPORTED", "Operation is unsupported"),
        Err(Failure::Io) => {
            error_result("IO_ERROR", "Repository data could not be read or written")
        }
        Err(Failure::TooLarge) => response_too_large(),
        Err(Failure::Cancelled) => Value::Null,
        Err(Failure::Internal) => internal_error(),
    }
}

/// Harmonized Windows repository-root admission policy, delegated to
/// `anchored_local_read::windows::admitted_repository_root`.
///
/// Accepts alternate spellings of the exact same ordinary directory (such as
/// case variants or 8.3 runner short names like `RUNNER~1`) when verified by
/// `GetFileInformationByHandle` identity with zero reparse points in the path
/// or any ancestor, while continuing to refuse junctions, directory symlinks,
/// `.`/`..` traversal segments, and non-disk/UNC roots. Downstream reads and
/// publications always use the canonical `resolved` path.
#[cfg(windows)]
fn admit_windows_root(requested_root: &str, resolved: &Path) -> bool {
    if !crate::readiness::ordinary_path(resolved) {
        return false;
    }
    crate::anchored_local_read::windows::admitted_repository_root(Path::new(requested_root))
        .is_some_and(|admitted| admitted == resolved)
}

enum Failure {
    #[cfg(windows)]
    ConfigInvalid,
    ControlInputsUnsafe,
    Unsupported,
    Io,
    Cancelled,
    Internal,
    TooLarge,
}

fn propose(
    root: &Path,
    command: ValidatedCommand,
    cancellation: &Cancellation,
) -> Result<Value, Failure> {
    let (result, _) = propose_text(root, command, cancellation)?;
    Ok(result)
}

fn propose_text(
    root: &Path,
    command: ValidatedCommand,
    cancellation: &Cancellation,
) -> Result<(Value, String), Failure> {
    if cancellation.is_cancelled() {
        return Err(Failure::Cancelled);
    }
    let canonical_root = root.to_str().ok_or(Failure::Unsupported)?;
    let observation = match TargetSqlObservation::read(root) {
        Ok(observation) => observation,
        #[cfg(windows)]
        Err(error) if error.is::<crate::index_read::target_sql::StaleTargetBaseline>() => {
            return Err(Failure::ConfigInvalid);
        }
        Err(_) => {
            #[cfg(windows)]
            crate::index_read::target_sql::trace_target_refusal("observe");
            let status = crate::index_read::mcp_status(root);
            return match status
                .as_ref()
                .and_then(|status| status["verdict"].as_str())
            {
                Some("DIRTY_KNOWN" | "STALE" | "UNSEALED") => Err(Failure::ControlInputsUnsafe),
                _ => Err(Failure::Unsupported),
            };
        }
    };
    let projection = model::project_from_status(command, canonical_root, Some(&observation.status))
        .map_err(|failure| match failure {
            Refusal::ControlInputsUnsafe => Failure::ControlInputsUnsafe,
            Refusal::ControlStateUnavailable | Refusal::OutsideProfile => Failure::Unsupported,
            Refusal::InvalidInput | Refusal::Serialization => Failure::Internal,
        })?;
    let report: Value = serde_json::from_str(&projection.text).map_err(|_| Failure::Internal)?;
    let artifact = &report["artifact"];
    let id = artifact["targetId"]
        .as_str()
        .ok_or(Failure::Internal)?
        .to_owned();
    let revision = artifact["revision"].as_u64().ok_or(Failure::Internal)?;
    let text = projection.text;
    let result = successful_result(report, text.clone());
    if result.to_string().len() > MCP_RESULT_MAX_BYTES {
        return Err(Failure::TooLarge);
    }

    store::publish(
        root,
        &id,
        &format!("r{revision}.target.json"),
        projection.bytes.as_bytes(),
        cancellation,
        || {
            observation
                .revalidate(root)
                .inspect_err(|_| {
                    #[cfg(windows)]
                    crate::index_read::target_sql::trace_target_refusal("prepublication-inputs");
                })
                .map_err(|error| io::Error::other(error.to_string()))
        },
    )
    .map_err(|failure| {
        #[cfg(windows)]
        crate::index_read::target_sql::trace_target_refusal(match failure {
            store::Refusal::Cancelled => "store-cancelled",
            store::Refusal::RevisionExists => "store-collision",
            store::Refusal::OutsideProfile => "store-profile",
            store::Refusal::Unavailable => "store-unavailable",
            store::Refusal::CleanupIncomplete => "store-cleanup",
        });
        match failure {
            store::Refusal::Cancelled => Failure::Cancelled,
            store::Refusal::RevisionExists => Failure::ControlInputsUnsafe,
            store::Refusal::OutsideProfile => Failure::Unsupported,
            store::Refusal::Unavailable | store::Refusal::CleanupIncomplete => Failure::Io,
        }
    })?;
    Ok((result, text))
}

#[cfg(all(test, windows, target_arch = "x86_64"))]
mod windows_root_policy_tests {
    use super::admit_windows_root;
    use std::path::Path;

    #[test]
    fn target_propose_root_policy_matches_admitted_repository_root_matrix() {
        let scratch = tempfile::tempdir().unwrap();
        let canonical =
            semctx_index_publication::canonical_repository_path(scratch.path()).unwrap();
        let target = canonical.join("target");
        let nested = target.join("repo");
        let junction = canonical.join("junction");
        std::fs::create_dir_all(&nested).unwrap();
        let created = std::process::Command::new("cmd.exe")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(&junction)
            .arg(&target)
            .output()
            .unwrap();
        assert!(created.status.success(), "{created:?}");

        // Canonical path is admitted.
        assert!(admit_windows_root(nested.to_str().unwrap(), &nested));

        // Case-variant spelling of the exact same ordinary directory is admitted.
        let case_variant = target.join("REPO");
        assert_ne!(case_variant, nested);
        assert!(admit_windows_root(case_variant.to_str().unwrap(), &nested));

        // Junction itself and any child reached through a junction ancestor are refused.
        assert!(!admit_windows_root(junction.to_str().unwrap(), &target));
        assert!(!admit_windows_root(
            junction.join("repo").to_str().unwrap(),
            &nested
        ));

        // Traversal segments and relative paths are refused.
        assert!(!admit_windows_root(
            nested.join("..").join("repo").to_str().unwrap(),
            &nested
        ));
        assert!(!admit_windows_root(
            Path::new("repo").to_str().unwrap(),
            &nested
        ));
    }
}

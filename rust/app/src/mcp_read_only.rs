use std::ffi::OsStr;
use std::io::{self, Read};
use std::path::Path;

use serde_json::{Value, json};

pub(crate) fn dispatch(operation: &OsStr, root: &Path, request: &OsStr) -> Value {
    if !root.is_absolute() {
        return Value::Null;
    }
    dispatch_read(operation, root, request).unwrap_or(Value::Null)
}

pub(crate) fn preview_worker(operation: &OsStr, root: &Path, request: &OsStr) -> i32 {
    let stdin_request = if (operation == "preview_control_reconcile_diff"
        || operation == "preview_change_verify"
        || operation == "preview_verify_change")
        && request == "--request-stdin"
    {
        match semctx_git_observation::await_start_request(semctx_mcp_stdio::MAX_MESSAGE_BYTES) {
            Ok(bytes) => Some(bytes),
            Err(_) => return 1,
        }
    } else {
        if semctx_git_observation::await_start_ack().is_err() {
            return 1;
        }
        None
    };
    let report = semctx_git_observation::within_isolated_process_group(|| {
        if !root.is_absolute() {
            return None;
        }
        let request = match stdin_request {
            Some(bytes) => serde_json::from_slice::<Value>(&bytes).ok()?,
            None => serde_json::from_str::<Value>(request.to_str()?).ok()?,
        };
        if !request.is_object() {
            return None;
        }
        match operation.to_str()? {
            "semantic_check" => dispatch_read(OsStr::new("semantic_check"), root, OsStr::new("{}")),
            #[cfg(any(
                all(unix, feature = "unix-mcp-transition-authorization-proof"),
                all(windows, feature = "windows-mcp-transition-authorization-proof")
            ))]
            "preview_control_authorize_transition" => Some(
                crate::mcp_dispatch::control_authorize_transition::report(root, &request)
                    .unwrap_or(Value::Null),
            ),
            #[cfg(any(
                all(unix, feature = "unix-mcp-deletion-authorization-proof"),
                all(windows, feature = "windows-mcp-deletion-authorization-proof")
            ))]
            "preview_control_authorize_deletion" => Some(
                crate::mcp_dispatch::control_authorize_deletion::report(root, &request)
                    .unwrap_or(Value::Null),
            ),
            #[cfg(any(
                all(unix, feature = "unix-mcp-step-authorization-proof"),
                all(windows, feature = "windows-mcp-step-authorization-proof")
            ))]
            "preview_control_authorize_step" => Some(
                crate::mcp_dispatch::control_authorize_step::report(root, &request)
                    .unwrap_or(Value::Null),
            ),
            "preview_control_architecture" => {
                crate::mcp_dispatch::control_architecture::report(root, &request)
            }
            "preview_control_impact" => crate::mcp_dispatch::control_impact::report(root, &request),
            "preview_control_explorer" => {
                crate::mcp_dispatch::control_explorer::report(root, &request)
            }
            #[cfg(all(
                feature = "native-only",
                feature = "handoff-explain-preview",
                any(unix, all(windows, feature = "windows-handoff-explain-preview"))
            ))]
            "preview_control_handoff_explain" => {
                crate::semantic_slice::handoff_explain::report(root, &request)
            }
            #[cfg(all(
                feature = "native-only",
                feature = "handoff-explain-preview",
                feature = "resume-v2-preview",
                any(unix, all(windows, feature = "windows-resume-v2-read-proof"))
            ))]
            "preview_control_resume_v2" => crate::semantic_slice::resume_v2::report(root, &request),
            "preview_control_reconcile_diff" => {
                #[cfg(all(unix, feature = "native-only", feature = "reconcile-diff-preview"))]
                if reconcile_workspace_absent(root) {
                    return Some(json!({"readinessError":"CONFIG_NOT_FOUND"}));
                }
                #[cfg(all(
                    windows,
                    feature = "native-only",
                    feature = "windows-reconcile-diff-preview"
                ))]
                let _anchor = semctx_index_write::FirstIndexWorkspace::from_root(root).ok()?;
                use crate::semantic_slice::verify::reconciliation;

                let report = reconciliation::reconcile_clean::clean_report(root, &request);
                #[cfg(all(unix, feature = "native-only", feature = "reconcile-diff-preview"))]
                let report =
                    report.or_else(|| reconciliation::reconcile_dirty::report(root, &request));
                report
            }
            "preview_control_plan_change" => {
                crate::semantic_slice::verify::reconciliation::plan_change::report(root, &request)
            }
            "preview_control_bind_scope" => {
                crate::semantic_slice::verify::reconciliation::bind_scope::worker_report(
                    root, &request,
                )
            }
            "preview_control_plan" => crate::mcp_dispatch::control_plan::report(root, &request),
            "preview_control_graph" => crate::mcp_dispatch::control_graph::report(root),
            "preview_control_coverage" => {
                crate::mcp_dispatch::control_coverage::report(root, &request)
            }
            "preview_control_traversal" => {
                crate::mcp_dispatch::control_traversal::report(root, &request)
            }
            "preview_control_trace" => crate::mcp_dispatch::control_trace::report(root, &request),
            "preview_control_explain" => {
                crate::mcp_dispatch::control_explain::report(root, &request)
            }
            "preview_control_status" | "preview_control_status_typescript" => {
                let status = unavailable_control_status(root)
                    .or_else(|| crate::index_read::mcp_status(root));
                #[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
                let status = status.or_else(|| {
                    crate::index_read::mcp_python_workspace(root).map(|observed| observed.status)
                });
                #[cfg(all(unix, feature = "rust-ordinary-record-preview"))]
                let status = status.or_else(|| {
                    let observed = crate::index_rust_first::observe_ordinary_recorded_reads(root)?;
                    crate::index_read::status_report(observed.seal).ok()
                });
                #[cfg(any(
                    all(
                        target_os = "macos",
                        target_arch = "aarch64",
                        feature = "typescript-v8-darwin-flat-test-record-preview"
                    ),
                    all(
                        target_os = "linux",
                        target_arch = "aarch64",
                        feature = "typescript-v8-linux-arm64-flat-test-read-preview"
                    ),
                    all(
                        target_os = "linux",
                        target_arch = "x86_64",
                        feature = "typescript-v8-linux-x64-flat-test-read-preview"
                    )
                ))]
                let status = status.or_else(|| {
                    if operation != "preview_control_status_typescript" {
                        return None;
                    }
                    crate::index_typescript_status::flat_test::mcp_status(root)
                });
                #[cfg(all(
                    windows,
                    target_arch = "x86_64",
                    feature = "typescript-v8-windows-flat-test-read-preview"
                ))]
                let status = status.or_else(|| {
                    if operation != "preview_control_status_typescript" {
                        return None;
                    }
                    crate::index_typescript_status::windows_flat::mcp_status(root)
                });
                #[cfg(all(feature = "native-only", any(unix, windows)))]
                let status = status.or_else(|| Some(crate::index_repository::mcp_status(root)));
                status
            }
            "preview_semantic_inspect" => {
                crate::semantic_inspect::mcp_report(root, request["id"].as_str()?)
            }
            "preview_change_verify" => {
                let id = request["changeId"].as_str()?;
                if let Some(diff) = request["gitDiff"].as_str() {
                    crate::semantic_slice::verify::report_with_provided_diff(root, id, diff)
                } else if request["providedBlank"] == true {
                    crate::semantic_slice::verify::report_with_provided_diff(root, id, "")
                } else {
                    crate::semantic_slice::verify::report(root, id)
                }
            }
            "preview_semantic_resume" => crate::semantic_resume::mcp_report(root),
            "preview_semantic_slice" => crate::semantic_slice::mcp_slice(root, &request),
            "preview_verify_change" => verify_change_report(root, &request),
            "preview_cli_compatibility" => crate::mcp_dispatch::cli_compatibility::report(),
            "preview_index_health" | "preview_index_health_typescript" => {
                let health = unavailable_report("index-health", root)
                    .or_else(|| crate::index_read::mcp_index_health(root));
                #[cfg(all(unix, feature = "python-workspace-unflagged-preview"))]
                let health =
                    health.or_else(|| crate::index_read::mcp_python_workspace_health(root));
                #[cfg(all(unix, feature = "rust-ordinary-record-preview"))]
                let health = health.or_else(|| {
                    let observed = crate::index_rust_first::observe_ordinary_recorded_reads(root)?;
                    let status = crate::index_read::status_report(observed.seal).ok()?;
                    crate::index_read::ordinary_rust_index_health(&status, &observed.plane).ok()
                });
                #[cfg(any(
                    all(
                        target_os = "macos",
                        target_arch = "aarch64",
                        feature = "typescript-v8-darwin-flat-test-record-preview"
                    ),
                    all(
                        target_os = "linux",
                        target_arch = "aarch64",
                        feature = "typescript-v8-linux-arm64-flat-test-read-preview"
                    ),
                    all(
                        target_os = "linux",
                        target_arch = "x86_64",
                        feature = "typescript-v8-linux-x64-flat-test-read-preview"
                    )
                ))]
                let health = health.or_else(|| {
                    if operation != "preview_index_health_typescript" {
                        return None;
                    }
                    crate::index_typescript_status::flat_test::mcp_index_health(root)
                });
                #[cfg(all(
                    windows,
                    target_arch = "x86_64",
                    feature = "typescript-v8-windows-flat-test-read-preview"
                ))]
                let health = health.or_else(|| {
                    if operation != "preview_index_health_typescript" {
                        return None;
                    }
                    crate::index_typescript_status::windows_flat::mcp_index_health(root)
                });
                match health {
                    Some(health) => {
                        semctx_index_health_projection::project_index_health_data(health, request)
                            .ok()
                    }
                    None => {
                        #[cfg(all(feature = "native-only", any(unix, windows)))]
                        {
                            Some(crate::index_repository::mcp_health(root, request))
                        }
                        #[cfg(not(all(feature = "native-only", any(unix, windows))))]
                        {
                            None
                        }
                    }
                }
            }
            _ => None,
        }
    });
    let Ok(report) = report else {
        return 1;
    };
    println!("{}", report.unwrap_or(Value::Null));
    0
}

fn dispatch_read(operation: &OsStr, root: &Path, request: &OsStr) -> Option<Value> {
    const MAX_OBSERVATION_BYTES: u64 = 512 * 1024;
    let request = if operation == "cli_compatibility" && request == "--stdin" {
        let mut bytes = Vec::new();
        io::stdin()
            .take(MAX_OBSERVATION_BYTES + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes.len() as u64 > MAX_OBSERVATION_BYTES {
            return None;
        }
        serde_json::from_slice::<Value>(&bytes).ok()?
    } else {
        serde_json::from_str::<Value>(request.to_str()?).ok()?
    };
    if !request.is_object() {
        return None;
    }
    match operation.to_str()? {
        "cli_compatibility" => project_cli_compatibility(&request),
        "semantic_check" => {
            if let Some((report, _)) = crate::semantic_check::check_at(root) {
                return serde_json::from_str(&report).ok();
            }
            #[cfg(all(feature = "native-only", any(unix, windows)))]
            return Some(crate::semantic_check::general::mcp_report(root));
            #[cfg(not(all(feature = "native-only", any(unix, windows))))]
            None
        }
        "control_status" => unavailable_control_status(root),
        "index_health" => {
            let health = unavailable_report("index-health", root)?;
            semctx_index_health_projection::project_index_health_data(health, request)
                .ok()?
                .as_object_mut()?
                .shift_remove("report")
        }
        _ => None,
    }
}

#[cfg(all(unix, feature = "native-only", feature = "reconcile-diff-preview"))]
fn reconcile_workspace_absent(root: &Path) -> bool {
    use rustix::fs::{AtFlags, statat};
    use rustix::io::Errno;

    crate::anchored_local_read::open_nofollow_directory_chain(root).is_ok_and(|directories| {
        directories.last().is_some_and(|parent| {
            matches!(
                statat(parent, ".semctx", AtFlags::SYMLINK_NOFOLLOW),
                Err(Errno::NOENT)
            )
        })
    })
}

fn verify_change_report(root: &Path, request: &Value) -> Option<Value> {
    if let Some(diff) = request["gitDiff"].as_str() {
        #[cfg(all(unix, feature = "python-index-first-record-preview"))]
        {
            use sha2::{Digest, Sha256};

            let digest = format!("{:x}", Sha256::digest(diff.as_bytes()));
            if let Some(report) = crate::verify_clean::provided_python_report(root, &digest) {
                return Some(report);
            }
        }
        #[cfg(unix)]
        if let Some(report) = crate::verify_clean::provided_sql_report(root, diff) {
            return Some(report);
        }
        #[cfg(all(unix, feature = "rust-ordinary-record-preview"))]
        if let Some(report) = crate::index_rust_first::provided_rust_report(root, diff.as_bytes()) {
            return Some(report);
        }
        #[cfg(all(feature = "native-only", any(unix, windows)))]
        {
            let _ = diff;
            return Some(crate::index_repository::mcp_verify(root, request));
        }
        #[cfg(not(all(feature = "native-only", any(unix, windows))))]
        {
            let _ = diff;
            return Some(json!({"readinessError":"UNSUPPORTED"}));
        }
    }
    if let Some(status) = unavailable_control_status(root) {
        let code = match status["reasons"][0].as_str()? {
            "REPOSITORY_NOT_INITIALIZED" => "CONFIG_NOT_FOUND",
            "REPOSITORY_NOT_INDEXED" => "REPO_NOT_INDEXED",
            _ => return None,
        };
        return Some(json!({ "readinessError": code }));
    }
    if let Some(crate::verify_clean::Outcome::Report { stdout, .. }) = crate::verify_clean::run(&[
        "verify".into(),
        "diff".into(),
        "--json".into(),
        "--root".into(),
        root.as_os_str().into(),
    ]) {
        return serde_json::from_str(&stdout).ok();
    }
    #[cfg(all(unix, feature = "rust-ordinary-record-preview"))]
    if let Some(observed) = crate::index_rust_first::observe_ordinary_recorded_reads(root) {
        return Some(observed.verification);
    }
    #[cfg(all(feature = "native-only", any(unix, windows)))]
    if true {
        return Some(crate::index_repository::mcp_verify(root, request));
    }
    use semctx_index_snapshot::ReadinessError;
    let code = match semctx_index_snapshot::read_checkpointed_index_health_snapshot(root) {
        Err(ReadinessError::ConfigNotFound) => "CONFIG_NOT_FOUND",
        Err(ReadinessError::RepoNotIndexed) => "REPO_NOT_INDEXED",
        Err(ReadinessError::ConfigInvalid) => "CONFIG_INVALID",
        _ => return None,
    };
    Some(json!({ "readinessError": code }))
}

pub(crate) fn unavailable_control_status(root: &Path) -> Option<Value> {
    let status = unavailable_report("status", root)?;
    let explanation = status["explanation"].get(0)?;
    Some(json!({
        "schemaVersion": status["schemaVersion"],
        "kind": status["kind"],
        "basis": status["basis"],
        "verdict": status["verdict"],
        "canRunHighRiskControl": status["canRunHighRiskControl"],
        "reasons": status["reasons"],
        "freshnessSeal": status["freshnessSeal"],
        "explanation": [{
            "reason": explanation["reason"],
            "code": explanation["code"],
            "detail": explanation["detail"],
            "remedy": explanation["remedy"]
        }]
    }))
}

fn unavailable_report(command: &str, root: &Path) -> Option<Value> {
    let report = crate::readiness::unavailable_report(&[
        command.into(),
        "--json".into(),
        "--root".into(),
        root.as_os_str().into(),
    ])?;
    serde_json::from_str(&report).ok()
}

pub(crate) fn project_cli_compatibility(request: &Value) -> Option<Value> {
    let required = request["requiredVersion"].as_str()?;
    let observation = request["observation"].as_object()?;
    let kind = observation.get("kind")?.as_str()?;
    let (found, version, compatible, reason) = match kind {
        "not_found" => (false, None, false, "CLI_NOT_FOUND"),
        "lookup_failed" => (false, None, false, "CLI_PROBE_FAILED"),
        "probe_failed" => (true, None, false, "CLI_PROBE_FAILED"),
        "execution" => {
            let timed_out = observation.get("timedOut")?.as_bool()?;
            let stdout = observation.get("stdout")?.as_str()?;
            let status = observation.get("exitCode")?;
            if !status.is_null() && status.as_i64().is_none() {
                return None;
            }
            if timed_out {
                (true, None, false, "CLI_PROBE_TIMEOUT")
            } else if status.as_i64() != Some(0) {
                (true, None, false, "CLI_PROBE_FAILED")
            } else {
                let version = stdout.trim_matches(ecmascript_trim_character);
                if !valid_version(version) {
                    (true, None, false, "CLI_VERSION_MALFORMED")
                } else if version == required {
                    (true, Some(version), true, "CLI_VERSION_COMPATIBLE")
                } else {
                    (true, Some(version), false, "CLI_VERSION_MISMATCH")
                }
            }
        }
        _ => return None,
    };
    Some(json!({
        "schemaVersion": 1,
        "kind": "cli_compatibility",
        "found": found,
        "version": version,
        "requiredVersion": required,
        "compatible": compatible,
        "reason": reason,
        "upgradeCommand": format!("bun install -g semctx@{required}")
    }))
}

pub(crate) fn ecmascript_trim_character(ch: char) -> bool {
    matches!(
        ch,
        '\u{0009}'..='\u{000d}' | '\u{0020}' | '\u{00a0}' | '\u{1680}' |
        '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' |
        '\u{205f}' | '\u{3000}' | '\u{feff}'
    )
}

fn valid_version(version: &str) -> bool {
    let release = match version.split_once('+') {
        Some((release, build)) if build.split('.').all(valid_identifier) => release,
        Some(_) => return false,
        None => version,
    };
    let core = match release.split_once('-') {
        Some((core, prerelease))
            if prerelease.split('.').all(|identifier| {
                valid_identifier(identifier)
                    && (!identifier.bytes().all(|byte| byte.is_ascii_digit())
                        || valid_numeric(identifier))
            }) =>
        {
            core
        }
        Some(_) => return false,
        None => release,
    };
    let mut parts = core.split('.');
    (0..3).all(|_| parts.next().is_some_and(valid_numeric)) && parts.next().is_none()
}

fn valid_identifier(identifier: &str) -> bool {
    !identifier.is_empty()
        && identifier
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

fn valid_numeric(number: &str) -> bool {
    !number.is_empty()
        && (number.len() == 1 || !number.starts_with('0'))
        && number.bytes().all(|byte| byte.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::project_cli_compatibility;
    use serde_json::json;

    #[test]
    fn projects_cli_compatibility_without_exposing_an_executable_path() {
        let project = |observation| {
            project_cli_compatibility(&json!({"requiredVersion":"0.4.5","observation":observation}))
        };
        let observed = |stdout: &str, exit_code, timed_out| json!({"kind":"execution","stdout":stdout,"exitCode":exit_code,"timedOut":timed_out});
        for (observation, found, version, compatible, reason) in [
            (
                json!({"kind":"not_found"}),
                false,
                None,
                false,
                "CLI_NOT_FOUND",
            ),
            (
                json!({"kind":"lookup_failed"}),
                false,
                None,
                false,
                "CLI_PROBE_FAILED",
            ),
            (
                json!({"kind":"probe_failed"}),
                true,
                None,
                false,
                "CLI_PROBE_FAILED",
            ),
            (
                observed("0.4.5", Some(7), false),
                true,
                None,
                false,
                "CLI_PROBE_FAILED",
            ),
            (
                observed("", None, true),
                true,
                None,
                false,
                "CLI_PROBE_TIMEOUT",
            ),
            (
                observed("\u{feff}\u{a0}0.4.5\u{2028}", Some(0), false),
                true,
                Some("0.4.5"),
                true,
                "CLI_VERSION_COMPATIBLE",
            ),
            (
                observed("184467440737095516160.1.0-rc.2+local", Some(0), false),
                true,
                Some("184467440737095516160.1.0-rc.2+local"),
                false,
                "CLI_VERSION_MISMATCH",
            ),
            (
                observed("01.1.0", Some(0), false),
                true,
                None,
                false,
                "CLI_VERSION_MALFORMED",
            ),
            (
                observed("1.1.0-01", Some(0), false),
                true,
                None,
                false,
                "CLI_VERSION_MALFORMED",
            ),
            (
                observed("1.1.0\n2.2.0", Some(0), false),
                true,
                None,
                false,
                "CLI_VERSION_MALFORMED",
            ),
            (
                observed("\u{0085}0.4.5", Some(0), false),
                true,
                None,
                false,
                "CLI_VERSION_MALFORMED",
            ),
        ] {
            assert_eq!(
                project(observation),
                Some(json!({
                    "schemaVersion": 1,
                    "kind": "cli_compatibility",
                    "found": found,
                    "version": version,
                    "requiredVersion": "0.4.5",
                    "compatible": compatible,
                    "reason": reason,
                    "upgradeCommand": "bun install -g semctx@0.4.5",
                }))
            );
        }
        assert!(project(json!({"kind":"unknown"})).is_none());
        assert!(
            project(json!({"kind":"execution","stdout":0,"exitCode":0,"timedOut":false})).is_none()
        );
    }
}

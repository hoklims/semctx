use std::io;
use std::path::Path;
use std::time::Instant;

use semctx_mcp_root::RepositoryRootResolver;
use semctx_mcp_stdio::Cancellation;
use serde_json::{Value, json};

use super::agent_lifecycle;
use super::altitude_authority;
use super::arguments::{
    input_within_public_budget, preflight_budget, valid_health_arguments, valid_inspect_arguments,
    valid_prepare_task_arguments, valid_slice_arguments,
};
#[cfg(feature = "mcp-verify-authorization-proof")]
use super::authorization_verifier;
use super::binding_input;
use super::catalogue::{Tool, resolve_tool};
#[cfg(any(
    all(unix, feature = "unix-mcp-deletion-authorization-proof"),
    all(windows, feature = "windows-mcp-deletion-authorization-proof")
))]
use super::control::control_authorize_deletion;
#[cfg(any(
    all(unix, feature = "unix-mcp-step-authorization-proof"),
    all(windows, feature = "windows-mcp-step-authorization-proof")
))]
use super::control::control_authorize_step;
#[cfg(any(
    all(unix, feature = "unix-mcp-transition-authorization-proof"),
    all(windows, feature = "windows-mcp-transition-authorization-proof")
))]
use super::control::control_authorize_transition;
#[cfg(any(
    all(unix, feature = "unix-mcp-control-handoff-capture-proof"),
    all(windows, feature = "windows-control-handoff-capture-proof")
))]
use super::control::control_handoff_capture;
use super::control::{
    control_architecture, control_coverage, control_explain, control_explorer, control_frame_task,
    control_impact, control_plan, control_trace, control_traversal,
};
use super::planning_input;
use super::reconciliation_input;
use super::response::{
    MCP_RESULT_MAX_BYTES, PREFLIGHT_DEFAULT_MS, bounded_report, canonical_control_result,
    error_result, health_error, health_result, health_timeout, internal_error, invalid_arguments,
    ordinary_result, response_too_large, root_error, status_timeout,
};
#[cfg(any(
    all(
        any(target_os = "linux", target_os = "macos"),
        feature = "unix-mcp-target-propose-proof"
    ),
    all(
        windows,
        target_arch = "x86_64",
        feature = "windows-mcp-target-propose-proof"
    )
))]
use super::target_propose;

pub(crate) fn dispatch_tool(
    resolver: &mut RepositoryRootResolver,
    name: &str,
    arguments: Value,
    cancellation: &Cancellation,
) -> Option<Value> {
    #[cfg(any(
        all(unix, feature = "unix-mcp-control-handoff-capture-proof"),
        all(windows, feature = "windows-control-handoff-capture-proof")
    ))]
    if name == "semctx_control_handoff" {
        return Some(control_handoff_capture::call(
            resolver,
            &arguments,
            cancellation,
        ));
    }

    #[cfg(feature = "mcp-verify-authorization-proof")]
    if name == "semctx_control_verify_authorization" {
        return Some(authorization_verifier::call(&arguments));
    }

    #[cfg(any(
        all(
            any(target_os = "linux", target_os = "macos"),
            feature = "unix-mcp-target-propose-proof"
        ),
        all(
            windows,
            target_arch = "x86_64",
            feature = "windows-mcp-target-propose-proof"
        )
    ))]
    if name == "semctx_control_target_propose" {
        return Some(target_propose::call(resolver, &arguments, cancellation));
    }
    #[cfg(any(
        all(unix, feature = "unix-mcp-transition-authorization-proof"),
        all(windows, feature = "windows-mcp-transition-authorization-proof")
    ))]
    if name == "control_authorize_transition" {
        return Some(control_authorize_transition::call(
            resolver,
            &arguments,
            cancellation,
        ));
    }
    #[cfg(any(
        all(unix, feature = "unix-mcp-deletion-authorization-proof"),
        all(windows, feature = "windows-mcp-deletion-authorization-proof")
    ))]
    if name == "control_authorize_deletion" {
        return Some(control_authorize_deletion::call(
            resolver,
            &arguments,
            cancellation,
        ));
    }
    #[cfg(any(
        all(unix, feature = "unix-mcp-step-authorization-proof"),
        all(windows, feature = "windows-mcp-step-authorization-proof")
    ))]
    if name == "control_authorize_step" {
        return Some(control_authorize_step::call(
            resolver,
            &arguments,
            cancellation,
        ));
    }
    let operation = resolve_tool(name)?;
    Some(call(resolver, operation, &arguments, cancellation))
}

pub(crate) fn call(
    resolver: &mut RepositoryRootResolver,
    tool: Tool,
    arguments: &Value,
    cancellation: &Cancellation,
) -> Value {
    #[cfg(any(
        all(unix, feature = "native-only", feature = "unix-mcp-change-open-proof"),
        all(windows, feature = "windows-mcp-change-open-proof")
    ))]
    if tool == Tool::ChangeOpen && !crate::change_open::valid_agent_shape(arguments) {
        return invalid_arguments();
    }
    #[cfg(any(
        all(unix, feature = "unix-mcp-legacy-handoff-proof"),
        all(windows, feature = "windows-mcp-legacy-handoff-proof")
    ))]
    if tool == Tool::LegacyHandoff && arguments.get("note").is_some_and(|note| !note.is_string()) {
        return invalid_arguments();
    }
    #[cfg(any(
        all(unix, feature = "unix-mcp-change-update-proof"),
        all(windows, feature = "windows-mcp-change-update-proof")
    ))]
    if tool == Tool::ChangeUpdate
        && !crate::semantic_slice::change_update::valid_mcp_shape(arguments)
    {
        return invalid_arguments();
    }
    #[cfg(any(
        all(unix, feature = "native-only", feature = "unix-mcp-change-close-proof"),
        all(windows, feature = "windows-mcp-change-close-proof")
    ))]
    let close_change_id = if tool == Tool::ChangeClose {
        let Some(id) = arguments["id"].as_str().filter(|id| !id.is_empty()) else {
            return invalid_arguments();
        };
        if arguments
            .get("superseded")
            .is_some_and(|value| !value.is_boolean())
            || arguments
                .get("gitDiff")
                .is_some_and(|value| !value.is_string())
        {
            return invalid_arguments();
        }
        Some(id)
    } else {
        None
    };
    let Some(requested_root) = arguments["repositoryRoot"]
        .as_str()
        .filter(|root| Path::new(root).has_root())
    else {
        return invalid_arguments();
    };
    if !input_within_public_budget(arguments)
        || (tool == Tool::ControlPlanChange && !planning_input::valid(&arguments["command"]))
        || (tool == Tool::ControlBindScope && !binding_input::valid(&arguments["command"]))
        || (tool == Tool::ControlTrace && !control_trace::valid_arguments(arguments))
        || (tool == Tool::ControlArchitecture && !control_architecture::valid_target(arguments))
        || (tool == Tool::ControlPlan && !control_plan::valid_arguments(arguments))
        || (tool == Tool::ControlExplorer && !control_explorer::valid_arguments(arguments))
        || (tool == Tool::ControlImpact && !control_impact::valid_arguments(arguments))
        || (tool == Tool::ControlCoverage && !control_coverage::valid_request(arguments))
        || (tool == Tool::ControlTraversal && !control_traversal::valid_request(arguments))
        || (tool == Tool::ControlExplain && !control_explain::valid_arguments(arguments))
        || (tool == Tool::IndexHealth && !valid_health_arguments(arguments))
        || (tool == Tool::Inspect && !valid_inspect_arguments(arguments))
        || (tool == Tool::SemanticInspect && arguments["id"].as_str().is_none_or(str::is_empty))
        || (tool == Tool::ChangeVerify
            && (arguments["changeId"].as_str().is_none_or(str::is_empty)
                || arguments
                    .get("gitDiff")
                    .is_some_and(|diff| !diff.is_string())))
        || (tool == Tool::SemanticSlice && !valid_slice_arguments(arguments))
        || (tool == Tool::PrepareTask && !valid_prepare_task_arguments(arguments))
        || (tool == Tool::Setup
            && ["confirm", "polyglot"]
                .iter()
                .any(|key| arguments.get(*key).is_some_and(|value| !value.is_boolean())))
        || (tool == Tool::VerifyChange
            && arguments
                .get("gitDiff")
                .is_some_and(|diff| !diff.is_string()))
    {
        return invalid_arguments();
    }
    #[cfg(all(
        feature = "native-only",
        feature = "handoff-explain-preview",
        any(unix, all(windows, feature = "windows-handoff-explain-preview"))
    ))]
    if tool == Tool::HandoffExplain
        && !crate::semantic_slice::handoff_explain::valid_arguments(arguments)
    {
        return invalid_arguments();
    }
    #[cfg(all(
        feature = "native-only",
        feature = "handoff-explain-preview",
        feature = "resume-v2-preview",
        any(unix, all(windows, feature = "windows-resume-v2-read-proof"))
    ))]
    if tool == Tool::ResumeV2 && !crate::semantic_slice::resume_v2::valid_arguments(arguments) {
        return invalid_arguments();
    }
    #[cfg(all(windows, feature = "windows-resume-v2-read-proof"))]
    let _resume_anchor = if tool == Tool::ResumeV2 {
        let raw = Path::new(requested_root);
        let anchor = raw
            .is_absolute()
            .then(|| semctx_index_write::FirstIndexWorkspace::from_root(raw))
            .and_then(Result::ok);
        if anchor.is_none()
            || !crate::anchored_local_read::windows::read_bounded(
                raw,
                &[".semctx"],
                "config.json",
                1024 * 1024,
            )
            .is_ok_and(|config| config.is_some())
        {
            return error_result("UNSUPPORTED", "Operation is unsupported");
        }
        anchor
    } else {
        None
    };
    let reconcile_admission = if tool == Tool::ControlReconcileDiff {
        let admission = reconciliation_input::admit(&arguments["input"]);
        if matches!(admission, reconciliation_input::Admission::Invalid) {
            return invalid_arguments();
        }
        Some(admission)
    } else {
        None
    };
    let frame_command = if tool == Tool::ControlFrameTask {
        let projected = control_frame_task::project_command(&arguments["command"]);
        if matches!(projected, control_frame_task::FrameCommand::Invalid) {
            return invalid_arguments();
        }
        Some(projected)
    } else {
        None
    };
    if tool == Tool::AgentLifecycle {
        let Some(request) = agent_lifecycle::Request::parse(arguments) else {
            return invalid_arguments();
        };
        let root = match resolver.resolve(requested_root) {
            Ok(root) => root,
            Err(error) => return root_error(error),
        };
        return match request.evaluate(root) {
            Ok(report) => ordinary_result(report),
            Err(agent_lifecycle::RepositoryError::InvalidRoot) => {
                error_result("INVALID_TASK_INPUT", "Tool input is invalid")
            }
            Err(agent_lifecycle::RepositoryError::ConfigInvalid) => {
                error_result("CONFIG_INVALID", "Semctx configuration is invalid")
            }
            Err(agent_lifecycle::RepositoryError::Internal) => internal_error(),
        };
    }
    let altitude = if tool == Tool::AltitudeAuthority {
        let Some(altitude) = altitude_authority::Altitude::parse(&arguments["requiredAltitude"])
        else {
            return invalid_arguments();
        };
        Some(altitude)
    } else {
        None
    };
    let budget = if !matches!(tool, Tool::ControlStatus | Tool::IndexHealth) {
        PREFLIGHT_DEFAULT_MS
    } else {
        let Some(budget) = preflight_budget(arguments.get("budgetMs")) else {
            return invalid_arguments();
        };
        budget
    };
    let root = match resolver.resolve(requested_root) {
        Ok(root) => root,
        Err(error) => return root_error(error),
    };
    if matches!(
        reconcile_admission,
        Some(reconciliation_input::Admission::Unsupported)
    ) {
        return error_result("UNSUPPORTED", "Operation is unsupported");
    }
    #[cfg(all(
        windows,
        feature = "native-only",
        feature = "windows-reconcile-diff-preview"
    ))]
    let _reconcile_anchor = if tool == Tool::ControlReconcileDiff {
        match semctx_index_write::FirstIndexWorkspace::from_root(root) {
            Ok(anchor) => Some(anchor),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return error_result("CONFIG_NOT_FOUND", "Semctx configuration was not found");
            }
            Err(_) => return error_result("UNSUPPORTED", "Operation is unsupported"),
        }
    } else {
        None
    };
    #[cfg(any(
        all(unix, feature = "native-only", feature = "unix-mcp-change-open-proof"),
        all(windows, feature = "windows-mcp-change-open-proof")
    ))]
    if tool == Tool::ChangeOpen {
        if Path::new(requested_root) != root
            || !crate::readiness::ordinary_path(Path::new(requested_root))
        {
            return error_result("UNSUPPORTED", "Operation is unsupported");
        }
        use crate::change_open::{PreflightError, open_agent};
        #[cfg(unix)]
        let opened = open_agent(root, arguments, || cancellation.is_cancelled());
        #[cfg(windows)]
        let opened = open_agent(root, arguments, |publish| {
            cancellation
                .publish_if_active(publish)
                .unwrap_or_else(|| Err(io::Error::from(io::ErrorKind::Interrupted)))
        });
        return match opened {
            Ok(contract) => ordinary_result(contract),
            Err(PreflightError::Unsupported) => {
                error_result("UNSUPPORTED", "Operation is unsupported")
            }
            #[cfg(unix)]
            Err(PreflightError::Named { message, .. }) => error_result("CONFIG_INVALID", &message),
            #[cfg(windows)]
            Err(PreflightError::Named { .. }) => {
                error_result("UNSUPPORTED", "Operation is unsupported")
            }
            #[cfg(unix)]
            Err(PreflightError::Publication(_)) => {
                error_result("STORE_ERROR", "Repository state is unavailable")
            }
            #[cfg(windows)]
            Err(PreflightError::Publication(_)) => internal_error(),
        };
    }
    #[cfg(any(
        all(unix, feature = "unix-mcp-legacy-handoff-proof"),
        all(windows, feature = "windows-mcp-legacy-handoff-proof")
    ))]
    if tool == Tool::LegacyHandoff {
        if Path::new(requested_root) != root
            || !crate::readiness::ordinary_path(Path::new(requested_root))
        {
            return error_result("UNSUPPORTED", "Operation is unsupported");
        }
        use crate::semantic_handoff::PreflightError;
        return match crate::semantic_handoff::capture_mcp(
            root,
            arguments["note"].as_str().unwrap_or_default(),
            cancellation,
        ) {
            Ok(capsule) => ordinary_result(capsule),
            Err(PreflightError::Unsupported) => {
                error_result("UNSUPPORTED", "Operation is unsupported")
            }
            Err(PreflightError::Named { .. }) => {
                error_result("CONFIG_INVALID", "Semctx configuration is invalid")
            }
            Err(PreflightError::Publication(_)) => internal_error(),
        };
    }
    #[cfg(any(
        all(unix, feature = "unix-mcp-change-update-proof"),
        all(windows, feature = "windows-mcp-change-update-proof")
    ))]
    if tool == Tool::ChangeUpdate {
        if Path::new(requested_root) != root
            || !crate::readiness::ordinary_path(Path::new(requested_root))
        {
            return error_result("UNSUPPORTED", "Operation is unsupported");
        }
        return match crate::semantic_slice::change_update::mcp_report(root, arguments, |publish| {
            cancellation
                .publish_if_active(publish)
                .unwrap_or_else(|| Err(io::Error::from(io::ErrorKind::Interrupted)))
        }) {
            Some(Ok(report)) => ordinary_result(report),
            Some(Err("INVALID_TASK_INPUT")) => {
                error_result("INVALID_TASK_INPUT", "Tool input is invalid")
            }
            Some(Err(_)) => internal_error(),
            None => error_result("UNSUPPORTED", "Operation is unsupported"),
        };
    }
    if tool == Tool::Setup {
        use crate::setup_native::mcp::{Failure, report};
        let confirm = arguments["confirm"] == true;
        let polyglot = arguments["polyglot"] == true;
        return match report(root, confirm, polyglot, || !cancellation.is_cancelled()) {
            Ok(report) => ordinary_result(report),
            Err(Failure::ConfigInvalid) => {
                error_result("CONFIG_INVALID", "Semctx configuration is invalid")
            }
            Err(Failure::Unsupported) => error_result("UNSUPPORTED", "Operation is unsupported"),
            #[cfg(feature = "native-only")]
            Err(Failure::Store) => error_result("STORE_ERROR", "Repository state is unavailable"),
        };
    }
    if tool == Tool::PrepareTask {
        return prepare_task_result(root, arguments);
    }
    if tool == Tool::Inspect {
        return inspect_result(root, arguments);
    }
    #[cfg(any(
        all(unix, feature = "native-only", feature = "unix-mcp-change-close-proof"),
        all(windows, feature = "windows-mcp-change-close-proof")
    ))]
    if let Some(id) = close_change_id {
        use crate::semantic_slice::change_verify_cli::{CloseMode, mcp_close_ordinary};
        let mode = if arguments["superseded"] == true {
            CloseMode::Superseded
        } else {
            CloseMode::Verified
        };
        if (matches!(mode, CloseMode::Verified) && arguments.get("gitDiff").is_some())
            || Path::new(requested_root) != root
            || !crate::readiness::ordinary_path(Path::new(requested_root))
        {
            return error_result("UNSUPPORTED", "Operation is unsupported");
        }
        return match mcp_close_ordinary(root, id, mode, cancellation) {
            Some(Ok(contract)) => ordinary_result(contract),
            Some(Err("INVALID_TASK_INPUT")) => {
                error_result("INVALID_TASK_INPUT", "Tool input is invalid")
            }
            Some(Err("STORE_ERROR")) => {
                error_result("STORE_ERROR", "Repository state is unavailable")
            }
            Some(Err(_)) => internal_error(),
            None => error_result("UNSUPPORTED", "Operation is unsupported"),
        };
    }
    if tool == Tool::ChangeVerify {
        let provided = arguments["gitDiff"].as_str();
        let nonblank = provided.filter(|diff| {
            !diff
                .trim_matches(crate::mcp_read_only::ecmascript_trim_character)
                .is_empty()
        });
        if cfg!(not(unix)) && nonblank.is_some() {
            return error_result("UNSUPPORTED", "Operation is unsupported");
        }
        let request = json!({
            "changeId": arguments["changeId"], "gitDiff": nonblank,
            "providedBlank": provided.is_some() && nonblank.is_none(),
        });
        return match bounded_report(
            "preview_change_verify",
            root,
            &request,
            budget,
            MCP_RESULT_MAX_BYTES,
            cancellation,
        ) {
            Ok(report) if report.is_null() => {
                error_result("UNSUPPORTED", "Operation is unsupported")
            }
            Ok(report) if report["readinessError"] == "INVALID_TASK_INPUT" => {
                error_result("INVALID_TASK_INPUT", "Tool input is invalid")
            }
            Ok(report) if report["readinessError"] == "CONFIG_INVALID" => {
                error_result("CONFIG_INVALID", "Semctx configuration is invalid")
            }
            Ok(report) => ordinary_result(report),
            Err(error) if error.kind() == io::ErrorKind::FileTooLarge => response_too_large(),
            Err(_) => internal_error(),
        };
    }
    #[cfg(all(
        feature = "native-only",
        feature = "handoff-explain-preview",
        any(unix, all(windows, feature = "windows-handoff-explain-preview"))
    ))]
    if tool == Tool::HandoffExplain {
        return match bounded_report(
            "preview_control_handoff_explain",
            root,
            &arguments["request"],
            budget,
            MCP_RESULT_MAX_BYTES,
            cancellation,
        ) {
            Ok(report) if report.is_null() => {
                error_result("UNSUPPORTED", "Operation is unsupported")
            }
            Ok(report) => canonical_control_result(report),
            Err(error) if error.kind() == io::ErrorKind::FileTooLarge => response_too_large(),
            Err(_) => internal_error(),
        };
    }
    #[cfg(all(
        feature = "native-only",
        feature = "handoff-explain-preview",
        feature = "resume-v2-preview",
        any(unix, all(windows, feature = "windows-resume-v2-read-proof"))
    ))]
    if tool == Tool::ResumeV2 {
        return match bounded_report(
            "preview_control_resume_v2",
            root,
            &arguments["request"],
            budget,
            MCP_RESULT_MAX_BYTES,
            cancellation,
        ) {
            Ok(report) if report.is_null() => {
                error_result("UNSUPPORTED", "Operation is unsupported")
            }
            Ok(report) => canonical_control_result(report),
            Err(error) if error.kind() == io::ErrorKind::FileTooLarge => response_too_large(),
            Err(_) => internal_error(),
        };
    }
    if matches!(
        tool,
        Tool::ControlBindScope
            | Tool::ControlFrameTask
            | Tool::ControlPlanChange
            | Tool::ControlReconcileDiff
    ) {
        let command = match &frame_command {
            Some(control_frame_task::FrameCommand::Binding(command)) => command,
            Some(control_frame_task::FrameCommand::Unsupported) => {
                return error_result("UNSUPPORTED", "Operation is unsupported");
            }
            Some(control_frame_task::FrameCommand::Invalid) => return invalid_arguments(),
            None if tool == Tool::ControlReconcileDiff => &arguments["input"]["planningBundle"],
            None => &arguments["command"],
        };
        return match bounded_report(
            match tool {
                Tool::ControlPlanChange => "preview_control_plan_change",
                Tool::ControlReconcileDiff => "preview_control_reconcile_diff",
                _ => "preview_control_bind_scope",
            },
            root,
            command,
            budget,
            MCP_RESULT_MAX_BYTES,
            cancellation,
        ) {
            Ok(report) if report.is_null() => {
                error_result("UNSUPPORTED", "Operation is unsupported")
            }
            #[cfg(any(
                all(unix, feature = "native-only", feature = "reconcile-diff-preview"),
                all(
                    windows,
                    feature = "native-only",
                    feature = "windows-reconcile-diff-preview"
                )
            ))]
            Ok(report)
                if tool == Tool::ControlReconcileDiff
                    && report["readinessError"] == "CONFIG_NOT_FOUND" =>
            {
                error_result("CONFIG_NOT_FOUND", "Semctx configuration was not found")
            }
            Ok(report) if report["readinessError"] == "INTERNAL_ERROR" => internal_error(),
            Ok(report) => canonical_control_result(report),
            Err(error) if error.kind() == io::ErrorKind::FileTooLarge => response_too_large(),
            Err(_) => internal_error(),
        };
    }
    if matches!(
        tool,
        Tool::ControlExplain
            | Tool::ControlTrace
            | Tool::ControlGraph
            | Tool::ControlPlan
            | Tool::ControlExplorer
            | Tool::ControlImpact
            | Tool::ControlArchitecture
            | Tool::ControlTraversal
            | Tool::ControlCoverage
    ) {
        let request = [
            "sourceId",
            "sourceIds",
            "changeId",
            "delta",
            "maxNodes",
            "maxEdges",
            "maxDepth",
            "maxResults",
            "direction",
            "targetLevel",
            "sourceSeal",
            "indexSeal",
            "target",
        ]
        .into_iter()
        .filter_map(|key| {
            arguments
                .get(key)
                .map(|value| (key.to_owned(), value.clone()))
        })
        .collect::<serde_json::Map<String, Value>>();
        let operation = match tool {
            Tool::ControlTrace => "preview_control_trace",
            Tool::ControlTraversal => "preview_control_traversal",
            Tool::ControlCoverage => "preview_control_coverage",
            Tool::ControlGraph => "preview_control_graph",
            Tool::ControlPlan => "preview_control_plan",
            Tool::ControlExplorer => "preview_control_explorer",
            Tool::ControlImpact => "preview_control_impact",
            Tool::ControlArchitecture => "preview_control_architecture",
            _ => "preview_control_explain",
        };
        return match bounded_report(
            operation,
            root,
            &Value::Object(request),
            budget,
            MCP_RESULT_MAX_BYTES,
            cancellation,
        ) {
            Ok(report) if report.is_null() => {
                error_result("UNSUPPORTED", "Operation is unsupported")
            }
            Ok(report) => match report["readinessError"].as_str() {
                Some("CONFIG_NOT_FOUND") => {
                    error_result("CONFIG_NOT_FOUND", "Semctx configuration was not found")
                }
                Some("REPO_NOT_INDEXED") => {
                    error_result("REPO_NOT_INDEXED", "Repository is not indexed")
                }
                Some("CONFIG_INVALID") => {
                    error_result("CONFIG_INVALID", "Semctx configuration is invalid")
                }
                Some("INVALID_TASK_INPUT") => {
                    error_result("INVALID_TASK_INPUT", "Tool input is invalid")
                }
                Some("CONTROL_INPUTS_UNSAFE") => {
                    error_result("CONTROL_INPUTS_UNSAFE", "Control inputs are unsafe")
                }
                _ => ordinary_result(report),
            },
            Err(error) if error.kind() == io::ErrorKind::FileTooLarge => response_too_large(),
            Err(_) => internal_error(),
        };
    }
    if tool == Tool::Resume {
        return match bounded_report(
            "preview_semantic_resume",
            root,
            &json!({}),
            budget,
            MCP_RESULT_MAX_BYTES,
            cancellation,
        ) {
            Ok(report) if report.is_null() => {
                error_result("UNSUPPORTED", "Operation is unsupported")
            }
            Ok(report) if report["readinessError"] == "CONFIG_INVALID" => {
                error_result("CONFIG_INVALID", "Semctx configuration is invalid")
            }
            Ok(report) => ordinary_result(report),
            Err(error) if error.kind() == io::ErrorKind::FileTooLarge => response_too_large(),
            Err(_) => internal_error(),
        };
    }
    if tool == Tool::SemanticInspect {
        let request = json!({"id":arguments["id"]});
        return match bounded_report(
            "preview_semantic_inspect",
            root,
            &request,
            budget,
            MCP_RESULT_MAX_BYTES,
            cancellation,
        ) {
            Ok(report) if report.is_null() => {
                error_result("UNSUPPORTED", "Operation is unsupported")
            }
            Ok(report) => match report["readinessError"].as_str() {
                Some("CONFIG_NOT_FOUND") => {
                    error_result("CONFIG_NOT_FOUND", "Semctx configuration was not found")
                }
                Some("REPO_NOT_INDEXED") => {
                    error_result("REPO_NOT_INDEXED", "Repository is not indexed")
                }
                Some("CONFIG_INVALID") => {
                    error_result("CONFIG_INVALID", "Semctx configuration is invalid")
                }
                _ => ordinary_result(report),
            },
            Err(error) if error.kind() == io::ErrorKind::FileTooLarge => response_too_large(),
            Err(_) => internal_error(),
        };
    }
    if tool == Tool::SemanticSlice {
        let request = json!({
            "changeId": arguments["changeId"],
            "symbolRef": arguments["symbolRef"],
            "claimRef": arguments["claimRef"],
            "maxNodes": arguments["maxNodes"],
        });
        return match bounded_report(
            "preview_semantic_slice",
            root,
            &request,
            budget,
            MCP_RESULT_MAX_BYTES,
            cancellation,
        ) {
            Ok(report) if report.is_null() => {
                error_result("UNSUPPORTED", "Operation is unsupported")
            }
            Ok(report) if report["readinessError"] == "CONFIG_INVALID" => {
                error_result("CONFIG_INVALID", "Semctx configuration is invalid")
            }
            Ok(report) => ordinary_result(report),
            Err(error) if error.kind() == io::ErrorKind::FileTooLarge => response_too_large(),
            Err(_) => internal_error(),
        };
    }
    if tool == Tool::SemanticCheck {
        return match bounded_report(
            "semantic_check",
            root,
            &json!({}),
            budget,
            MCP_RESULT_MAX_BYTES,
            cancellation,
        ) {
            Ok(report) => match report["readinessError"].as_str() {
                Some("CONFIG_INVALID") => {
                    error_result("CONFIG_INVALID", "Semctx configuration is invalid")
                }
                Some("CONFIG_NOT_FOUND") => {
                    error_result("CONFIG_NOT_FOUND", "Semctx configuration was not found")
                }
                Some("STORE_ERROR") => {
                    error_result("STORE_ERROR", "Repository state is unavailable")
                }
                Some("GIT_ERROR") => {
                    error_result("GIT_ERROR", "Repository Git state is unavailable")
                }
                Some(_) => internal_error(),
                None => ordinary_result(report),
            },
            Err(error) if error.kind() == io::ErrorKind::FileTooLarge => response_too_large(),
            Err(_) => internal_error(),
        };
    }
    if tool == Tool::IndexHealth
        && arguments.get("section").is_none()
        && (arguments.get("cursor").is_some() || arguments.get("limit").is_some())
    {
        return health_error(Some("INVALID_TASK_INPUT"));
    }
    let provided_diff = arguments["gitDiff"].as_str().filter(|diff| {
        tool == Tool::VerifyChange
            && !diff
                .trim_matches(crate::mcp_read_only::ecmascript_trim_character)
                .is_empty()
    });
    if provided_diff.is_some() && !cfg!(all(feature = "native-only", any(unix, windows))) {
        return error_result("UNSUPPORTED", "Operation is unsupported");
    }
    let (operation, request) = if tool == Tool::IndexHealth {
        let request: serde_json::Map<String, Value> = ["section", "cursor", "limit"]
            .into_iter()
            .filter_map(|key| {
                arguments
                    .get(key)
                    .map(|value| (key.to_owned(), value.clone()))
            })
            .collect();
        ("preview_index_health", Value::Object(request))
    } else if tool == Tool::VerifyChange {
        let request = provided_diff.map_or_else(|| json!({}), |diff| json!({"gitDiff":diff}));
        ("preview_verify_change", request)
    } else if tool == Tool::CliCompatibility {
        ("preview_cli_compatibility", json!({}))
    } else {
        ("preview_control_status", json!({}))
    };
    let cap = if tool == Tool::VerifyChange {
        MCP_RESULT_MAX_BYTES
    } else {
        1024 * 1024
    };
    let started = Instant::now();
    match bounded_report(operation, root, &request, budget, cap, cancellation) {
        Ok(report)
            if matches!(
                tool,
                Tool::ControlStatus | Tool::AltitudeAuthority | Tool::IndexHealth
            ) && report.get("readinessError").is_some() =>
        {
            match report["readinessError"].as_str() {
                Some("CONFIG_INVALID") => {
                    error_result("CONFIG_INVALID", "Semctx configuration is invalid")
                }
                Some("INVALID_TASK_INPUT") => {
                    error_result("INVALID_TASK_INPUT", "Tool input is invalid")
                }
                Some("GIT_ERROR") => {
                    error_result("GIT_ERROR", "Repository Git state is unavailable")
                }
                Some("STORE_ERROR") => {
                    error_result("STORE_ERROR", "Repository state is unavailable")
                }
                _ => internal_error(),
            }
        }
        Ok(report) if tool == Tool::AltitudeAuthority => altitude
            .and_then(|altitude| altitude.report(&report))
            .map(ordinary_result)
            .unwrap_or_else(internal_error),
        Ok(report) if tool == Tool::IndexHealth => {
            if let Some(report) = report.get("report") {
                health_result(report.clone())
            } else {
                health_error(report["error"]["code"].as_str())
            }
        }
        Ok(report) if tool == Tool::VerifyChange => match report["readinessError"].as_str() {
            Some("CONFIG_NOT_FOUND") => {
                error_result("CONFIG_NOT_FOUND", "Semctx configuration was not found")
            }
            Some("REPO_NOT_INDEXED") => {
                error_result("REPO_NOT_INDEXED", "Repository is not indexed")
            }
            Some("CONFIG_INVALID") => {
                error_result("CONFIG_INVALID", "Semctx configuration is invalid")
            }
            Some("INVALID_TASK_INPUT") => {
                error_result("INVALID_TASK_INPUT", "Tool input is invalid")
            }
            Some("ANALYSIS_FAILED") => error_result("ANALYSIS_FAILED", "Semantic analysis failed"),
            Some("STORE_ERROR") => error_result("STORE_ERROR", "Repository state is unavailable"),
            Some("GIT_ERROR") => error_result("GIT_ERROR", "Repository Git state is unavailable"),
            Some("GIT_BASE_UNAVAILABLE") => {
                error_result("GIT_BASE_UNAVAILABLE", "Repository Git base is unavailable")
            }
            Some("CONTROL_INPUTS_UNSAFE") => {
                error_result("CONTROL_INPUTS_UNSAFE", "Control inputs are unsafe")
            }
            Some("INTERNAL_ERROR") => internal_error(),
            Some("UNSUPPORTED") => error_result("UNSUPPORTED", "Operation is unsupported"),
            _ => ordinary_result(report),
        },
        Ok(report) => ordinary_result(report),
        Err(error)
            if matches!(tool, Tool::ControlStatus | Tool::IndexHealth)
                && error.kind() == io::ErrorKind::TimedOut =>
        {
            let elapsed = started.elapsed().as_millis();
            if tool == Tool::IndexHealth {
                health_result(health_timeout(budget, elapsed))
            } else {
                ordinary_result(status_timeout(budget, elapsed))
            }
        }
        Err(error) if tool == Tool::VerifyChange && error.kind() == io::ErrorKind::FileTooLarge => {
            response_too_large()
        }
        Err(_) => internal_error(),
    }
}

fn prepare_task_result(root: &Path, arguments: &Value) -> Value {
    use crate::mcp_prepare_task::PrepareError;

    let Some(task) = arguments["task"].as_str() else {
        return invalid_arguments();
    };
    match crate::mcp_prepare_task::prepare(root, task, arguments["mode"].as_str()) {
        Ok(result) => ordinary_result(result),
        Err(PrepareError::ConfigNotFound) => {
            error_result("CONFIG_NOT_FOUND", "Semctx configuration was not found")
        }
        Err(PrepareError::ConfigInvalid) => {
            error_result("CONFIG_INVALID", "Semctx configuration is invalid")
        }
        Err(PrepareError::RepoNotIndexed) => {
            error_result("REPO_NOT_INDEXED", "Repository is not indexed")
        }
        Err(PrepareError::Unsupported) => error_result("UNSUPPORTED", "Operation is unsupported"),
        Err(PrepareError::Internal) => internal_error(),
    }
}

fn inspect_result(root: &Path, arguments: &Value) -> Value {
    use semctx_index_snapshot::ReadinessError;

    let Some(query) = arguments["query"].as_str() else {
        return invalid_arguments();
    };
    let kind = arguments["kind"].as_str().unwrap_or("any");
    match crate::inspect_sql::inspect_with_readiness(root, kind, query) {
        Ok(Some(inspection)) => ordinary_result(inspection),
        Err(ReadinessError::ConfigNotFound) => {
            error_result("CONFIG_NOT_FOUND", "Semctx configuration was not found")
        }
        Err(ReadinessError::RepoNotIndexed) => {
            error_result("REPO_NOT_INDEXED", "Repository is not indexed")
        }
        Err(ReadinessError::ConfigInvalid) => {
            error_result("CONFIG_INVALID", "Semctx configuration is invalid")
        }
        _ => internal_error(),
    }
}

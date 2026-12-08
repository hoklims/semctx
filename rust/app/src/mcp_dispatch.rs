pub(crate) mod planning_input;
pub(crate) mod reconciliation_input;
pub(crate) mod schema_shape;
use std::io::{self, Write};
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

#[path = "mcp_agent_lifecycle.rs"]
mod agent_lifecycle;

#[path = "mcp_altitude_authority.rs"]
pub(crate) mod altitude_authority;

#[cfg(feature = "mcp-verify-authorization-proof")]
mod authorization_verifier;
mod binding_input;
#[path = "mcp_cli_compatibility.rs"]
pub(crate) mod cli_compatibility;
pub(crate) mod control_architecture;
#[cfg(any(
    all(
        unix,
        any(
            feature = "unix-mcp-transition-authorization-proof",
            feature = "unix-mcp-deletion-authorization-proof"
        )
    ),
    all(
        windows,
        any(
            feature = "windows-mcp-transition-authorization-proof",
            feature = "windows-mcp-deletion-authorization-proof"
        )
    )
))]
mod control_attestation_sql;
#[cfg(any(
    all(unix, feature = "unix-mcp-deletion-authorization-proof"),
    all(windows, feature = "windows-mcp-deletion-authorization-proof")
))]
pub(crate) mod control_authorize_deletion;
#[cfg(any(
    all(unix, feature = "unix-mcp-step-authorization-proof"),
    all(windows, feature = "windows-mcp-step-authorization-proof")
))]
pub(crate) mod control_authorize_step;
#[cfg(any(
    all(unix, feature = "unix-mcp-transition-authorization-proof"),
    all(windows, feature = "windows-mcp-transition-authorization-proof")
))]
pub(crate) mod control_authorize_transition;
pub(crate) mod control_coverage;
pub(crate) mod control_explain;
pub(crate) mod control_explorer;
pub(crate) mod control_frame_task;
pub(crate) mod control_graph;
#[cfg(any(
    all(unix, feature = "unix-mcp-control-handoff-capture-proof"),
    all(windows, feature = "windows-control-handoff-capture-proof")
))]
mod control_handoff_capture;
pub(crate) mod control_impact;
pub(crate) mod control_plan;
pub(crate) mod control_trace;
pub(crate) mod control_traversal;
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
mod target_propose;

use semctx_mcp_root::{RepositoryRootResolver, RootError, optional_process_root};
use semctx_mcp_stdio::Cancellation;
use serde_json::{Value, json};

pub(crate) fn serve() -> i32 {
    let result = serve_stdio();
    if let Err(error) = result {
        eprintln!("semctx MCP preview: {error}");
        return 1;
    }
    0
}

fn reconcile_preview_enabled() -> bool {
    cfg!(all(
        feature = "native-only",
        any(
            all(unix, feature = "reconcile-diff-preview"),
            all(windows, feature = "windows-reconcile-diff-preview")
        )
    ))
}

fn serve_stdio() -> io::Result<()> {
    let process_root = std::env::var("SEMCTX_ROOT").ok();
    let mut resolver = RepositoryRootResolver::new(process_root.as_deref())
        .map_err(|error| io::Error::other(error.code()))?;
    let mut catalogue: Vec<Value> = serde_json::from_str(include_str!("mcp_dispatch/tools.json"))?;
    #[cfg(any(
        all(unix, feature = "native-only", feature = "unix-mcp-change-open-proof"),
        all(windows, feature = "windows-mcp-change-open-proof")
    ))]
    catalogue.push(serde_json::from_str(include_str!(
        "mcp_dispatch/change_open_tool.json"
    ))?);
    #[cfg(any(
        all(unix, feature = "unix-mcp-change-update-proof"),
        all(windows, feature = "windows-mcp-change-update-proof")
    ))]
    catalogue.push(serde_json::from_str(include_str!(
        "mcp_dispatch/change_update_tool.json"
    ))?);
    #[cfg(any(
        all(unix, feature = "native-only", feature = "unix-mcp-change-close-proof"),
        all(windows, feature = "windows-mcp-change-close-proof")
    ))]
    catalogue.push(serde_json::from_str(include_str!(
        "mcp_dispatch/change_close_tool.json"
    ))?);
    if reconcile_preview_enabled() {
        catalogue.push(serde_json::from_str(include_str!(
            "mcp_dispatch/reconcile_diff_tool.json"
        ))?);
    }
    #[cfg(all(
        feature = "native-only",
        feature = "handoff-explain-preview",
        any(unix, all(windows, feature = "windows-handoff-explain-preview"))
    ))]
    {
        catalogue.push(serde_json::from_str(include_str!(
            "mcp_dispatch/handoff_explain_tool.json"
        ))?);
    }
    #[cfg(all(
        feature = "native-only",
        feature = "handoff-explain-preview",
        feature = "resume-v2-preview",
        any(unix, all(windows, feature = "windows-resume-v2-read-proof"))
    ))]
    let catalogue = {
        let mut catalogue = catalogue;
        catalogue.push(serde_json::from_str(include_str!(
            "mcp_dispatch/resume_v2_tool.json"
        ))?);
        catalogue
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
    let catalogue = {
        let mut catalogue = catalogue;
        catalogue.push(serde_json::from_str(include_str!(
            "mcp_dispatch/target_propose_tool.json"
        ))?);
        catalogue
    };
    #[cfg(any(
        all(unix, feature = "unix-mcp-control-handoff-capture-proof"),
        all(windows, feature = "windows-control-handoff-capture-proof")
    ))]
    let catalogue = {
        let mut catalogue = catalogue;
        catalogue.push(serde_json::from_str(include_str!(
            "mcp_dispatch/control_handoff_capture_tool.json"
        ))?);
        catalogue
    };
    #[cfg(feature = "mcp-verify-authorization-proof")]
    let catalogue = {
        let mut catalogue = catalogue;
        catalogue.push(serde_json::from_str(include_str!(
            "mcp_dispatch/authorization_verifier_tool.json"
        ))?);
        catalogue
    };
    #[cfg(any(
        all(unix, feature = "unix-mcp-transition-authorization-proof"),
        all(windows, feature = "windows-mcp-transition-authorization-proof")
    ))]
    let catalogue = {
        let mut catalogue = catalogue;
        let before_plan = catalogue
            .iter()
            .position(|tool| tool["name"] == "semctx_control_plan")
            .ok_or_else(|| io::Error::other("missing native control planning catalogue entry"))?;
        catalogue.insert(
            before_plan,
            serde_json::from_str(control_authorize_transition::TOOL)?,
        );
        catalogue
    };
    #[cfg(any(
        all(unix, feature = "unix-mcp-step-authorization-proof"),
        all(windows, feature = "windows-mcp-step-authorization-proof")
    ))]
    let catalogue = {
        let mut catalogue = catalogue;
        let before_plan = catalogue
            .iter()
            .position(|tool| tool["name"] == "semctx_control_plan")
            .ok_or_else(|| io::Error::other("missing native control planning catalogue entry"))?;
        catalogue.insert(
            before_plan,
            serde_json::from_str(control_authorize_step::TOOL)?,
        );
        catalogue
    };
    #[cfg(any(
        all(unix, feature = "unix-mcp-deletion-authorization-proof"),
        all(windows, feature = "windows-mcp-deletion-authorization-proof")
    ))]
    let catalogue = {
        let mut catalogue = catalogue;
        let before_plan = catalogue
            .iter()
            .position(|tool| tool["name"] == "semctx_control_plan")
            .ok_or_else(|| io::Error::other("missing native control planning catalogue entry"))?;
        catalogue.insert(
            before_plan,
            serde_json::from_str(control_authorize_deletion::TOOL)?,
        );
        catalogue
    };
    #[cfg(any(
        all(unix, feature = "unix-mcp-legacy-handoff-proof"),
        all(windows, feature = "windows-mcp-legacy-handoff-proof")
    ))]
    let catalogue = {
        let mut catalogue = catalogue;
        let before_resume = catalogue
            .iter()
            .position(|tool| tool["name"] == "semctx_resume")
            .ok_or_else(|| io::Error::other("missing native legacy resume catalogue entry"))?;
        catalogue.insert(
            before_resume,
            serde_json::from_str(include_str!("mcp_dispatch/legacy_handoff_tool.json"))?,
        );
        catalogue
    };
    let mut diagnostics = io::stderr();
    match optional_process_root(process_root.as_deref()) {
        Some(root) => writeln!(diagnostics, "semctx MCP server ready (root: {root})")?,
        None => writeln!(
            diagnostics,
            "semctx MCP server ready (root: pin-on-first-request)"
        )?,
    }

    serve_mcp_dispatch(
        io::stdin().lock(),
        io::stdout(),
        diagnostics,
        env!("SEMCTX_CLI_VERSION"),
        &catalogue,
        |name, arguments, cancellation| {
            #[cfg(any(
                all(unix, feature = "unix-mcp-control-handoff-capture-proof"),
                all(windows, feature = "windows-control-handoff-capture-proof")
            ))]
            if name == "semctx_control_handoff" {
                return Some(control_handoff_capture::call(
                    &mut resolver,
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
                return Some(target_propose::call(
                    &mut resolver,
                    &arguments,
                    cancellation,
                ));
            }
            #[cfg(any(
                all(unix, feature = "unix-mcp-transition-authorization-proof"),
                all(windows, feature = "windows-mcp-transition-authorization-proof")
            ))]
            if name == "control_authorize_transition" {
                return Some(control_authorize_transition::call(
                    &mut resolver,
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
                    &mut resolver,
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
                    &mut resolver,
                    &arguments,
                    cancellation,
                ));
            }
            let operation = match name {
                "semctx_control_status" => Tool::ControlStatus,
                "semctx_control_agent_lifecycle" => Tool::AgentLifecycle,
                "semctx_control_authority" => Tool::AltitudeAuthority,
                "semctx_control_explain_why" => Tool::ControlExplain,
                "semctx_control_trace" => Tool::ControlTrace,
                "semctx_control_graph" => Tool::ControlGraph,
                #[cfg(all(
                    feature = "native-only",
                    feature = "handoff-explain-preview",
                    any(unix, all(windows, feature = "windows-handoff-explain-preview"))
                ))]
                "semctx_control_handoff_explain" => Tool::HandoffExplain,
                #[cfg(all(
                    feature = "native-only",
                    feature = "handoff-explain-preview",
                    feature = "resume-v2-preview",
                    any(unix, all(windows, feature = "windows-resume-v2-read-proof"))
                ))]
                "semctx_control_resume" => Tool::ResumeV2,
                "semctx_control_reconcile_diff" if reconcile_preview_enabled() => {
                    Tool::ControlReconcileDiff
                }
                "semctx_control_plan_change" => Tool::ControlPlanChange,
                "semctx_control_bind_scope" => Tool::ControlBindScope,
                "semctx_control_frame_task" => Tool::ControlFrameTask,
                "semctx_control_plan" => Tool::ControlPlan,
                "semctx_control_explorer" => Tool::ControlExplorer,
                "semctx_control_impact" => Tool::ControlImpact,
                "semctx_control_compare_architecture" => Tool::ControlArchitecture,
                "semctx_control_traversal" => Tool::ControlTraversal,
                "semctx_control_refinement_coverage" => Tool::ControlCoverage,
                "semctx_cli_compatibility" => Tool::CliCompatibility,
                "semctx_index_health" => Tool::IndexHealth,
                "semctx_inspect" => Tool::Inspect,
                "semctx_prepare_task" => Tool::PrepareTask,
                "semctx_verify_change" => Tool::VerifyChange,
                "semctx_semantic_check" => Tool::SemanticCheck,
                "semctx_change_verify" => Tool::ChangeVerify,
                #[cfg(any(
                    all(unix, feature = "unix-mcp-change-update-proof"),
                    all(windows, feature = "windows-mcp-change-update-proof")
                ))]
                "semctx_change_update" => Tool::ChangeUpdate,
                #[cfg(any(
                    all(unix, feature = "native-only", feature = "unix-mcp-change-close-proof"),
                    all(windows, feature = "windows-mcp-change-close-proof")
                ))]
                "semctx_change_close" => Tool::ChangeClose,
                #[cfg(any(
                    all(unix, feature = "native-only", feature = "unix-mcp-change-open-proof"),
                    all(windows, feature = "windows-mcp-change-open-proof")
                ))]
                "semctx_change_open" => Tool::ChangeOpen,
                #[cfg(any(
                    all(unix, feature = "unix-mcp-legacy-handoff-proof"),
                    all(windows, feature = "windows-mcp-legacy-handoff-proof")
                ))]
                "semctx_handoff" => Tool::LegacyHandoff,
                "semctx_resume" => Tool::Resume,
                "semctx_semantic_slice" => Tool::SemanticSlice,
                "semctx_semantic_inspect" => Tool::SemanticInspect,
                "semctx_setup" => Tool::Setup,
                _ => return None,
            };
            Some(call(&mut resolver, operation, &arguments, cancellation))
        },
    )
}

#[cfg(not(feature = "mcp-verify-authorization-proof"))]
use semctx_mcp_stdio::serve_cancellable as serve_mcp_dispatch;

#[cfg(feature = "mcp-verify-authorization-proof")]
fn serve_mcp_dispatch(
    input: impl io::BufRead,
    output: impl Write + Send,
    diagnostics: impl Write,
    version: &str,
    catalogue: &[Value],
    mut dispatch: impl FnMut(&str, Value, &Cancellation) -> Option<Value> + Send,
) -> io::Result<()> {
    semctx_mcp_stdio::serve_cancellable_recovering(
        input,
        output,
        diagnostics,
        version,
        catalogue,
        authorization_verifier::raw_ingress::recover,
        move |name, arguments, recovery, cancellation| {
            if let Some(recovered) = recovery {
                return Some(authorization_verifier::call_recovered(recovered));
            }
            dispatch(name, arguments, cancellation)
        },
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tool {
    AgentLifecycle,
    AltitudeAuthority,
    CliCompatibility,
    ControlStatus,
    ControlExplain,
    ControlTrace,
    ControlGraph,
    ControlBindScope,
    ControlPlanChange,
    #[cfg(all(
        feature = "native-only",
        feature = "handoff-explain-preview",
        any(unix, all(windows, feature = "windows-handoff-explain-preview"))
    ))]
    HandoffExplain,
    #[cfg(all(
        feature = "native-only",
        feature = "handoff-explain-preview",
        feature = "resume-v2-preview",
        any(unix, all(windows, feature = "windows-resume-v2-read-proof"))
    ))]
    ResumeV2,
    ControlReconcileDiff,
    ControlFrameTask,
    ControlPlan,
    ControlExplorer,
    ControlImpact,
    ControlArchitecture,
    ControlTraversal,
    ControlCoverage,
    IndexHealth,
    Inspect,
    PrepareTask,
    SemanticCheck,
    ChangeVerify,
    #[cfg(any(
        all(unix, feature = "unix-mcp-change-update-proof"),
        all(windows, feature = "windows-mcp-change-update-proof")
    ))]
    ChangeUpdate,
    #[cfg(any(
        all(unix, feature = "native-only", feature = "unix-mcp-change-close-proof"),
        all(windows, feature = "windows-mcp-change-close-proof")
    ))]
    ChangeClose,
    #[cfg(any(
        all(unix, feature = "native-only", feature = "unix-mcp-change-open-proof"),
        all(windows, feature = "windows-mcp-change-open-proof")
    ))]
    ChangeOpen,
    #[cfg(any(
        all(unix, feature = "unix-mcp-legacy-handoff-proof"),
        all(windows, feature = "windows-mcp-legacy-handoff-proof")
    ))]
    LegacyHandoff,
    Resume,
    SemanticSlice,
    SemanticInspect,
    Setup,
    VerifyChange,
}

const PREFLIGHT_DEFAULT_MS: u64 = 15_000;
const INDEX_HEALTH_RESULT_MAX_BYTES: usize = 255 * 1024;
const MCP_RESULT_MAX_BYTES: usize = 8 * 1024 * 1024;

fn call(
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
            #[cfg(all(unix, feature = "native-only", feature = "reconcile-diff-preview"))]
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
    let typescript_flat_preflight = cfg!(any(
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
        ),
        all(
            windows,
            target_arch = "x86_64",
            feature = "typescript-v8-windows-flat-test-read-preview"
        )
    ));
    let (operation, request) = if tool == Tool::IndexHealth {
        let request: serde_json::Map<String, Value> = ["section", "cursor", "limit"]
            .into_iter()
            .filter_map(|key| {
                arguments
                    .get(key)
                    .map(|value| (key.to_owned(), value.clone()))
            })
            .collect();
        let operation = if typescript_flat_preflight {
            "preview_index_health_typescript"
        } else {
            "preview_index_health"
        };
        (operation, Value::Object(request))
    } else if tool == Tool::VerifyChange {
        let request = provided_diff.map_or_else(|| json!({}), |diff| json!({"gitDiff":diff}));
        ("preview_verify_change", request)
    } else if tool == Tool::CliCompatibility {
        ("preview_cli_compatibility", json!({}))
    } else if tool == Tool::ControlStatus && typescript_flat_preflight {
        ("preview_control_status_typescript", json!({}))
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

fn canonical_control_result(report: Value) -> Value {
    let Ok(text) = semctx_canonical::canonical_json(&report) else {
        return internal_error();
    };
    let Ok(canonical) = serde_json::from_str(&text) else {
        return internal_error();
    };
    let result = successful_result(canonical, text);
    if result.to_string().len() > MCP_RESULT_MAX_BYTES {
        return response_too_large();
    }
    result
}

fn bounded_report(
    operation: &str,
    root: &Path,
    request: &Value,
    budget: u64,
    cap: usize,
    cancellation: &Cancellation,
) -> io::Result<Value> {
    let reconcile = operation == "preview_control_reconcile_diff";
    let diagnostic = (reconcile && std::env::var_os("SEMCTX_MCP_RECONCILE_DIAGNOSTIC").is_some())
        .then(Instant::now);
    let executable = std::env::current_exe()?;
    let mut command = Command::new(executable);
    command
        .args(["--semctx-mcp-native-worker", operation])
        .arg(root);
    #[cfg(all(
        target_os = "macos",
        target_arch = "aarch64",
        feature = "typescript-v8-darwin-flat-test-record-preview"
    ))]
    let worker_temp = if matches!(
        operation,
        "preview_control_status_typescript" | "preview_index_health_typescript"
    ) {
        let temp = tempfile::tempdir()?;
        command.env("TMPDIR", temp.path().canonicalize()?);
        Some(temp)
    } else {
        None
    };
    let payload = request.to_string();
    let timeout = Duration::from_millis(budget);
    let stream_request = reconcile
        || (matches!(operation, "preview_change_verify" | "preview_verify_change")
            && request["gitDiff"].is_string());
    let output = if stream_request {
        if payload.len() > semctx_mcp_stdio::MAX_MESSAGE_BYTES {
            return Err(io::Error::from(io::ErrorKind::FileTooLarge));
        }
        command.arg("--request-stdin");
        semctx_git_observation::command_output_with_request_cancellable(
            &mut command,
            timeout,
            cap,
            payload.into_bytes(),
            || cancellation.is_cancelled(),
        )
    } else {
        command.arg(payload);
        semctx_git_observation::command_output_with_start_ack_cancellable(
            &mut command,
            timeout,
            cap,
            || cancellation.is_cancelled(),
        )
    };
    #[cfg(all(
        target_os = "macos",
        target_arch = "aarch64",
        feature = "typescript-v8-darwin-flat-test-record-preview"
    ))]
    let output = {
        let cleanup = worker_temp.map_or(Ok(()), tempfile::TempDir::close);
        output.and_then(|output| cleanup.map(|()| output))
    };
    if let (Some(started), Err(error)) = (diagnostic, &output) {
        eprintln!(
            "semctx MCP reconcile capture failed: kind={:?} elapsed_ms={} budget_ms={budget}",
            error.kind(),
            started.elapsed().as_millis()
        );
    }
    let output = output?;
    if !output.status.success() || !output.stderr.is_empty() {
        if let Some(started) = diagnostic {
            eprintln!(
                "semctx MCP reconcile worker failed: exit={:?} stderr_bytes={} elapsed_ms={}",
                output.status.code(),
                output.stderr.len(),
                started.elapsed().as_millis()
            );
        }
        return Err(io::Error::other("native preflight failed"));
    }
    let report = serde_json::from_slice::<Value>(&output.stdout);
    if let Some(started) = diagnostic {
        eprintln!(
            "semctx MCP reconcile worker reply: json={} stdout_bytes={} elapsed_ms={}",
            report.is_ok(),
            output.stdout.len(),
            started.elapsed().as_millis()
        );
    }
    Ok(report?)
}

fn ordinary_result(report: Value) -> Value {
    if report.is_null() {
        return internal_error();
    }
    let Ok(text) = serde_json::to_string_pretty(&report) else {
        return error_result(
            "INVALID_OUTPUT",
            "Tool output did not match its public contract",
        );
    };
    let result = successful_result(report, text);
    if result.to_string().len() > MCP_RESULT_MAX_BYTES {
        return response_too_large();
    }
    result
}

fn health_result(report: Value) -> Value {
    let text = if report["status"] == "timeout" {
        format!(
            "Index health: TIMEOUT after {} ms (budget {} ms); binding, freshness and coverage are unknown. Retry with a larger budgetMs or run {}.",
            report["budget"]["elapsedMs"],
            report["budget"]["budgetMs"],
            report["remedy"].as_str().unwrap_or_default()
        )
    } else {
        let (Some(status), Some(binding), Some(freshness), Some(coverage)) = (
            report["status"].as_str(),
            report["binding"]["status"].as_str(),
            report["freshness"]["verdict"].as_str(),
            report["coverage"]["status"].as_str(),
        ) else {
            return internal_error();
        };
        format!(
            "Index health: {status}; binding {binding}; freshness {freshness}; coverage {coverage} ({}/{} analyzed). Read structuredContent for the V2 summary and any requested detail page.",
            report["coverage"]["analyzed"], report["coverage"]["candidates"]
        )
    };
    let result = successful_result(report, text);
    if result.to_string().len() > INDEX_HEALTH_RESULT_MAX_BYTES {
        return health_error(Some("INDEX_HEALTH_RESPONSE_TOO_LARGE"));
    }
    result
}

fn successful_result(report: Value, text: String) -> Value {
    json!({
        "content": [{"type":"text","text":text}],
        "structuredContent": report
    })
}

pub(crate) fn status_timeout(budget: u64, elapsed: u128) -> Value {
    let reason = "STATUS_BUDGET_EXCEEDED";
    json!({
        "schemaVersion": 1,
        "kind": "control_freshness_status",
        "basis": "control_index_snapshot_v1",
        "verdict": "TIMEOUT",
        "canRunHighRiskControl": false,
        "reasons": [reason],
        "freshnessSeal": null,
        "budget": {"budgetMs": budget, "elapsedMs": elapsed},
        "explanation": [{
            "reason": reason,
            "code": reason,
            "detail": format!("the freshness preflight did not finish within {budget} ms and was stopped; nothing was observed, so nothing is fresh"),
            "remedy": "semctx status --json"
        }]
    })
}

fn health_timeout(budget: u64, elapsed: u128) -> Value {
    json!({
        "schemaVersion": 2,
        "kind":"index_health",
        "status":"timeout",
        "reason":"HEALTH_BUDGET_EXCEEDED",
        "budget":{"budgetMs": budget, "elapsedMs": elapsed},
        "detail": format!("index health did not finish within {budget} ms and was stopped; binding, freshness and coverage are unknown"),
        "remedy":"semctx index-health --summary --json"
    })
}

fn preflight_budget(budget: Option<&Value>) -> Option<u64> {
    let Some(budget) = budget else {
        return Some(PREFLIGHT_DEFAULT_MS);
    };
    budget
        .as_f64()
        .filter(|value| value.fract() == 0.0 && (1_000.0..=600_000.0).contains(value))
        .map(|value| value as u64)
}

fn valid_slice_arguments(arguments: &Value) -> bool {
    ["changeId", "symbolRef", "claimRef"]
        .iter()
        .all(|key| arguments.get(key).is_none_or(Value::is_string))
        && arguments
            .get("maxNodes")
            .is_none_or(|value| crate::semantic_slice::mcp_max_nodes(value).is_some())
}

fn valid_health_arguments(arguments: &Value) -> bool {
    arguments.get("section").is_none_or(|value| {
        matches!(
            value.as_str(),
            Some(
                "candidates"
                    | "capabilities"
                    | "evaluations"
                    | "workspace_nodes"
                    | "workspace_edges"
                    | "workspace_candidates"
                    | "workspace_diagnostics"
            )
        )
    }) && arguments.get("cursor").is_none_or(|value| {
        value
            .as_str()
            .is_some_and(|cursor| !cursor.is_empty() && cursor.encode_utf16().count() <= 1_024)
    }) && arguments.get("limit").is_none_or(|value| {
        value
            .as_f64()
            .is_some_and(|limit| limit.fract() == 0.0 && (1.0..=100.0).contains(&limit))
    })
}

fn valid_inspect_arguments(arguments: &Value) -> bool {
    arguments["query"]
        .as_str()
        .is_some_and(|query| !query.is_empty())
        && arguments.get("kind").is_none_or(|kind| {
            matches!(
                kind.as_str(),
                Some(
                    "symbol"
                        | "capability"
                        | "invariant"
                        | "contract"
                        | "test"
                        | "document"
                        | "any"
                )
            )
        })
}

fn valid_prepare_task_arguments(arguments: &Value) -> bool {
    arguments["task"]
        .as_str()
        .is_some_and(|task| !task.is_empty())
        && arguments
            .get("mode")
            .is_none_or(|mode| mode.as_str().is_some_and(crate::task_create::valid_mode))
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

fn health_error(code: Option<&str>) -> Value {
    match code {
        Some("INVALID_TASK_INPUT") => error_result("INVALID_TASK_INPUT", "Tool input is invalid"),
        Some("INDEX_HEALTH_CURSOR_INVALID") => error_result(
            "INDEX_HEALTH_CURSOR_INVALID",
            "Index health cursor is invalid for this section; restart pagination without a cursor",
        ),
        Some("INDEX_HEALTH_CURSOR_STALE") => error_result(
            "INDEX_HEALTH_CURSOR_STALE",
            "Index health changed; restart pagination without a cursor",
        ),
        Some("INDEX_HEALTH_RESPONSE_TOO_LARGE") => error_result(
            "INDEX_HEALTH_RESPONSE_TOO_LARGE",
            "Index health summary or detail entry exceeds the response byte limit; use CLI index-health --json for the full report",
        ),
        _ => internal_error(),
    }
}

fn response_too_large() -> Value {
    error_result(
        "RESPONSE_TOO_LARGE",
        "Tool result exceeds the MCP response byte limit; narrow the request or use the equivalent CLI command",
    )
}

fn internal_error() -> Value {
    error_result("INTERNAL_ERROR", "The tool could not complete the request")
}

fn input_within_public_budget(input: &Value) -> bool {
    let mut pending = vec![(input, 0)];
    let mut nodes = 0;
    while let Some((value, depth)) = pending.pop() {
        nodes += 1;
        if nodes > 100_000 || depth > 64 {
            return false;
        }
        if let Some(array) = value.as_array() {
            if array.len() > 50_000 {
                return false;
            }
            pending.extend(array.iter().map(|value| (value, depth + 1)));
        }
        if let Some(object) = value.as_object() {
            if object.keys().any(|key| key.encode_utf16().count() > 1_024) {
                return false;
            }
            pending.extend(object.values().map(|value| (value, depth + 1)));
        }
        if pending.len() + nodes > 100_000 {
            return false;
        }
    }
    true
}

fn invalid_arguments() -> Value {
    error_result("INVALID_ARGUMENTS", "Tool arguments are invalid")
}

fn root_error(error: RootError) -> Value {
    let message = match error {
        RootError::Invalid => "repository root must be absolute",
        RootError::Unavailable => "repository root does not exist or is not accessible",
        RootError::Mismatch => "repository root does not match the server-bound root",
    };
    error_result(error.code(), message)
}

fn error_result(code: &str, message: &str) -> Value {
    json!({
        "content": [{"type":"text","text":json!({"code":code,"error":message}).to_string()}],
        "isError": true
    })
}

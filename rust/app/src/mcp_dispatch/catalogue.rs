use std::io;

use serde_json::Value;

pub(crate) fn reconcile_preview_enabled() -> bool {
    cfg!(all(
        feature = "native-only",
        any(
            all(unix, feature = "reconcile-diff-preview"),
            all(windows, feature = "windows-reconcile-diff-preview")
        )
    ))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tool {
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

pub(crate) fn build_catalogue() -> io::Result<Vec<Value>> {
    let mut catalogue: Vec<Value> = serde_json::from_str(include_str!("tools.json"))?;
    #[cfg(any(
        all(unix, feature = "native-only", feature = "unix-mcp-change-open-proof"),
        all(windows, feature = "windows-mcp-change-open-proof")
    ))]
    catalogue.push(serde_json::from_str(include_str!("change_open_tool.json"))?);
    #[cfg(any(
        all(unix, feature = "unix-mcp-change-update-proof"),
        all(windows, feature = "windows-mcp-change-update-proof")
    ))]
    catalogue.push(serde_json::from_str(include_str!(
        "change_update_tool.json"
    ))?);
    #[cfg(any(
        all(unix, feature = "native-only", feature = "unix-mcp-change-close-proof"),
        all(windows, feature = "windows-mcp-change-close-proof")
    ))]
    catalogue.push(serde_json::from_str(include_str!(
        "change_close_tool.json"
    ))?);
    if reconcile_preview_enabled() {
        catalogue.push(serde_json::from_str(include_str!(
            "reconcile_diff_tool.json"
        ))?);
    }
    #[cfg(all(
        feature = "native-only",
        feature = "handoff-explain-preview",
        any(unix, all(windows, feature = "windows-handoff-explain-preview"))
    ))]
    {
        catalogue.push(serde_json::from_str(include_str!(
            "handoff_explain_tool.json"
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
        catalogue.push(serde_json::from_str(include_str!("resume_v2_tool.json"))?);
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
            "target_propose_tool.json"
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
            "control_handoff_capture_tool.json"
        ))?);
        catalogue
    };
    #[cfg(feature = "mcp-verify-authorization-proof")]
    let catalogue = {
        let mut catalogue = catalogue;
        catalogue.push(serde_json::from_str(include_str!(
            "authorization_verifier_tool.json"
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
            serde_json::from_str(super::control::control_authorize_transition::TOOL)?,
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
            serde_json::from_str(super::control::control_authorize_step::TOOL)?,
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
            serde_json::from_str(super::control::control_authorize_deletion::TOOL)?,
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
            serde_json::from_str(include_str!("legacy_handoff_tool.json"))?,
        );
        catalogue
    };
    Ok(catalogue)
}

pub(crate) fn resolve_tool(name: &str) -> Option<Tool> {
    Some(match name {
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
    })
}

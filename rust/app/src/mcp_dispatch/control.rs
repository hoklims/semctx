#[path = "control_architecture.rs"]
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
#[path = "control_attestation_sql.rs"]
pub(crate) mod control_attestation_sql;
#[cfg(any(
    all(unix, feature = "unix-mcp-deletion-authorization-proof"),
    all(windows, feature = "windows-mcp-deletion-authorization-proof")
))]
#[path = "control_authorize_deletion.rs"]
pub(crate) mod control_authorize_deletion;
#[cfg(any(
    all(unix, feature = "unix-mcp-step-authorization-proof"),
    all(windows, feature = "windows-mcp-step-authorization-proof")
))]
#[path = "control_authorize_step.rs"]
pub(crate) mod control_authorize_step;
#[cfg(any(
    all(unix, feature = "unix-mcp-transition-authorization-proof"),
    all(windows, feature = "windows-mcp-transition-authorization-proof")
))]
#[path = "control_authorize_transition.rs"]
pub(crate) mod control_authorize_transition;
#[path = "control_coverage.rs"]
pub(crate) mod control_coverage;
#[path = "control_explain.rs"]
pub(crate) mod control_explain;
#[path = "control_explorer.rs"]
pub(crate) mod control_explorer;
#[path = "control_frame_task.rs"]
pub(crate) mod control_frame_task;
#[path = "control_graph.rs"]
pub(crate) mod control_graph;
#[cfg(any(
    all(unix, feature = "unix-mcp-control-handoff-capture-proof"),
    all(windows, feature = "windows-control-handoff-capture-proof")
))]
#[path = "control_handoff_capture.rs"]
pub(crate) mod control_handoff_capture;
#[path = "control_impact.rs"]
pub(crate) mod control_impact;
#[path = "control_plan.rs"]
pub(crate) mod control_plan;
#[path = "control_trace.rs"]
pub(crate) mod control_trace;
#[path = "control_traversal.rs"]
pub(crate) mod control_traversal;

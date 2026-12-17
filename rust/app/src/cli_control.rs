use std::ffi::OsString;

#[cfg(all(
    feature = "native-only",
    any(unix, all(windows, feature = "windows-control-architecture-preview"))
))]
mod architecture;
mod authority;
mod authorize;
#[cfg(all(unix, feature = "native-only"))]
mod bind_scope;
#[cfg(all(windows, feature = "native-only"))]
#[path = "cli_control/bind_scope_windows.rs"]
mod bind_scope;
#[cfg(all(any(unix, windows), feature = "native-only"))]
mod coverage;
mod graph;
mod impact;
mod input_file;
#[cfg(all(
    feature = "native-only",
    any(unix, all(windows, feature = "windows-control-plan-preview"))
))]
mod plan;
mod target_propose;
mod trace;
mod traversal;

pub(crate) fn run_before_handoff(args: &[OsString]) -> Option<i32> {
    if let Some(code) = impact::run(args) {
        return Some(code);
    }
    if let Some(code) = trace::run(args) {
        return Some(code);
    }
    if let Some(code) = traversal::run(args) {
        return Some(code);
    }
    #[cfg(all(any(unix, windows), feature = "native-only"))]
    if let Some(code) = coverage::run(args) {
        return Some(code);
    }
    #[cfg(all(
        feature = "native-only",
        any(unix, all(windows, feature = "windows-control-architecture-preview"))
    ))]
    if let Some(code) = architecture::run(args) {
        return Some(code);
    }
    None
}

pub(crate) fn run_after_handoff(args: &[OsString]) -> Option<i32> {
    #[cfg(all(
        feature = "native-only",
        any(unix, all(windows, feature = "windows-control-plan-preview"))
    ))]
    if let Some(code) = plan::run(args) {
        return Some(code);
    }
    #[cfg(all(any(unix, windows), feature = "native-only"))]
    if let Some(code) = bind_scope::run(args) {
        return Some(code);
    }
    if let Some(code) = authority::run(args) {
        return Some(code);
    }
    if let Some(code) = authorize::run(args) {
        return Some(code);
    }
    if let Some(code) = target_propose::run(args) {
        return Some(code);
    }
    if let Some(report) = graph::run(args) {
        println!("{report}");
        return Some(0);
    }
    None
}

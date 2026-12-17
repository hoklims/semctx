use std::ffi::OsString;
use std::time::Instant;

#[cfg(all(any(unix, windows), feature = "python-index-preview"))]
mod index_python_cli;
#[cfg(all(feature = "native-only", any(unix, windows)))]
mod pre_commit;
#[cfg(any(unix, windows))]
mod pre_push;
mod status_budget;
#[cfg(all(
    feature = "native-only",
    any(unix, all(windows, feature = "windows-support-preview"))
))]
mod support_native;

pub(crate) fn worker(args: &[OsString]) -> Option<i32> {
    status_budget::worker(args)
}

pub(crate) fn run_early(args: &[OsString], started: Instant) -> Option<i32> {
    if let Some(code) = status_budget::run(args, started) {
        return Some(code);
    }
    #[cfg(all(feature = "native-only", any(unix, windows)))]
    if let Some(code) = pre_commit::run(args) {
        return Some(code);
    }
    #[cfg(any(unix, windows))]
    if let Some(code) = pre_push::run(args) {
        return Some(code);
    }
    None
}

pub(crate) fn run_support(args: &[OsString]) -> Option<i32> {
    #[cfg(all(
        feature = "native-only",
        any(unix, all(windows, feature = "windows-support-preview"))
    ))]
    if let Some(code) = support_native::run(args) {
        return Some(code);
    }
    #[cfg(not(all(
        feature = "native-only",
        any(unix, all(windows, feature = "windows-support-preview"))
    )))]
    let _ = args;
    None
}

pub(crate) fn run_index_python(args: &[OsString]) -> Option<i32> {
    #[cfg(all(any(unix, windows), feature = "python-index-preview"))]
    if let Some(code) = index_python_cli::run(args) {
        return Some(code);
    }
    #[cfg(not(all(any(unix, windows), feature = "python-index-preview")))]
    let _ = args;
    None
}

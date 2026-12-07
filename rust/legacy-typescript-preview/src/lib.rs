mod frozen_input;

pub use frozen_input::read_frozen_input;

#[cfg(any(
    all(
        feature = "embedded-legacy-typescript",
        any(target_os = "macos", target_os = "linux")
    ),
    all(windows, feature = "windows-capture-witness")
))]
mod capture;

#[cfg(all(windows, feature = "windows-observation-witness"))]
pub use capture::WindowsStatusRoot;
#[cfg(all(windows, feature = "windows-capture-witness"))]
#[doc(hidden)]
pub use capture::observe as capture_windows_witness;
#[cfg(any(
    all(
        feature = "embedded-legacy-typescript",
        any(target_os = "macos", target_os = "linux")
    ),
    all(windows, feature = "windows-observation-witness")
))]
pub mod observation;

#[cfg(any(
    all(
        feature = "linux-x64-flat-v8-witness",
        target_os = "linux",
        target_arch = "x86_64"
    ),
    all(
        feature = "v8-overlay-shadow-witness",
        target_os = "linux",
        target_arch = "aarch64"
    )
))]
mod v8_worker;

#[cfg(all(windows, feature = "windows-v8-capture-witness"))]
#[doc(hidden)]
pub use capture::{with_windows_v8_capture, with_windows_v8_physical_flat_capture};

#[cfg(all(
    windows,
    target_arch = "x86_64",
    feature = "windows-v8-publication-preview"
))]
#[doc(hidden)]
pub mod windows_v8_publication;

#[cfg(all(
    target_os = "macos",
    any(
        all(
            feature = "macos-closed-v8-worker",
            any(target_arch = "aarch64", target_arch = "x86_64")
        ),
        all(
            feature = "macos-retained-launch-witness",
            any(target_arch = "aarch64", target_arch = "x86_64")
        )
    )
))]
mod darwin_suspended;
#[cfg(all(
    feature = "macos-retained-launch-witness",
    target_os = "macos",
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
#[doc(hidden)]
pub use darwin_suspended::observe_suspended_darwin_worker;
#[cfg(all(
    target_os = "macos",
    any(target_arch = "aarch64", target_arch = "x86_64"),
    any(
        feature = "macos-retained-launch-witness",
        feature = "macos-closed-v8-worker"
    )
))]
#[doc(hidden)]
pub use darwin_suspended::suspended_worker_exit_stderr;

#[cfg(all(
    feature = "macos-closed-v8-worker",
    target_os = "macos",
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
mod darwin_worker;
#[cfg(all(
    feature = "macos-closed-v8-worker",
    target_os = "macos",
    any(target_arch = "aarch64", target_arch = "x86_64")
))]
#[doc(hidden)]
pub use darwin_worker::ClosedDarwinWorker;

#[cfg(any(
    all(
        feature = "linux-x64-flat-v8-witness",
        target_os = "linux",
        target_arch = "x86_64"
    ),
    all(
        feature = "macos-closed-v8-worker",
        target_os = "macos",
        target_arch = "aarch64"
    )
))]
#[doc(hidden)]
pub use capture::RetainedFlatDependencies;

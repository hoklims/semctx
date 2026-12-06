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

#[cfg(all(
    feature = "v8-overlay-shadow-witness",
    target_os = "linux",
    target_arch = "aarch64"
))]
mod v8_worker;

#[cfg(all(windows, feature = "windows-v8-capture-witness"))]
#[doc(hidden)]
pub use capture::with_windows_v8_capture;

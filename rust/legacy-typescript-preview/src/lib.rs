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

#[cfg(all(windows, feature = "windows-capture-witness"))]
#[doc(hidden)]
pub use capture::observe as capture_windows_witness;
#[cfg(all(windows, feature = "windows-observation-witness"))]
pub use capture::WindowsStatusRoot;
#[cfg(any(
    all(
        feature = "embedded-legacy-typescript",
        any(target_os = "macos", target_os = "linux")
    ),
    all(windows, feature = "windows-observation-witness")
))]
pub mod observation;

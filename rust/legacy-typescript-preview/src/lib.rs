mod frozen_input;

pub use frozen_input::read_frozen_input;

#[cfg(all(
    feature = "embedded-legacy-typescript",
    any(target_os = "macos", target_os = "linux")
))]
mod capture;
#[cfg(all(
    feature = "embedded-legacy-typescript",
    any(target_os = "macos", target_os = "linux")
))]
pub mod observation;

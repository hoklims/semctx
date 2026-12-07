#![forbid(unsafe_code)]

#[cfg(feature = "sealed-reader")]
mod observer;
#[cfg(any(feature = "sealed-reader", test))]
mod persisted;
#[cfg(feature = "sealed-reader")]
pub use observer::observe_sealed_index;

#[cfg(any(feature = "sealed-reader", test))]
type Failure = Box<dyn std::error::Error>;

#[cfg(all(windows, target_arch = "x86_64", feature = "sealed-first-index"))]
pub use observer::{
    FirstRecordOutcome, supports_windows_ordinary_config, try_windows_first_record,
    try_windows_repeat_same_head,
};
#[cfg(all(unix, feature = "sealed-first-index"))]
pub use observer::{FirstRecordOutcome, try_index_first_record, try_repeat_same_head};
#[cfg(all(any(unix, windows), feature = "sealed-first-index"))]
pub use observer::{index_first, index_first_record};

#[cfg(all(unix, feature = "sealed-first-index"))]
pub use observer::{
    RecordedProvidedVerification, observe_recorded_first_reads, observe_recorded_provided_diff,
    observe_recorded_verification, observe_sealed_health_inputs,
};

#[cfg(all(any(unix, windows), feature = "sealed-recorded-reader"))]
pub use observer::observe_sealed_status;

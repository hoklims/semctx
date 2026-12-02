#![forbid(unsafe_code)]

#[cfg(feature = "sealed-reader")]
mod observer;
#[cfg(any(feature = "sealed-reader", test))]
mod persisted;
#[cfg(feature = "sealed-reader")]
pub use observer::observe_sealed_index;

#[cfg(any(feature = "sealed-reader", test))]
type Failure = Box<dyn std::error::Error>;

#[cfg(all(any(unix, windows), feature = "sealed-first-index"))]
pub use observer::index_first;

#[cfg(all(unix, feature = "sealed-first-index"))]
pub use observer::{
    index_first_record, observe_recorded_verification, observe_sealed_health_inputs,
};

#[cfg(all(any(unix, windows), feature = "sealed-recorded-reader"))]
pub use observer::observe_sealed_status;

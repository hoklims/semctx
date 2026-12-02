#![forbid(unsafe_code)]

#[cfg(feature = "sealed-reader")]
mod observer;
#[cfg(any(feature = "sealed-reader", test))]
mod persisted;
#[cfg(feature = "sealed-reader")]
pub use observer::observe_sealed_index;

#[cfg(any(feature = "sealed-reader", test))]
type Failure = Box<dyn std::error::Error>;

#[cfg(all(unix, feature = "sealed-first-index"))]
pub use observer::{
    index_first, index_first_record, observe_recorded_verification, observe_sealed_health_inputs,
    observe_sealed_status,
};

#![forbid(unsafe_code)]

#[cfg(feature = "pinned-wasm")]
mod extractor;
#[cfg(feature = "pinned-wasm")]
pub use extractor::{RustSource, extract_rust, extract_rust_for_index};

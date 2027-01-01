//! Synchronous, redacted worker boundary. The host owns the Blob and result.
#![forbid(unsafe_code)]
#![cfg(all(target_arch = "wasm32", target_os = "unknown"))]

mod output;
mod reports;
mod web;
mod window;

pub use window::Failure;

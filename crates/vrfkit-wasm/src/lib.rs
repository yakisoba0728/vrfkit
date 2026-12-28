//! Browser ABI for the bounded, anonymous vrfview reader. No replay state
//! survives a call. The host owns the input Blob and the returned bytes.

#![forbid(unsafe_code)]

#[cfg(any(test, all(target_arch = "wasm32", target_os = "unknown")))]
mod output;
#[cfg(test)]
#[path = "../tests/support/mod.rs"]
mod support;
#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
mod web;
#[cfg(any(test, all(target_arch = "wasm32", target_os = "unknown")))]
mod window;

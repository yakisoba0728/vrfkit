#![forbid(unsafe_code)]

#[macro_use]
pub(crate) mod projection;

pub(crate) mod actors;
pub(crate) mod array;
pub(crate) mod checkpoint;
pub(crate) mod context;
pub(crate) mod counters;
pub(crate) mod groups;
pub(crate) mod json;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod paths;
pub(crate) mod players;
pub(crate) mod public_text;
pub mod records;
pub(crate) mod rpc;
pub(crate) mod stream;

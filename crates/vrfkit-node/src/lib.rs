#![forbid(unsafe_code)]

//! Node-API 8. Only owned inputs cross the libuv worker boundary.

mod error;
mod replay;
mod report;
#[cfg(test)]
mod tests;

use error::{Failure, guard};
use napi::bindgen_prelude::{AsyncTask, Buffer, Either, Either3};
use napi::{Env, Result, Task};
use napi_derive::napi;
use replay::{Replay, check_size};
use report::Validation;
use vrfkit::{SUPPORTED_BRANCHES, gameplay::timeline::EventMask, vrfview};

#[napi(catch_unwind)]
pub fn abi_version() -> u32 {
    1
}

#[napi(catch_unwind)]
pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

#[napi(catch_unwind)]
pub fn supported_builds() -> Vec<&'static str> {
    SUPPORTED_BRANCHES.to_vec()
}

#[napi(catch_unwind)]
pub fn inspect_path_sync(path: String, redact: bool) -> Result<String> {
    guard(|| Replay::path(&path)?.inspect(redact))
}

#[napi(catch_unwind)]
pub fn inspect_bytes_sync(bytes: &[u8], redact: bool) -> Result<String> {
    guard(|| Replay::bytes(bytes)?.inspect(redact))
}

enum Input {
    Path(String),
    Bytes { expected: usize, data: Vec<u8> },
}

/// A single-use staging object private to index.js. Only the synchronous
/// append call borrows a JS view, even when the caller supplies a Buffer.
#[napi]
pub struct Request {
    input: Option<Input>,
}

#[napi]
impl Request {
    #[napi(constructor, catch_unwind)]
    pub fn new(source: Either<String, u32>) -> Result<Self> {
        let input = match source {
            Either::A(path) => Input::Path(path),
            Either::B(length) => {
                check_size(u64::from(length))?;
                let expected = length as usize;
                let mut data = Vec::new();
                data.try_reserve_exact(expected)
                    .map_err(|_| Failure::Limit)?;
                Input::Bytes { expected, data }
            }
        };
        Ok(Self { input: Some(input) })
    }

    #[napi(catch_unwind)]
    pub fn append(&mut self, chunk: &[u8]) -> Result<()> {
        let Some(Input::Bytes { expected, data }) = &mut self.input else {
            return Err(Failure::Argument.into());
        };
        if chunk.len() > *expected - data.len() {
            return Err(Failure::Argument.into());
        }
        data.extend_from_slice(chunk);
        Ok(())
    }

    #[napi(catch_unwind)]
    pub fn inspect(&mut self, redact: bool) -> Result<AsyncTask<DecodeTask>> {
        self.start(Operation::Inspect(redact))
    }

    #[napi(catch_unwind)]
    pub fn validate(&mut self, redact: bool) -> Result<AsyncTask<DecodeTask>> {
        self.start(Operation::Validate(redact))
    }

    #[napi(catch_unwind)]
    pub fn gameplay(&mut self) -> Result<AsyncTask<DecodeTask>> {
        self.start(Operation::Gameplay)
    }

    #[napi(catch_unwind)]
    pub fn timeline(
        &mut self,
        categories: String,
        max_length: u32,
    ) -> Result<AsyncTask<DecodeTask>> {
        let mask = categories.parse().map_err(|_| Failure::Argument)?;
        self.start(Operation::Timeline(mask, max_length as usize))
    }

    #[napi(catch_unwind)]
    pub fn view(&mut self, hz: u16, gzip: bool) -> Result<AsyncTask<DecodeTask>> {
        let options = vrfview::Options::default()
            .with_sample_hz(hz)
            .map_err(|_| Failure::Argument)?;
        self.start(Operation::View(options, gzip))
    }
}

impl Request {
    fn start(&mut self, operation: Operation) -> Result<AsyncTask<DecodeTask>> {
        let input = self.input.take().ok_or(Failure::Argument)?;
        if let Input::Bytes { expected, data } = &input {
            if data.len() != *expected {
                return Err(Failure::Argument.into());
            }
        }
        Ok(AsyncTask::new(DecodeTask {
            input: Some(input),
            operation,
        }))
    }
}

#[derive(Clone, Copy)]
enum Operation {
    Inspect(bool),
    Validate(bool),
    Gameplay,
    Timeline(EventMask, usize),
    View(vrfview::Options, bool),
}

pub struct DecodeTask {
    input: Option<Input>,
    operation: Operation,
}

impl Task for DecodeTask {
    type Output = Either3<String, Validation, Buffer>;
    type JsValue = Self::Output;

    fn compute(&mut self) -> Result<Self::Output> {
        // Drop the potentially large input here, before the JS callback.
        let input = self.input.take().ok_or(Failure::Internal)?;
        let operation = self.operation;
        guard(move || {
            let replay = match &input {
                Input::Path(path) => Replay::path(path)?,
                Input::Bytes { data, .. } => Replay::bytes(data)?,
            };
            match operation {
                Operation::Inspect(redact) => replay.inspect(redact).map(Either3::A),
                Operation::Validate(redact) => replay.validate(redact).map(Either3::B),
                Operation::Gameplay => replay.gameplay().map(Either3::A),
                Operation::Timeline(mask, max_length) => {
                    replay.timeline(mask, max_length).map(Either3::A)
                }
                Operation::View(options, gzip) => {
                    Ok(Either3::C(Buffer::from(replay.view(options, gzip)?)))
                }
            }
        })
    }

    fn resolve(&mut self, _env: Env, result: Self::Output) -> Result<Self::JsValue> {
        Ok(result)
    }
}

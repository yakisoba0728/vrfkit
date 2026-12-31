#![forbid(unsafe_code)]
//! Borrow exact Python bytes for one detached call. Keep path I/O detached too.

use crate::error;
use pyo3::{
    prelude::*,
    types::{PyBytes, PyString},
};
use std::{
    io::Cursor,
    panic::{AssertUnwindSafe, catch_unwind},
    path::PathBuf,
};
use vrfkit::{
    Decoded, Preamble, ReadError, ReadOptions, RecordSink, ReplayFile, ReplayReader, ReplaySummary,
    ReplayVisitor,
};

pub const MAX_INPUT_BYTES: u64 = 1 << 28;

pub enum Source<'a> {
    Buffer(&'a [u8]),
    Path(CheckedPath),
}

pub struct CheckedPath {
    path: PathBuf,
    budget: u64,
}

fn check(length: u64, budget: u64) -> PyResult<()> {
    if length == 0 {
        return Err(error::VrfInputError::new_err("empty replay input"));
    }
    if length > budget {
        return Err(error::limit());
    }
    Ok(())
}

impl CheckedPath {
    // Reject pipes before opening. Check the handle's extent again before decoding.
    fn preflight(&self) -> PyResult<()> {
        let metadata = self.path.metadata().map_err(|_| error::input())?;
        if !metadata.is_file() {
            return Err(error::input());
        }
        check(metadata.len(), self.budget)
    }

    pub fn open(self) -> PyResult<ReplayFile> {
        self.preflight()?;
        let file = ReplayFile::open(self.path).map_err(error::classify)?;
        check(file.len(), self.budget)?;
        Ok(file)
    }
}

// Check the declared extent and limit before interpreting any header fields.
// The general Rust slice API intentionally has no file-reader header ceiling.
pub fn preamble(bytes: &[u8]) -> PyResult<Preamble> {
    vrfkit::read_preamble_seek(&mut Cursor::new(bytes)).map_err(|e| error::classify(e.into()))
}

impl<'a> Source<'a> {
    fn extract(value: &'a Bound<'_, PyAny>, budget: u64) -> PyResult<Self> {
        if !(1..=MAX_INPUT_BYTES).contains(&budget) {
            return Err(error::input());
        }
        if let Ok(bytes) = value.cast_exact::<PyBytes>() {
            let data = bytes.as_bytes();
            check(data.len() as u64, budget)?;
            return Ok(Self::Buffer(data));
        }
        let text = value.cast_exact::<PyString>().map_err(|_| error::input())?;
        let path = text.extract().map_err(|_| error::input())?;
        Ok(Self::Path(CheckedPath { path, budget }))
    }

    pub fn visit<V: ReplayVisitor>(
        self,
        options: ReadOptions,
        visitor: &mut V,
    ) -> PyResult<Result<ReplaySummary, ReadError<V::Error>>> {
        let options = options.with_serial(true);
        Ok(match self {
            Self::Buffer(bytes) => {
                ReplayReader::new(options).read_seek(std::io::Cursor::new(bytes), visitor)
            }
            Self::Path(path) => path.open()?.read(options, visitor, |_, _| Ok(())),
        })
    }

    pub fn project<S: RecordSink>(
        self,
        options: ReadOptions,
        mut sink: S,
        refused: impl Fn(S::Error) -> PyErr,
    ) -> PyResult<Decoded<S::Output>> {
        let summary = match self {
            Self::Buffer(bytes) => {
                if bytes.len() > vrfkit::MAX_HEADER_CHUNK_BYTES {
                    preamble(bytes)?;
                }
                ReplayReader::new(options).read(bytes, &mut sink)
            }
            // ReplayFile checks that the independent prefetch cursor has the
            // same extent as the checked handle. Keep only the active chunks.
            Self::Path(path) => path.open()?.read(options, &mut sink, |_, _| Ok(())),
        }
        .map_err(|cause| match cause {
            ReadError::Consumer(e) => refused(e),
            ReadError::InputLimit { .. } => error::limit(),
            ReadError::Replay(fault) => error::classify(fault),
        })?;
        let value = sink.finish(&summary).map_err(refused)?;
        Ok(Decoded { value, summary })
    }
}

pub fn run<T: Send>(
    py: Python<'_>,
    value: &Bound<'_, PyAny>,
    budget: u64,
    operation: impl FnOnce(Source<'_>) -> PyResult<T> + Send,
) -> PyResult<T> {
    py.check_signals()?;
    let source = Source::extract(value, budget)?;
    let outcome = py.detach(move || {
        // All decoder state is local. Preserve callback errors even when a
        // signal arrives after the visitor has already stopped.
        catch_unwind(AssertUnwindSafe(|| operation(source))).unwrap_or_else(|payload| {
            // A custom panic payload can itself panic in Drop. Reclaim the
            // original payload and never let a second unwind reach Python.
            if let Err(secondary) = catch_unwind(AssertUnwindSafe(|| drop(payload))) {
                std::mem::forget(secondary);
            }
            Err(error::decode())
        })
    })?;
    py.check_signals()?;
    Ok(outcome)
}

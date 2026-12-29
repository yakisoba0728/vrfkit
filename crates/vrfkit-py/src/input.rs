#![forbid(unsafe_code)]
//! Borrow exact Python bytes for one detached call. Keep path I/O detached too.

use crate::error;
use pyo3::{
    prelude::*,
    types::{PyBytes, PyString},
};
use std::{
    fs::File,
    io::Read,
    panic::{AssertUnwindSafe, catch_unwind},
    path::PathBuf,
};
use vrfkit::{ReadError, ReadOptions, ReplayFile, ReplayReader, ReplaySummary, ReplayVisitor};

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

    fn read(self) -> PyResult<Vec<u8>> {
        self.preflight()?;
        let mut file = File::open(self.path).map_err(|_| error::input())?;
        let metadata = file.metadata().map_err(|_| error::input())?;
        if !metadata.is_file() {
            return Err(error::input());
        }
        check(metadata.len(), self.budget)?;
        let size = metadata.len() as usize;
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(size).map_err(|_| error::limit())?;
        bytes.resize(size, 0);
        file.read_exact(&mut bytes).map_err(|_| error::input())?;
        if file.read(&mut [0]).map_err(|_| error::input())? != 0 {
            return Err(error::input());
        }
        Ok(bytes)
    }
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

    pub fn buffered<T>(self, operation: impl FnOnce(&[u8]) -> PyResult<T>) -> PyResult<T> {
        match self {
            Self::Buffer(bytes) => operation(bytes),
            Self::Path(path) => operation(&path.read()?),
        }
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
        catch_unwind(AssertUnwindSafe(|| operation(source)))
            .unwrap_or_else(|_| Err(error::decode()))
    })?;
    py.check_signals()?;
    Ok(outcome)
}

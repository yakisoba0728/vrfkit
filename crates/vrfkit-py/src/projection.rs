#![forbid(unsafe_code)]
//! Shared v1 formatter integration points. Never substitute a partial match.

use crate::error;
use pyo3::prelude::*;
use std::io::{self, Write};
use vrfkit::{ReplayEvent, ReplayReader};

const MAX_OUTPUT: usize = 512 << 20;

#[derive(Default)]
pub(crate) struct Output<const LIMIT: usize = MAX_OUTPUT> {
    bytes: Vec<u8>,
}

impl<const LIMIT: usize> Write for Output<LIMIT> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if data.len() > LIMIT - self.bytes.len() {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        self.bytes
            .try_reserve(data.len())
            .map_err(|_| io::ErrorKind::OutOfMemory)?;
        self.bytes.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub fn viewer(bytes: &[u8], hz: u16, gzip: bool) -> PyResult<Vec<u8>> {
    let mut output = Output::default();
    write_view(bytes, hz, gzip, &mut output)?;
    if !gzip {
        output.write_all(b"\n").map_err(|_| error::limit())?;
    }
    Ok(output.bytes)
}

// Wave 3C hook: replace the functions below with the shared viewer
// Options::read + Bundle::write_json / write_gzip. The gzip
// writer supplies its own LF. Keep structural errors on the same boundary.
pub const AVAILABLE: bool = false;

fn write_view(bytes: &[u8], _hz: u16, _gzip: bool, _output: &mut Output) -> PyResult<()> {
    unavailable(bytes)
}

pub fn unavailable<T>(bytes: &[u8]) -> PyResult<T> {
    ReplayReader::default()
        .read_seek(
            std::io::Cursor::new(bytes),
            &mut |_: ReplayEvent<'_>| Ok(()),
        )
        .map_err(error::stream)?;
    Err(error::VrfDecodeError::new_err(
        "projection unavailable in this build",
    ))
}

#![forbid(unsafe_code)]
//! Bound the serialized bytes, including the LF or the complete gzip member.

use crate::{error, input::Source};
use pyo3::prelude::*;
use std::io::{self, Write};
use vrfkit::vrfview::{Builder, Options, ViewError};

pub const AVAILABLE: bool = true;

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

pub fn viewer(source: Source<'_>, options: Options, gzip: bool) -> PyResult<Vec<u8>> {
    let builder = Builder::new(options);
    let bundle = source
        .project(builder.requirements(), builder, |err| match err {
            ViewError::Capacity => error::limit(),
            _ => error::decode(),
        })?
        .value;
    let mut output = Output::<MAX_OUTPUT>::default();
    if gzip {
        bundle.write_gzip(&mut output).map_err(|_| error::limit())?;
    } else {
        bundle.write_json(&mut output).map_err(|_| error::limit())?;
        output.write_all(b"\n").map_err(|_| error::limit())?;
    }
    Ok(output.bytes)
}

// SPDX-License-Identifier: Apache-2.0
use std::borrow::Cow;
use std::fs::File;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};

use pyo3::{
    prelude::*,
    types::{PyBytes, PyString},
};
use vrf_container::{ChunkIterator, ChunkType, parse_event_chunk, read_preamble};

use crate::{error::Error, inspect};

pub const MAX_INPUT_BYTES: u64 = 256 * 1024 * 1024;

pub enum Source<'a> {
    Bytes(&'a [u8]),
    Path(PathBuf),
}

fn check_size(size: u64, limit: u64) -> Result<(), Error> {
    match size {
        0 => Err(Error::Empty),
        n if n > limit => Err(Error::Limit),
        _ => Ok(()),
    }
}

fn open(path: &Path, limit: u64) -> Result<(File, u64), Error> {
    // Reject e.g. named pipes before an open that could wait for a writer.
    if !path.metadata()?.is_file() {
        return Err(Error::Input);
    }
    let file = File::open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(Error::Input);
    }
    check_size(metadata.len(), limit)?;
    Ok((file, metadata.len()))
}

impl<'a> Source<'a> {
    pub fn new(source: &'a Bound<'_, PyAny>, limit: u64) -> Result<Self, Error> {
        if !(1..=MAX_INPUT_BYTES).contains(&limit) {
            return Err(Error::Input);
        }
        if let Ok(value) = source.cast::<PyBytes>() {
            let bytes = value.as_bytes();
            check_size(bytes.len() as u64, limit)?;
            return Ok(Self::Bytes(bytes));
        }
        let path = source.cast_exact::<PyString>().map_err(|_| Error::Input)?;
        Ok(Self::Path(path.extract().map_err(|_| Error::Input)?))
    }

    pub fn inspect(self, limit: u64, redact: bool) -> Result<String, Error> {
        match self {
            Self::Bytes(data) => inspect::read(Cursor::new(data), data.len() as u64, redact),
            Self::Path(path) => {
                let (file, len) = open(&path, limit)?;
                inspect::read(file, len, redact)
            }
        }
    }

    pub fn decode<T>(
        self,
        limit: u64,
        run: impl FnOnce(&[u8], usize) -> Result<T, Error>,
    ) -> Result<T, Error> {
        // Use one checked handle for path inputs. The core path reader can
        // reopen by name for prefetch, bypassing a size check on a replaced file.
        let mut owned;
        let bytes = match self {
            Self::Bytes(data) => data,
            Self::Path(path) => {
                let (mut file, size) = open(&path, limit)?;
                let len = usize::try_from(size).map_err(|_| Error::Limit)?;
                owned = Vec::new();
                owned.try_reserve_exact(len).map_err(|_| Error::Limit)?;
                owned.resize(len, 0);
                file.read_exact(&mut owned)?;
                if file.read(&mut [0])? != 0 {
                    return Err(Error::Input);
                }
                &owned
            }
        };
        // Apply the file reader's bounded header policy to slices too.
        let offset = read_preamble(&mut Cursor::new(bytes))?.remaining_offset;
        run(bytes, offset)
    }
}

/// The CLI's block oracle ignores event bodies. ReplayReader additionally
/// parses event envelopes before calling its consumer. Exclude only unreadable
/// event envelopes from this pass, retaining all framing checks and every
/// ReplayData byte. Normal inputs remain borrowed.
pub fn validation_stream(bytes: &[u8], offset: usize) -> Result<Cow<'_, [u8]>, Error> {
    let mut chunks = ChunkIterator::new(bytes, offset);
    let mut filtered = Vec::new();
    let mut start = 0;
    while let Some(chunk) = chunks.next_chunk()? {
        if chunk.chunk_type == ChunkType::Event
            && parse_event_chunk(&bytes[chunk.data_offset..chunks.position()]).is_err()
        {
            if start == 0 {
                filtered
                    .try_reserve_exact(bytes.len())
                    .map_err(|_| Error::Limit)?;
            }
            filtered.extend_from_slice(&bytes[start..chunk.data_offset - 8]);
            start = chunks.position();
        }
    }
    if start == 0 {
        return Ok(Cow::Borrowed(bytes));
    }
    filtered.extend_from_slice(&bytes[start..]);
    Ok(Cow::Owned(filtered))
}

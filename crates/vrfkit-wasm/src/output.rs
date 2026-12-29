#![forbid(unsafe_code)]

//! A document is replayable without allocating its encoded representation.

use crate::Failure;
use std::io::{self, BufWriter, Write};

pub type Document<'a> = dyn Fn(&mut dyn Write) -> io::Result<()> + 'a;
pub const MAX_OUTPUT: u32 = 32 << 20;

struct Destination<F> {
    offset: u32,
    end: u32,
    overflow: bool,
    emit: F,
}

impl<F: FnMut(u32, &[u8])> Write for Destination<F> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if self.overflow || data.len() > (self.end - self.offset) as usize {
            self.overflow = true;
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        if !data.is_empty() {
            (self.emit)(self.offset, data);
            self.offset += data.len() as u32;
        }
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Refuse over-budget documents before asking JS for an allocation.
pub fn count(document: &Document<'_>) -> Result<u32, Failure> {
    let mut counter = Destination {
        offset: 0,
        end: MAX_OUTPUT,
        overflow: false,
        emit: |_: u32, _: &[u8]| {},
    };
    let result = document(&mut counter);
    if counter.overflow {
        return Err(Failure::OutputLimit);
    }
    result.map_err(|_| Failure::Serialize)?;
    match counter.offset {
        0 => Err(Failure::Serialize),
        size => Ok(size),
    }
}

pub fn write(
    document: &Document<'_>,
    expected: u32,
    emit: impl FnMut(u32, &[u8]),
) -> Result<(), Failure> {
    if expected > MAX_OUTPUT {
        return Err(Failure::OutputLimit);
    }
    let mut dest = Destination {
        offset: 0,
        end: expected,
        overflow: false,
        emit,
    };
    let mut buffered = BufWriter::with_capacity(64 << 10, &mut dest);
    let status = document(&mut buffered).and_then(|()| buffered.flush());
    // In particular, do not retry a failed write when dropping the buffer.
    let _ = buffered.into_parts();
    if status.is_err() || dest.overflow || dest.offset != expected || expected == 0 {
        return Err(Failure::Serialize);
    }
    Ok(())
}

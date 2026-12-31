#![forbid(unsafe_code)]

//! A range becomes readable only after the entire callback succeeds.

use std::io::{self, ErrorKind, Read, Seek, SeekFrom};
pub use vrfkit::vrfview::browser::Failure;
use vrfkit::vrfview::{
    Bundle,
    browser::{self, MAX_INPUT_BYTES, MAX_WINDOW_BYTES},
};

pub struct Window<F> {
    size: u32,
    cursor: u32,
    cached: std::ops::Range<u32>,
    scratch: Vec<u8>,
    fetch: F,
}

impl<F> Window<F> {
    pub fn new(bytes: f64, fetch: F) -> Result<Self, Failure> {
        if !(1.0..=f64::from(MAX_INPUT_BYTES)).contains(&bytes) || bytes != bytes.trunc() {
            return Err(Failure::InputSize);
        }
        let size = bytes as u32;
        let capacity = MAX_WINDOW_BYTES.min(size as usize);
        let mut scratch = Vec::new();
        scratch
            .try_reserve_exact(capacity)
            .map_err(|_| Failure::Budget)?;
        scratch.resize(capacity, 0);
        Ok(Self {
            size,
            cursor: 0,
            cached: 0..0,
            scratch,
            fetch,
        })
    }
}

impl<F: FnMut(u32, &mut [u8]) -> io::Result<()>> Read for Window<F> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() || self.cursor == self.size {
            return Ok(0);
        }
        if !self.cached.contains(&self.cursor) {
            self.cached = 0..0;
            let len = (self.size - self.cursor).min(MAX_WINDOW_BYTES as u32);
            (self.fetch)(self.cursor, &mut self.scratch[..len as usize])?;
            self.cached = self.cursor..self.cursor + len;
        }
        let offset = (self.cursor - self.cached.start) as usize;
        let copied = out.len().min((self.cached.end - self.cursor) as usize);
        out[..copied].copy_from_slice(&self.scratch[offset..offset + copied]);
        self.cursor += copied as u32;
        Ok(copied)
    }
}

impl<F> Seek for Window<F> {
    fn seek(&mut self, request: SeekFrom) -> io::Result<u64> {
        let end = u64::from(self.size);
        let cursor = match request {
            SeekFrom::Start(at) => Some(at),
            SeekFrom::Current(delta) => u64::from(self.cursor).checked_add_signed(delta),
            SeekFrom::End(delta) => end.checked_add_signed(delta),
        }
        .filter(|&pos| pos <= end)
        .ok_or(ErrorKind::InvalidInput)?;
        if request == SeekFrom::End(0) {
            // Each engine traversal starts with an extent probe.
            self.cached = 0..0;
        }
        self.cursor = cursor as u32;
        Ok(cursor)
    }
}

/// Release the input window and callback buffers before JS allocates the result.
pub fn convert_bounded_stream<F>(
    mut input: Window<F>,
    mut progress: impl FnMut(u32, u32, u32) -> Result<(), Failure>,
) -> Result<(Bundle, u32), Failure>
where
    F: FnMut(u32, &mut [u8]) -> io::Result<()>,
{
    browser::convert_counted(&mut input, |phase, done, total| {
        progress(phase as u32, done, total)
    })
}

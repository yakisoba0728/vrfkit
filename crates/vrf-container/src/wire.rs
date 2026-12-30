#![forbid(unsafe_code)]

//! Byte-granular fields shared by the metadata and labelled chunk layouts.
//! Named fixed-width fields report bytes. FString errors keep bit positions.

use crate::ContainerError as Error;
use std::borrow::Cow;
use std::io::{self, Read};
use vrf_base::{Cursor, MAX_ARCHIVE_FSTRING_BYTES};

pub(crate) struct Fields<'a>(Cursor<'a>);

impl<'a> Fields<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Self(Cursor::new(bytes))
    }

    pub fn used(&self) -> usize {
        (self.0.bit_pos() / 8) as usize
    }

    pub fn left(&self) -> usize {
        (self.0.remaining() / 8) as usize
    }

    fn short(&self, context: &'static str, needed: usize) -> Error {
        Error::Truncated {
            context,
            needed,
            available: self.left(),
        }
    }

    pub fn u16(&mut self, name: &'static str) -> Result<u16, Error> {
        self.0.read_u16().map_err(|_| self.short(name, 2))
    }

    pub fn word(&mut self, name: &'static str) -> Result<u32, Error> {
        self.0.read_u32().map_err(|_| self.short(name, 4))
    }

    pub fn byte(&mut self) -> Result<u8, Error> {
        Ok(self.0.read_u8()?)
    }

    pub fn float(&mut self, name: &'static str) -> Result<f32, Error> {
        self.word(name).map(f32::from_bits)
    }

    pub fn guid(&mut self) -> Result<[u32; 4], Error> {
        let mut words = [0; 4];
        for w in &mut words {
            *w = self.word("guid")?;
        }
        Ok(words)
    }

    pub fn count(
        &mut self,
        name: &'static str,
        field: &'static str,
        max: i32,
    ) -> Result<usize, Error> {
        let count = self.word(name)? as i32;
        if (0..=max).contains(&count) {
            Ok(count as usize)
        } else {
            Err(Error::CountOverflow { field, count, max })
        }
    }

    pub fn text(&mut self, context: &'static str) -> Result<String, Error> {
        self.limited_text(context, MAX_ARCHIVE_FSTRING_BYTES)
    }

    pub fn text_cow(&mut self, context: &'static str) -> Result<Cow<'a, str>, Error> {
        self.0
            .read_fstring_cow(MAX_ARCHIVE_FSTRING_BYTES)
            .map_err(|source| Error::FString { context, source })
    }

    pub fn limited_text(&mut self, context: &'static str, limit: i64) -> Result<String, Error> {
        self.0
            .read_fstring(limit)
            .map_err(|source| Error::FString { context, source })
    }

    /// All field reads, including the string bodies, are whole bytes.
    pub fn bytes(&mut self, n: usize) -> Result<&'a [u8], Error> {
        let body = self.0.take(n as u64 * 8)?;
        Ok(body.as_bytes().expect("whole byte fields"))
    }
}

/// Only used at fixed offsets in validated headers.
pub(crate) fn word(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}

/// Incremental, bounded lookahead for variable-width metadata. The slice
/// parser gets the actual bytes on EOF, preserving structural errors.
pub(crate) struct Prefix<R> {
    input: R,
    pub bytes: Vec<u8>,
}

impl<R: Read> Prefix<R> {
    pub fn new(input: R) -> Self {
        Self {
            input,
            bytes: Vec::with_capacity(128),
        }
    }

    /// Append at most n bytes. Small reads use the current capacity.
    pub fn pull(&mut self, n: usize) -> io::Result<bool> {
        let len = self
            .input
            .by_ref()
            .take(n as u64)
            .read_to_end(&mut self.bytes)?;
        Ok(len == n)
    }

    pub fn last_i32(&self) -> i32 {
        i32::from_le_bytes(*self.bytes.last_chunk().expect("just read length"))
    }

    pub fn string_body(&mut self, limit: i64) -> io::Result<bool> {
        let n = i64::from(self.last_i32());
        let bytes = if n < 0 { -2 * n } else { n };
        if bytes > limit {
            return Ok(false);
        }
        self.pull(bytes as usize)
    }
}

#![forbid(unsafe_code)]

//! A logical cursor over a stable file. Skipping a body or moving between
//! compressed control words costs no syscall. Reads still go through the
//! container's normal extent, preflight and exact-read checks.

use std::fs::{File, Metadata};
use std::io::{self, Read, Seek, SeekFrom};
use std::os::unix::fs::FileExt;

pub(super) struct FileCursor<'a> {
    file: &'a File,
    position: u64,
}

impl<'a> FileCursor<'a> {
    pub fn new(file: &'a File, position: u64) -> Self {
        Self { file, position }
    }

    pub fn metadata(&self) -> io::Result<Metadata> {
        self.file.metadata()
    }

    pub fn file(&self) -> &'a File {
        self.file
    }
}

impl Read for FileCursor<'_> {
    fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
        let n = self.file.read_at(dst, self.position)?;
        self.position += n as u64;
        Ok(n)
    }
}

impl Seek for FileCursor<'_> {
    fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
        self.position = match from {
            SeekFrom::Start(pos) => Some(pos),
            SeekFrom::Current(delta) => self.position.checked_add_signed(delta),
            SeekFrom::End(delta) => self.metadata()?.len().checked_add_signed(delta),
        }
        .filter(|&pos| pos <= i64::MAX as u64)
        .ok_or(io::ErrorKind::InvalidInput)?;
        Ok(self.position)
    }
}

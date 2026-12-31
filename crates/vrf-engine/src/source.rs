#![forbid(unsafe_code)]

//! A cursor advances its logical position only after checking the entire
//! declared extent. Each body must then be read, inflated or skipped once.

use crate::{CheckpointMetadata, Fault};
use std::collections::TryReserveError;
use std::io::{self, Read, Seek, SeekFrom};
use vrf_container::{
    ChunkType, ContainerError, InflateContext, MAX_ENCODED_CHUNK_SIZE, Preamble, inflate,
    inflate_seek, parse_checkpoint_chunk_with_id, read_checkpoint_header_with_id,
    read_chunk_header, read_preamble_seek,
};
use vrf_records::CheckpointIdentity;

#[cfg(all(feature = "native", not(target_arch = "wasm32")))]
use std::fs::File;

#[cfg(all(feature = "native", not(target_arch = "wasm32")))]
mod native;

#[cfg(all(feature = "native", not(target_arch = "wasm32"), unix))]
mod positioned;
#[cfg(all(feature = "native", not(target_arch = "wasm32"), unix))]
use positioned::FileCursor;
#[cfg(all(feature = "native", not(target_arch = "wasm32"), not(unix)))]
type FileCursor<'a> = &'a mut File;

pub(crate) trait ReadSeek: Read + Seek {}
impl<T: Read + Seek> ReadSeek for T {}

pub(crate) struct Source<'a> {
    inner: Input<'a>,
    pub len: u64,
    pub pos: u64,
    #[cfg(feature = "browser")]
    pub budget: Option<crate::browser::Budget>,
}

enum Input<'a> {
    Slice(&'a [u8]),
    Seek(&'a mut dyn ReadSeek),
    #[cfg(all(feature = "native", not(target_arch = "wasm32")))]
    File(FileCursor<'a>),
}

pub(crate) fn at_checkpoint(index: u32, id: Option<&str>, error: impl Into<Fault>) -> Fault {
    Fault::Checkpoint {
        checkpoint_index: index,
        checkpoint_id: id.map(Into::into),
        error: Box::new(error.into()),
    }
}

pub(crate) fn size_limit(size: usize) -> Result<(), Fault> {
    if size > MAX_ENCODED_CHUNK_SIZE as usize {
        return Err(ContainerError::InvalidChunkSize {
            size: i32::try_from(size).unwrap_or(i32::MAX),
        }
        .into());
    }
    Ok(())
}

pub(crate) fn seek_to<R: Seek + ?Sized>(input: &mut R, pos: u64) -> io::Result<()> {
    if input.seek(SeekFrom::Start(pos))? != pos {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(())
}

// Keep the allocator error as the source, but identify what the reader
// requested without formatting a new string under memory pressure.
#[derive(Debug, thiserror::Error)]
pub(crate) enum AllocationError {
    #[error("cannot reserve {0} bytes for a chunk")]
    Chunk(usize, #[source] TryReserveError),
    #[cfg(all(feature = "native", not(target_arch = "wasm32")))]
    #[error("cannot reserve checkpoint index entry")]
    Index(#[source] TryReserveError),
}

impl AllocationError {
    pub(crate) fn into_io(self) -> io::Error {
        io::Error::new(io::ErrorKind::OutOfMemory, self)
    }
}

fn reserve(buf: &mut Vec<u8>, size: usize) -> Result<(), TryReserveError> {
    if buf.len() < size {
        buf.try_reserve_exact(size - buf.len())?;
        buf.resize(size, 0);
    }
    Ok(())
}

impl<'a> Source<'a> {
    fn new(inner: Input<'a>, len: u64, pos: u64) -> Self {
        Self {
            inner,
            len,
            pos,
            #[cfg(feature = "browser")]
            budget: None,
        }
    }

    pub fn slice(bytes: &'a [u8], pos: u64) -> Self {
        Self::new(Input::Slice(bytes), bytes.len() as u64, pos)
    }

    #[cfg(all(feature = "native", not(target_arch = "wasm32")))]
    pub fn slice_bytes(&self) -> Option<&'a [u8]> {
        match self.inner {
            Input::Slice(data) => Some(data),
            _ => None,
        }
    }

    pub fn seek(input: &'a mut dyn ReadSeek) -> Result<(Preamble, Self), Fault> {
        let len = input.seek(SeekFrom::End(0))?;
        let metadata = read_preamble_seek(input)?;
        let pos = metadata.remaining_offset as u64;
        if pos > len {
            return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into());
        }
        Ok((metadata, Self::new(Input::Seek(input), len, pos)))
    }

    #[cfg(feature = "browser")]
    pub fn window(input: &'a mut dyn ReadSeek, len: u64, pos: u64) -> Self {
        let mut source = Self::new(Input::Seek(input), len, pos);
        source.budget = Some(crate::browser::Budget::default());
        source
    }

    #[cfg(all(feature = "native", not(target_arch = "wasm32")))]
    pub fn file(input: &'a mut File, len: u64, pos: u64) -> Self {
        #[cfg(unix)]
        let input = FileCursor::new(input, pos);
        Self::new(Input::File(input), len, pos)
    }

    #[cfg(all(feature = "native", not(target_arch = "wasm32"), unix))]
    pub fn file_handle(&self) -> Option<&File> {
        match &self.inner {
            Input::File(cursor) => Some(cursor.file()),
            _ => None,
        }
    }

    /// Both slice and file inputs use the checked physical header parser.
    pub fn next(&mut self) -> Result<Option<(ChunkType, usize)>, Fault> {
        let remaining = self
            .len
            .checked_sub(self.pos)
            .ok_or_else(|| io::Error::from(io::ErrorKind::UnexpectedEof))?;
        let header = match &mut self.inner {
            Input::Slice(data) => read_chunk_header(&mut &data[self.pos as usize..], remaining)?,
            Input::Seek(input) => read_chunk_header(*input, remaining)?,
            #[cfg(all(feature = "native", not(target_arch = "wasm32")))]
            Input::File(file) => {
                if remaining == 0 && file.metadata()?.len() != self.len {
                    return Err(io::Error::other("replay length changed while reading").into());
                }
                read_chunk_header(file, remaining)?
            }
        };
        if let Some((kind, size)) = header {
            #[cfg(feature = "browser")]
            if let Some(budget) = &mut self.budget {
                budget.header(kind, size)?;
            }
            #[cfg(not(feature = "browser"))]
            let _ = kind;
            self.pos += 8 + size as u64;
        }
        Ok(header)
    }

    pub fn skip(&mut self) -> Result<(), Fault> {
        match &mut self.inner {
            Input::Slice(_) => {}
            Input::Seek(input) => seek_to(*input, self.pos)?,
            #[cfg(all(feature = "native", not(target_arch = "wasm32")))]
            Input::File(file) => seek_to(file, self.pos)?,
        }
        Ok(())
    }

    pub fn event<'s>(&'s mut self, size: usize, buf: &'s mut Vec<u8>) -> Result<&'s [u8], Fault> {
        let end = self.pos as usize;
        let input: &mut dyn ReadSeek = match &mut self.inner {
            Input::Slice(data) => return Ok(&data[end - size..end]),
            Input::Seek(input) => *input,
            #[cfg(all(feature = "native", not(target_arch = "wasm32")))]
            Input::File(file) => file,
        };
        size_limit(size)?;
        reserve(buf, size).map_err(|err| {
            #[cfg(feature = "browser")]
            if self.budget.is_some() {
                return io::ErrorKind::OutOfMemory.into();
            }
            AllocationError::Chunk(size, err).into_io()
        })?;
        input.read_exact(&mut buf[..size])?;
        Ok(&buf[..size])
    }

    /// Count-only readers still observe body I/O failures. Do not grow the
    /// frame allocation just to discard an uninterpreted event.
    pub fn discard_event(&mut self, size: usize, scratch: &mut Vec<u8>) -> Result<(), Fault> {
        let input: &mut dyn ReadSeek = match &mut self.inner {
            Input::Slice(_) => return Ok(()),
            Input::Seek(input) => *input,
            #[cfg(all(feature = "native", not(target_arch = "wasm32")))]
            Input::File(file) => file,
        };
        size_limit(size)?;
        let window = size.min(8192);
        reserve(scratch, window).map_err(|err| AllocationError::Chunk(window, err).into_io())?;
        let mut left = size;
        while left > 0 {
            let n = left.min(window);
            input.read_exact(&mut scratch[..n])?;
            left -= n;
        }
        Ok(())
    }

    pub fn data(
        &mut self,
        size: usize,
        context: InflateContext,
        buf: &mut Vec<u8>,
    ) -> Result<usize, Fault> {
        let info = match &mut self.inner {
            Input::Slice(data) => {
                let end = self.pos as usize;
                inflate(&data[end - size..end], context, buf)?
            }
            Input::Seek(input) => {
                #[cfg(feature = "browser")]
                if let Some(budget) = &mut self.budget {
                    return budget.inflate(*input, size, context, buf);
                }
                inflate_seek(input, size, context, buf)?
            }
            #[cfg(all(feature = "native", not(target_arch = "wasm32")))]
            Input::File(file) => native::replay_data(file, size, context, buf)?,
        };
        Ok(info.trailing_bytes)
    }

    pub fn checkpoint<'s>(
        &'s mut self,
        size: usize,
        index: u32,
        context: InflateContext,
        buf: &'s mut Vec<u8>,
    ) -> Result<(CheckpointMetadata, &'s [u8]), Fault> {
        match &mut self.inner {
            Input::Slice(data) => {
                let end = self.pos as usize;
                let body = &data[end - size..end];
                if context == InflateContext::checkpoint(false, false) {
                    return checkpoint_slice(body, index);
                }
                Ok((checkpoint_into(body, index, context, buf)?, buf))
            }
            Input::Seek(input) => checkpoint_seek(*input, self.pos, size, index, context, buf),
            #[cfg(all(feature = "native", not(target_arch = "wasm32")))]
            Input::File(file) => native::checkpoint(file, self.pos, size, index, context, buf),
        }
    }
}

fn checkpoint_seek<'s>(
    mut input: &mut dyn ReadSeek,
    end: u64,
    size: usize,
    index: u32,
    context: InflateContext,
    buf: &'s mut Vec<u8>,
) -> Result<(CheckpointMetadata, &'s [u8]), Fault> {
    size_limit(size)?;
    let cp = read_checkpoint_header_with_id(&mut *input, size)
        .map_err(|(id, err)| at_checkpoint(index, id.as_deref(), err))?;
    let info = inflate_seek(&mut input, cp.archive.len(), context, buf)
        .map_err(|err| at_checkpoint(index, Some(&cp.id), err))?;
    if cp.trailing_bytes != 0 {
        seek_to(input, end)?;
    }
    let meta = CheckpointMetadata {
        identity: CheckpointIdentity::new(index, cp.id),
        group: cp.group,
        metadata: cp.metadata,
        time1: cp.time1,
        time2: cp.time2,
        archive_size_bytes: cp.archive.len() as u64,
        trailing_bytes: (cp.trailing_bytes + info.trailing_bytes) as u64,
    };
    Ok((meta, buf))
}

fn checkpoint_into(
    body: &[u8],
    index: u32,
    context: InflateContext,
    buf: &mut Vec<u8>,
) -> Result<CheckpointMetadata, Fault> {
    let (mut meta, archive) = checkpoint_slice(body, index)?;
    let info = inflate(archive, context, buf)
        .map_err(|err| at_checkpoint(index, Some(&meta.identity.checkpoint_id), err))?;
    meta.trailing_bytes += info.trailing_bytes as u64;
    Ok(meta)
}

fn checkpoint_slice(body: &[u8], index: u32) -> Result<(CheckpointMetadata, &[u8]), Fault> {
    let cp = parse_checkpoint_chunk_with_id(body)
        .map_err(|(id, err)| at_checkpoint(index, id.as_deref(), err))?;
    let meta = CheckpointMetadata {
        identity: CheckpointIdentity::new(index, cp.id),
        group: cp.group,
        metadata: cp.metadata,
        time1: cp.time1,
        time2: cp.time2,
        archive_size_bytes: cp.archive.len() as u64,
        trailing_bytes: cp.trailing_bytes as u64,
    };
    Ok((meta, cp.archive))
}

/// Guard custom readers before passing them to the standard library's
/// read_exact/read_to_end and the archive codec.
pub(crate) struct Checked<R>(pub R);

impl<R: Read> Read for Checked<R> {
    fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
        let n = self.0.read(dst)?;
        if n > dst.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "input reported more bytes than requested",
            ));
        }
        Ok(n)
    }
}

impl<R: Seek> Seek for Checked<R> {
    fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
        let pos = self.0.seek(from)?;
        if matches!(from, SeekFrom::Start(expected) if expected != pos) {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(pos)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plaintext_checkpoint_borrows_only_the_archive_and_refuses_encryption() {
        let body = vrf_testkit::container::checkpoint(2, b"plain", 7);
        let mut input = Source::slice(&body, body.len() as u64);
        let mut scratch = Vec::new();
        let (meta, bytes) = input
            .checkpoint(
                body.len(),
                2,
                InflateContext::checkpoint(false, false),
                &mut scratch,
            )
            .unwrap();
        assert_eq!(meta.trailing_bytes, 7);
        assert_eq!(bytes, b"plain");
        assert!(body.as_ptr_range().contains(&bytes.as_ptr()));
        assert_eq!(scratch.capacity(), 0);
        let error = input
            .checkpoint(
                body.len(),
                2,
                InflateContext::checkpoint(false, true),
                &mut scratch,
            )
            .unwrap_err();
        let Fault::Checkpoint {
            checkpoint_index,
            error,
            ..
        } = error
        else {
            panic!()
        };
        assert_eq!(checkpoint_index, 2);
        let Fault::Container(cause) = *error else {
            panic!()
        };
        assert!(matches!(
            cause.downcast_ref::<ContainerError>(),
            Some(ContainerError::EncryptedNotSupported)
        ));
    }

    #[test]
    fn failed_reservations_name_the_request_and_preserve_the_cause() {
        // Force a capacity overflow without actually exhausting the allocator.
        let mut buf = vec![1, 2, 3];
        let err = reserve(&mut buf, usize::MAX).unwrap_err();
        assert_eq!(buf, [1, 2, 3]);
        let check = |err: io::Error, expected: &str| {
            assert_eq!(err.kind(), io::ErrorKind::OutOfMemory);
            assert_eq!(err.to_string(), expected);
            assert!(
                err.get_ref()
                    .unwrap()
                    .source()
                    .unwrap()
                    .is::<TryReserveError>()
            );
        };
        check(
            AllocationError::Chunk(usize::MAX, err).into_io(),
            &format!("cannot reserve {} bytes for a chunk", usize::MAX),
        );
        #[cfg(all(feature = "native", not(target_arch = "wasm32")))]
        check(
            AllocationError::Index(buf.try_reserve(usize::MAX).unwrap_err()).into_io(),
            "cannot reserve checkpoint index entry",
        );
    }
}

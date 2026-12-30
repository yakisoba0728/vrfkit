#![forbid(unsafe_code)]

//! File-oriented archive reads. Check the physical extent first, retain
//! control words, then fetch bounded bodies while decoding.

use super::{
    InflateContext, Inflated, MermaidPolicy, ReadError, check_body_size, prepare, read_frame,
};
use std::io::{self, Read, Seek, SeekFrom};

/// Inflate one complete body from the current position on a stable seekable
/// source with the replay-compatible policy. On success the next read starts
/// after the supplied extent, including any unused outer bytes.
pub fn inflate_seek(
    reader: &mut (impl Read + Seek),
    size: usize,
    context: InflateContext,
    out: &mut Vec<u8>,
) -> Result<Inflated, ReadError> {
    inflate_seek_with_policy(reader, size, context, MermaidPolicy::default(), out)
}

/// Seekable inflation with an explicit dictionary policy. Keep the source
/// stable for both passes. Only checked framing words are retained during
/// preflight. Unused tails are skipped. Every error clears the output.
pub fn inflate_seek_with_policy(
    reader: &mut (impl Read + Seek),
    size: usize,
    context: InflateContext,
    policy: MermaidPolicy,
    out: &mut Vec<u8>,
) -> Result<Inflated, ReadError> {
    read_seek_body(reader, size, context, policy, out).inspect_err(|_| out.clear())
}

fn read_seek_body(
    reader: &mut (impl Read + Seek),
    size: usize,
    context: InflateContext,
    policy: MermaidPolicy,
    out: &mut Vec<u8>,
) -> Result<Inflated, ReadError> {
    check_body_size(size)?;
    let start = reader.stream_position()?;
    let end = start
        .checked_add(size as u64)
        .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidData))?;
    if size != 0 {
        // A successful seek alone cannot establish a regular file's extent.
        seek_to(reader, end - 1)?;
        reader.read_exact(&mut [0])?;
        seek_to(reader, start)?;
    }
    let result = read_frame(reader, size, context).and_then(|frame| {
        let unread = if frame.compressed {
            crate::codec::decode_seek(
                reader,
                start + frame.input.start as u64,
                frame.input.len(),
                frame.output,
                policy,
                out,
            )?
        } else {
            prepare(out, frame.output)?;
            out.resize(frame.output, 0);
            reader.read_exact(out)?;
            0
        };
        Ok(frame.finish(size, unread, out.len())?)
    });
    if !matches!(result, Err(ReadError::Io(_))) {
        seek_to(reader, end)?;
    }
    result
}

fn seek_to(reader: &mut impl Seek, offset: u64) -> io::Result<()> {
    if reader.seek(SeekFrom::Start(offset))? != offset {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(())
}

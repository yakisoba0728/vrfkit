//! Serial main-stream input for the opt-in browser route. All skipped extents
//! are validated but their bodies are never buffered.

use super::read_error;
use crate::{
    ReadError, ReadOptions, ReplayEvent, ReplaySummary,
    error::CliError,
    pass::{Chunk, Replay},
    reader::read_input,
};
use std::io::{self, ErrorKind, Read, Seek, SeekFrom};
use vrf_container::{
    ChunkType, ContainerError, parse_replay_data_meta, read_chunk_header, read_preamble,
    read_replay_data_into,
};

const MIB: usize = 1024 * 1024;
const MAX_HEADER: usize = MIB;
const MAX_HEADERS: usize = 65_536;
const MAX_EVENT: usize = MIB;
const MAX_EVENTS: usize = 16 * MIB;
const MAX_DATA: usize = 32 * MIB;
const MAX_PLAIN: usize = 512 * MIB;

fn budget() -> io::Error {
    ErrorKind::OutOfMemory.into()
}

fn charge(used: &mut usize, amount: usize, limit: usize) -> io::Result<()> {
    *used = used
        .checked_add(amount)
        .filter(|&n| n <= limit)
        .ok_or_else(budget)?;
    Ok(())
}

// read_preamble seeks to the start of each section, reading a bounded info
// prefix first and the 8-byte header plus its declared payload second. Bound
// every such read run, including on a short-reading or inconsistent source.
struct Prefix<'a, R> {
    input: &'a mut R,
    total: u64,
    left: usize,
}

impl<R: Read> Read for Prefix<'_, R> {
    fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
        if self.left == 0 && !dst.is_empty() {
            return Err(budget());
        }
        let len = self.left.min(dst.len());
        let n = self.input.read(&mut dst[..len])?;
        if n > len {
            return Err(ErrorKind::InvalidData.into());
        }
        self.left -= n;
        Ok(n)
    }
}

impl<R: Seek> Seek for Prefix<'_, R> {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        let at = self.input.seek(pos)?;
        if at > self.total || pos == SeekFrom::End(0) && at != self.total {
            return Err(ErrorKind::InvalidData.into());
        }
        self.left = MAX_HEADER + 8;
        Ok(at)
    }
}

/// One traversal. Both callbacks preserve the original consumer error.
pub(crate) fn read<R: Read + Seek, E>(
    input: &mut R,
    total: u32,
    options: ReadOptions,
    consumer: impl FnMut(ReplayEvent<'_>) -> Result<(), E>,
    mut progress: impl FnMut(u32) -> Result<(), E>,
) -> Result<ReplaySummary, ReadError<E>> {
    let metadata = read_preamble(&mut Prefix {
        input,
        total: total.into(),
        left: 0,
    })
    .map_err(read_error)?;
    if metadata.info.encrypted {
        return Err(CliError::Container(ContainerError::EncryptedNotSupported).into());
    }
    let mut stopped = None;
    let result = read_input(
        metadata,
        options.with_checkpoints(false),
        consumer,
        |replay, accept| {
            walk(input, total, replay, accept, |at| {
                progress(at).map_err(|error| {
                    stopped = Some(error);
                    CliError::Io(ErrorKind::Interrupted.into())
                })
            })
        },
    );
    match stopped {
        Some(error) => Err(ReadError::Consumer(error)),
        None => result,
    }
}

fn walk<R: Read + Seek>(
    input: &mut R,
    total: u32,
    replay: &Replay<'_>,
    accept: &mut dyn FnMut(Chunk<'_>) -> Result<(), CliError>,
    mut progress: impl FnMut(u32) -> Result<(), CliError>,
) -> Result<u64, CliError> {
    let (mut headers, mut events, mut plain, mut unknown) = (0, 0, 0, 0);
    let mut buf = Vec::new();
    let mut pos = replay.first_chunk as u64;
    let end = u64::from(total);
    while let Some((kind, size)) = read_chunk_header(
        input,
        end.checked_sub(pos)
            .ok_or(ErrorKind::UnexpectedEof)
            .map_err(io::Error::from)?,
    )
    .map_err(read_error)?
    {
        charge(&mut headers, 1, MAX_HEADERS)?;
        // read_chunk_header already checked the complete body against end - pos.
        pos += 8 + size as u64;
        match kind {
            ChunkType::ReplayData => {
                if size > MAX_DATA {
                    return Err(budget().into());
                }
                // Inspect the same bytes the decoder will consume. Replaying the
                // prefix avoids both a seek and a second, possibly changed, size.
                let mut meta = [0; 16];
                let prefix = &mut meta[..size.min(16)];
                input.read_exact(prefix)?;
                let declared = parse_replay_data_meta(prefix)?.memory_size_in_bytes as usize;
                if declared > MAX_DATA {
                    return Err(budget().into());
                }
                charge(&mut plain, declared, MAX_PLAIN)?;
                let unread = read_replay_data_into(
                    (&*prefix).chain(&mut *input),
                    size,
                    replay.compressed,
                    replay.encrypted,
                    &mut buf,
                )
                .map_err(read_error)?;
                accept(Chunk::ReplayData(&buf, unread))?;
            }
            ChunkType::Event => {
                if size > MAX_EVENT {
                    return Err(budget().into());
                }
                charge(&mut events, size, MAX_EVENTS)?;
                if size > buf.len() {
                    buf.try_reserve_exact(size - buf.len())
                        .map_err(|_| budget())?;
                    buf.resize(size, 0);
                }
                input.read_exact(&mut buf[..size])?;
                accept(Chunk::Event(&buf[..size]))?;
            }
            ChunkType::Header | ChunkType::Checkpoint | ChunkType::Unknown(_) => {
                if input.seek(SeekFrom::Start(pos))? != pos {
                    return Err(io::Error::from(ErrorKind::InvalidData).into());
                }
                match kind {
                    ChunkType::Checkpoint => accept(Chunk::Checkpoint(&[]))?,
                    ChunkType::Unknown(_) => unknown += 1,
                    _ => (),
                }
            }
        }
        progress(pos as u32)?;
    }
    if headers == 0 {
        progress(total)?;
    }
    Ok(unknown)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ReplayReader;
    use std::io::Cursor;
    use vrf_testkit::{
        Info, add_fstring, add_i32, add_u32, archive_with_unread_input, chunk, header_payload,
        replay::{frame, replay_data, unfinished_partial_packet},
        replay_info, replay_preamble,
    };

    struct Short<'a>(Cursor<&'a [u8]>);

    impl Read for Short<'_> {
        fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
            let len = dst.len().min(1);
            self.0.read(&mut dst[..len])
        }
    }

    impl Seek for Short<'_> {
        fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
            self.0.seek(pos)
        }
    }

    fn mixed(compressed: bool) -> Vec<u8> {
        let mut data = replay_info(&Info {
            compressed,
            ..Info::default()
        });
        data.extend(chunk(0, &header_payload()));
        let body = frame(0.25, &[], 0, &[&unfinished_partial_packet()]);
        let stored = if compressed {
            archive_with_unread_input(&body, 3)
        } else {
            body.clone()
        };
        data.extend(chunk(1, &replay_data(&stored, body.len())));
        data.extend(chunk(2, &[7; 200]));
        data.extend(chunk(5, b"unknown"));
        let mut event = Vec::new();
        for s in ["private", "unknown-test-group", ""] {
            add_fstring(&mut event, s);
        }
        add_u32(&mut event, 1000);
        add_u32(&mut event, 1001);
        add_i32(&mut event, 2);
        event.extend([8, 9, 10]);
        data.extend(chunk(3, &event));
        data
    }

    #[test]
    fn one_byte_reads_keep_metadata_events_trailing_bytes_and_partial_drain_order() {
        for compressed in [false, true] {
            let data = mixed(compressed);
            let mut expected = vec![];
            let native = ReplayReader
                .read(&data, |e| {
                    expected.push(format!("{e:?}"));
                    Ok::<_, ()>(())
                })
                .unwrap();
            let mut seen = vec![];
            let mut progress = vec![];
            let total = data.len() as u32;
            let actual = read(
                &mut Short(Cursor::new(&data)),
                total,
                ReadOptions::default().with_checkpoints(true),
                |e| {
                    seen.push(format!("{e:?}"));
                    Ok::<_, ()>(())
                },
                |pos| {
                    progress.push(pos);
                    Ok(())
                },
            )
            .unwrap();
            assert_eq!(seen, expected);
            assert_eq!(format!("{actual:?}"), format!("{native:?}"));
            assert_eq!(progress.len(), 4);
            assert!(progress.is_sorted());
            assert_eq!(progress[3], total);
            assert_eq!(actual.partial_rows, 1);
            assert_eq!(actual.event_chunks, 1);
            assert_eq!(actual.skipped_checkpoint_chunks, 1);
            assert_eq!(actual.unknown_chunks, 1);
            assert_eq!(actual.event_trailing_bytes, 1);
            assert_eq!(
                actual.replay_data_trailing_bytes,
                if compressed { 3 } else { 0 }
            );
        }
    }

    #[test]
    fn first_error_wins_before_bad_later_header() {
        let mut data = mixed(false);
        data.push(0);
        let total = data.len() as u32;
        for reject_consumer in [true, false] {
            let result = read(
                &mut Cursor::new(&data),
                total,
                ReadOptions::default(),
                |_| if reject_consumer { Err(17) } else { Ok(()) },
                |_| Err(23),
            );
            assert!(
                matches!(result, Err(ReadError::Consumer(n)) if n == if reject_consumer {17} else {23})
            );
        }
    }

    #[test]
    fn checked_charges_include_exact_limit_without_mutating_on_refusal() {
        for limit in [
            MAX_HEADERS,
            MAX_HEADER,
            MAX_EVENT,
            MAX_DATA,
            MAX_EVENTS,
            MAX_PLAIN,
            usize::MAX,
        ] {
            let mut used = 0;
            charge(&mut used, limit - 1, limit).unwrap();
            charge(&mut used, 1, limit).unwrap();
            assert_eq!(
                charge(&mut used, 1, limit).unwrap_err().kind(),
                ErrorKind::OutOfMemory
            );
            assert_eq!(used, limit);
        }
    }

    fn refusal(data: &[u8], total: u32) -> ErrorKind {
        let result = read(
            &mut Cursor::new(data),
            total,
            ReadOptions::default(),
            |_| Ok::<_, ()>(()),
            |_| Ok(()),
        );
        let Err(ReadError::Replay(CliError::Io(error))) = result else {
            panic!("expected input refusal")
        };
        error.kind()
    }

    #[test]
    fn guard_declared_payloads_before_decoding_or_inflation() {
        let mut header = replay_info(&Info::default());
        header.extend(chunk(0, &vec![0; MAX_HEADER + 1]));
        let mut event = replay_preamble();
        event.extend(chunk(3, &vec![0; MAX_EVENT + 1]));
        let mut data = replay_preamble();
        // Invalid plaintext body deliberately smaller than the claimed expansion.
        data.extend(chunk(1, &replay_data(&[0], MAX_DATA + 1)));
        for bytes in [&header, &event, &data] {
            assert_eq!(refusal(bytes, bytes.len() as u32), ErrorKind::OutOfMemory);
            assert_eq!(
                refusal(bytes, bytes.len() as u32 - 1),
                ErrorKind::InvalidData
            );
        }
    }

    #[test]
    fn header_count_includes_skipped_unknown_chunks() {
        let mut data = replay_preamble();
        let ignored = chunk(5, &[]);
        data.extend(ignored.repeat(MAX_HEADERS));
        let r = read(
            &mut Cursor::new(&data),
            data.len() as u32,
            ReadOptions::default(),
            |_| Ok::<_, ()>(()),
            |_| Ok(()),
        )
        .unwrap();
        assert_eq!(r.unknown_chunks, MAX_HEADERS as u64);
        data.extend(ignored);
        assert_eq!(refusal(&data, data.len() as u32), ErrorKind::OutOfMemory);
    }
}

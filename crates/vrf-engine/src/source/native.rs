#![forbid(unsafe_code)]

//! Only stable native files can select these paths. Caller-owned readers
//! keep their seek preflight and browser windows keep their own budgets.
use super::*;
use vrf_container::{Inflated, inflate_reader};

const SMALL_CHECKPOINT: usize = 8192;

pub(super) fn replay_data(
    input: &mut impl ReadSeek,
    size: usize,
    context: InflateContext,
    buf: &mut Vec<u8>,
) -> Result<Inflated, Fault> {
    // The forward reader consumes every plain byte, including any unused
    // tail. Compressed streams need the seekable codec's preflight.
    if context == InflateContext::replay_data(false, false) {
        Ok(inflate_reader(input, size, context, buf)?)
    } else {
        Ok(inflate_seek(input, size, context, buf)?)
    }
}

pub(super) fn checkpoint<'s>(
    input: &mut impl ReadSeek,
    end: u64,
    size: usize,
    index: u32,
    context: InflateContext,
    buf: &'s mut Vec<u8>,
) -> Result<(CheckpointMetadata, &'s [u8]), Fault> {
    if size > SMALL_CHECKPOINT {
        return checkpoint_seek(input, end, size, index, context, buf);
    }
    // Read the whole checked extent once. Plain archives can borrow a
    // subrange of the reusable buffer without allocating a second copy.
    let mut read = |body: &mut [u8]| {
        input
            .read_exact(body)
            .map_err(|err| at_checkpoint(index, None, err))
    };
    if context == InflateContext::checkpoint(false, false) {
        reserve(buf, size).map_err(|err| AllocationError::Chunk(size, err).into_io())?;
        read(&mut buf[..size]).inspect_err(|_| buf.clear())?;
        return checkpoint_slice(&buf[..size], index);
    }
    let mut bytes = [0; SMALL_CHECKPOINT];
    let body = &mut bytes[..size];
    read(body).inspect_err(|_| buf.clear())?;
    Ok((checkpoint_into(body, index, context, buf)?, buf))
}

#[cfg(test)]
mod tests {
    use super::*;
    use vrf_testkit::{container, mermaid};

    struct Counted<'a> {
        bytes: io::Cursor<&'a [u8]>,
        reads: Vec<usize>,
    }

    impl<'a> Counted<'a> {
        fn new(body: &'a [u8]) -> Self {
            Self {
                bytes: io::Cursor::new(body),
                reads: Vec::new(),
            }
        }
    }

    impl Read for Counted<'_> {
        fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
            let n = self.bytes.read(dst)?;
            self.reads.push(n);
            Ok(n)
        }
    }

    impl Seek for Counted<'_> {
        fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
            self.bytes.seek(from)
        }
    }

    #[test]
    fn native_checkpoint_threshold_preserves_envelope_archive_and_next_position() {
        let plain = b"snapshot";
        let mut scratch = vec![7; SMALL_CHECKPOINT * 2];
        // Stored Mermaid requires exact consumption. A stored non-Mermaid
        // block can also leave bytes inside the declared codec stream.
        let encoded = [&[0x4c, 6][..], plain, &[11, 12]].concat();
        for (compressed, archive, inner_tail) in [
            (false, plain.to_vec(), 0),
            (true, mermaid::stored_archive(plain), 0),
            (true, mermaid::archive(plain.len(), &encoded), 2),
        ] {
            let context = InflateContext::checkpoint(compressed, false);
            for size in [SMALL_CHECKPOINT - 1, SMALL_CHECKPOINT, SMALL_CHECKPOINT + 1] {
                let outer_tail = size - container::checkpoint(4, &archive, 0).len();
                let mut body = container::checkpoint(4, &archive, outer_tail);
                body.extend_from_slice(b"next");
                let mut input = Counted::new(&body);
                let (meta, bytes) =
                    checkpoint(&mut input, size as u64, size, 9, context, &mut scratch).unwrap();
                assert_eq!(meta.identity, CheckpointIdentity::new(9, "checkpoint4"));
                assert_eq!((meta.time1, meta.time2), (5000, 5000));
                assert_eq!(
                    (meta.group.as_str(), meta.metadata.as_str()),
                    ("checkpoint", "5")
                );
                assert_eq!(meta.archive_size_bytes, archive.len() as u64);
                assert_eq!(meta.trailing_bytes, (outer_tail + inner_tail) as u64);
                assert_eq!(bytes, plain);
                if size <= SMALL_CHECKPOINT {
                    assert_eq!(input.reads, [size]);
                } else {
                    assert!(input.reads.len() > 1 && input.reads.iter().all(|&n| n < size));
                }
                assert_eq!(input.bytes.position(), size as u64);
                let mut next = [0; 4];
                input.read_exact(&mut next).unwrap();
                assert_eq!(&next, b"next");
            }
        }
    }

    #[test]
    fn small_checkpoint_errors_preserve_the_same_id_and_cause_as_streaming() {
        let mut invalid = container::checkpoint(3, b"x", 0);
        let size_word = invalid.len() - 5;
        invalid[size_word..size_word + 4].copy_from_slice(&(-1_i32).to_le_bytes());
        for body in [invalid, container::checkpoint(3, b"bad codec", 0)] {
            let size = body.len();
            let context = InflateContext::checkpoint(true, false);
            let mut input = Counted::new(&body);
            let mut scratch = Vec::new();
            let err =
                checkpoint(&mut input, size as u64, size, 1, context, &mut scratch).unwrap_err();
            assert_eq!(input.reads, [size]);
            let streamed = checkpoint_seek(
                &mut Counted::new(&body),
                size as u64,
                size,
                1,
                context,
                &mut scratch,
            )
            .unwrap_err();
            assert_eq!(err.to_string(), streamed.to_string());
            let Fault::Checkpoint {
                checkpoint_index,
                checkpoint_id,
                ..
            } = err
            else {
                panic!()
            };
            assert_eq!(checkpoint_index, 1);
            assert_eq!(checkpoint_id.as_deref(), Some("checkpoint3"));
        }
    }

    #[test]
    fn plain_data_reads_prefix_then_body_and_drains_only_the_declared_tail() {
        let context = InflateContext::replay_data(false, false);
        let mut out = vec![7; 64];
        let mut body = container::replay_data(b"test", 4);
        let mut input = Counted::new(&body);
        let info = replay_data(&mut input, body.len(), context, &mut out).unwrap();
        assert_eq!(input.reads, [16, 4]);
        assert_eq!(info.trailing_bytes, 0);
        assert_eq!(out, b"test");
        body.extend_from_slice(b"padnext");
        let size = body.len() - 4;
        let mut input = Counted::new(&body);
        let info = replay_data(&mut input, size, context, &mut out).unwrap();
        assert_eq!(info.trailing_bytes, 3);
        assert_eq!(input.bytes.position(), size as u64);
        assert_eq!(out, b"test");
        for cut in [15, 19, size - 1] {
            out.push(1);
            let mut input = Counted::new(&body[..cut]);
            let err = replay_data(&mut input, size, context, &mut out).unwrap_err();
            let Fault::Io(err) = err else { panic!() };
            assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
            assert!(out.is_empty());
        }
    }
}

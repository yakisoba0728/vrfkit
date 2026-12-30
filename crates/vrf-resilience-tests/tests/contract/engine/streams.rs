#![forbid(unsafe_code)]

use super::{schema, snapshots};
use std::{cell::Cell, fs, io::Cursor, path::Path};
use vrf_container::{ChunkIter, ContainerError, preamble};
use vrf_engine::{
    ByteLimit, CheckpointEvent, Fault, ReadError, ReplayEvent, ReplayFile, ReplayReader, Verdict,
};
use vrf_testkit::{Build, Header, Info, Replay, TestDir, chunk, frame::Frame};

/// Reframe short inputs as whole physical chunks so an inner error cannot
/// be confused with checking a chunk extent against the file size.
fn refused(bytes: &[u8], metadata: usize, check: impl Fn(&Fault)) {
    let root = TestDir::under(Path::new(env!("CARGO_TARGET_TMPDIR")), "stream");
    let path = root.join("stream");
    fs::write(&path, bytes).unwrap();
    let visits = Cell::new(0);
    let mut visitor = |event: ReplayEvent<'_>| {
        assert!(matches!(event, ReplayEvent::Metadata(_)));
        visits.set(visits.get() + 1);
        Ok::<_, ()>(())
    };
    for serial in [false, true] {
        let reader = ReplayReader::new(snapshots().with_serial(serial));
        let verify = |err| {
            let ReadError::Replay(fault) = err else {
                panic!("expected structural failure")
            };
            check(&fault);
            assert_eq!(visits.replace(0), metadata);
        };
        verify(reader.read(bytes, &mut visitor).unwrap_err());
        verify(reader.read_path(&path, &mut visitor).unwrap_err());
        verify(
            reader
                .read_bounded(bytes, ByteLimit::new(bytes.len()), &mut visitor)
                .unwrap_err(),
        );
        verify(
            reader
                .read_seek(Cursor::new(bytes), &mut visitor)
                .unwrap_err(),
        );
        check(&reader.diagnose(bytes, false).unwrap_err());
    }
}

#[test]
fn encrypted_data_and_snapshots_fail_without_delivering_bodies() {
    let header = Header::for_build(Build::V1311);
    let info = Info {
        encrypted: true,
        ..Info::default()
    };
    let without_key = Replay::from_parts(&info, &header).finish();
    refused(&without_key, 0, |err| {
        assert!(matches!(err, Fault::Container(cause)
            if matches!(cause.downcast_ref(), Some(ContainerError::EncryptedWithoutKey))));
    });

    for compressed in [false, true] {
        for live in [false, true] {
            let info = Info {
                live,
                compressed,
                encryption_key: if live { &[] } else { &[0; 16] },
                ..info.clone()
            };
            for saved in [false, true] {
                let mut replay = Replay::from_parts(&info, &header);
                let frame = Frame::new(1.).encode();
                if saved {
                    replay.checkpoint(0, 1000, &schema().encode(&frame));
                } else {
                    replay.data(0, 1000, &frame);
                }
                refused(&replay.finish(), 1, |fault| {
                    let error = if saved {
                        let Fault::Checkpoint {
                            checkpoint_index: 0,
                            error,
                            ..
                        } = fault
                        else {
                            panic!("missing snapshot context: {fault:?}")
                        };
                        error.as_ref()
                    } else {
                        fault
                    };
                    assert!(matches!(error, Fault::Container(cause)
                        if matches!(cause.downcast_ref(), Some(ContainerError::EncryptedNotSupported))));
                });
            }
        }
    }
}

#[test]
fn zero_frames_are_valid_but_short_headers_and_short_inner_frames_are_not() {
    let short = |fault: &Fault| {
        assert!(
            matches!(fault, Fault::Container(cause)
            if matches!(cause.downcast_ref(), Some(ContainerError::Truncated {..}))),
            "{fault:?}"
        );
    };
    refused(&[], 0, short);
    for compressed in [false, true] {
        let build = || {
            if compressed {
                Replay::stored(Build::V1311)
            } else {
                Replay::new(Build::V1311)
            }
        };
        let mut empty = build();
        empty.data(0, 0, &[]).data(0, 0, &[]);
        let input = empty.finish();
        for serial in [false, true] {
            let reader = ReplayReader::new(snapshots().with_serial(serial));
            let summary = reader
                .read(&input, &mut |event: ReplayEvent<'_>| {
                    assert!(matches!(event, ReplayEvent::Metadata(_)));
                    Ok::<_, ()>(())
                })
                .unwrap();
            assert_eq!(
                (summary.replay_data_chunks, summary.frames, summary.packets),
                (2, 0, 0)
            );
            assert_eq!(summary.frame_times, None);
            assert_eq!(summary.block_verdict(), Verdict::NoContentBlocks);
            assert_eq!(
                reader.validate(&input).unwrap().block_verdict(),
                Verdict::NoContentBlocks
            );
        }
        for n in [0, 1, 15] {
            let mut file = build();
            file.push_chunk(1, &[0; 16][..n]);
            refused(&file.finish(), 1, short);
        }
        let frame = Frame::new(1.).encode();
        for n in [1, 7, frame.len() - 1] {
            let mut file = build();
            file.data(0, 0, &[])
                .data(0, 1000, &frame[..n])
                .data(0, 1000, &frame);
            refused(&file.finish(), 1, |e| {
                assert!(matches!(e, Fault::Frame(_)), "{e:?}")
            });
        }
    }
}

#[test]
fn stopping_at_checkpoint_completions_or_progress_hides_all_later_work() {
    // Each checkpoint is followed by another ReplayData buffer for the
    // prefetcher. The very last completion precedes a malformed buffer.
    let mut replay = Replay::stored(Build::V1311);
    let frames = Frame::new(1.).encode();
    let saved = schema().encode(&frames);
    for i in 0..4 {
        replay.data(0, 1000, &frames).checkpoint(i, 1000, &saved);
    }
    let mut bytes = replay.finish();
    let mut chunks = ChunkIter::new(&bytes, preamble(&bytes).unwrap().remaining_offset);
    let mut ends = Vec::new();
    while chunks.next_chunk().unwrap().is_some() {
        ends.push(chunks.position() as u64);
    }
    assert_eq!(ends.len(), 8);
    let root = TestDir::under(Path::new(env!("CARGO_TARGET_TMPDIR")), "cancel");
    let path = root.join("queued");
    bytes.extend(chunk(1, &[0; 4]));
    fs::write(&path, &bytes).unwrap();
    for serial in [false, true] {
        let options = snapshots().with_serial(serial);
        for stop in [0, 2, 3] {
            for reject_progress in [false, true] {
                let mut completed = 0;
                let mut positions = Vec::new();
                let result = ReplayFile::open(&path).unwrap().read(
                    options,
                    &mut |event: ReplayEvent<'_>| {
                        if let ReplayEvent::Checkpoint(CheckpointEvent::Summary(s)) = event {
                            assert_eq!(s.metadata.identity.checkpoint_index, completed);
                            completed += 1;
                            if !reject_progress && completed == stop + 1 {
                                return Err((stop, false));
                            }
                        }
                        Ok(())
                    },
                    |pos, len| {
                        assert_eq!(len, bytes.len() as u64);
                        positions.push(pos);
                        if reject_progress && pos == ends[2 * stop as usize + 1] {
                            return Err((stop, true));
                        }
                        Ok(())
                    },
                );
                assert_eq!(
                    result.unwrap_err(),
                    ReadError::Consumer((stop, reject_progress))
                );
                assert_eq!(completed, stop + 1);
                let count = 2 * stop as usize + 1 + usize::from(reject_progress);
                assert_eq!(positions, ends[..count]);
            }
        }
        let reader = ReplayReader::new(options);
        assert!(matches!(
            reader.diagnose(&bytes, false),
            Err(Fault::Container(_))
        ));
        let valid = &bytes[..*ends.last().unwrap() as usize];
        let summary = reader.diagnose(valid, false).unwrap();
        assert_eq!(
            (summary.replay_data_chunks, summary.checkpoint.chunks),
            (4, 4)
        );
    }
}

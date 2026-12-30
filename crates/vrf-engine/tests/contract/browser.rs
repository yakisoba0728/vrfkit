#![forbid(unsafe_code)]

use super::*;
use std::io::{Cursor, Read, Seek, SeekFrom};
use vrf_engine::{ReadError, browser};

#[test]
fn browser_skips_snapshots_and_reports_absolute_progress() {
    let data = timeline();
    let mut positions = Vec::new();
    let mut source = Cursor::new(&data);
    let mut events = 0;
    let summary = browser::read(
        &mut source,
        data.len() as u32,
        reader().options(),
        |e| {
            assert!(!matches!(e, ReplayEvent::Checkpoint(_)));
            events += 1;
            Ok::<_, ()>(())
        },
        |n| {
            positions.push(n);
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(
        (
            summary.skipped_checkpoint_chunks,
            summary.checkpoints.chunks
        ),
        (3, 0)
    );
    assert_eq!(positions.len(), 8);
    assert!(positions.windows(2).all(|w| w[0] < w[1]));
    assert_eq!(positions.last().copied(), Some(data.len() as u32));
    assert_eq!(events, 6);
}

#[test]
fn browser_metadata_does_not_read_skipped_checkpoint_bytes() {
    struct SkippedBody {
        input: Cursor<Vec<u8>>,
        start: u64,
    }

    impl Read for SkippedBody {
        fn read(&mut self, dst: &mut [u8]) -> std::io::Result<usize> {
            let left = self.start.saturating_sub(self.input.position()) as usize;
            if left == 0 && !dst.is_empty() {
                return Err(std::io::Error::other("read inside skipped body"));
            }
            let n = left.min(dst.len());
            self.input.read(&mut dst[..n])
        }
    }

    impl Seek for SkippedBody {
        fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
            self.input.seek(pos)
        }
    }

    let mut replay = Replay::new(BUILD);
    let body = [0; 4096];
    replay.push_chunk(2, &body);
    let bytes = replay.finish();
    let len = bytes.len() as u32;
    let mut source = SkippedBody {
        start: (bytes.len() - body.len()) as u64,
        input: Cursor::new(bytes),
    };
    let summary = reader()
        .read_browser(&mut source, len, &mut accept, |_| Ok(()))
        .unwrap();
    assert_eq!(summary.skipped_checkpoint_chunks, 1);
    assert_eq!(source.input.position(), u64::from(len));
}

struct Window(Cursor<Vec<u8>>);

impl Read for Window {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        assert!(out.len() <= browser::MAX_WINDOW_BYTES);
        self.0.read(out)
    }
}

impl Seek for Window {
    fn seek(&mut self, offset: SeekFrom) -> std::io::Result<u64> {
        self.0.seek(offset)
    }
}

#[test]
fn browser_limits_windows_and_stops_after_progress_error() {
    let mut replay = Replay::stored(BUILD);
    let bytes = vec![0xa7; 3 * browser::MAX_WINDOW_BYTES];
    let body = vrf_testkit::event::event_body("event", "timeline", "", 1, 2, &bytes);
    replay.push_chunk(3, &body).data(0, 1, &first_frame());
    let data = replay.finish();
    let size = data.len() as u32;
    let mut input = Window(Cursor::new(data));
    let mut count = 0;
    let mut consumer = |event: ReplayEvent<'_>| {
        count += 1;
        if let ReplayEvent::ContainerEvent(e) = event {
            assert_eq!(e.payload, bytes.as_slice());
        }
        Ok::<_, usize>(())
    };
    let result = reader().read_browser(&mut input, size, &mut consumer, |_| Err(7));
    assert!(matches!(result, Err(ReadError::Consumer(7))));
    assert_eq!(count, 2);
    let mut fail = |_: ReplayEvent<'_>| Err(());
    let result = reader().read_browser(&mut input, browser::MAX_INPUT_BYTES + 1, &mut fail, |_| {
        Ok(())
    });
    assert!(matches!(result, Err(ReadError::InputLimit { .. })));
    let result = reader().read_browser(&mut input, size - 1, &mut fail, |_| Ok(()));
    assert!(matches!(result, Err(ReadError::Replay(_))));
}

#[test]
fn browser_checks_encryption_and_header_budgets_before_metadata_and_progress() {
    use vrf_testkit::container::{Header, Info, replay_info};
    let encrypted = Info {
        encrypted: true,
        ..Info::default()
    };
    let replay = Replay::from_parts(&encrypted, &Header::for_build(BUILD)).finish();
    let mut oversized = replay_info(&Info::default());
    oversized.extend_from_slice(&0u32.to_le_bytes());
    oversized.extend_from_slice(&1_048_577u32.to_le_bytes());
    oversized.resize(oversized.len() + 1_048_577, 0);
    for (data, over_budget) in [(replay, false), (oversized, true)] {
        let mut visitor = |_: ReplayEvent<'_>| -> Result<(), ()> { panic!("premature event") };
        let mut input = Cursor::new(&data);
        let result = reader().read_browser(&mut input, data.len() as u32, &mut visitor, |_| {
            panic!("premature progress")
        });
        if over_budget {
            assert!(
                matches!(result, Err(ReadError::Replay(vrf_engine::Fault::Io(e))) if e.kind() == std::io::ErrorKind::OutOfMemory)
            );
            assert_eq!(input.position() as usize, data.len() - 1_048_577);
        } else {
            assert!(matches!(
                result,
                Err(ReadError::Replay(vrf_engine::Fault::Container(_)))
            ));
        }
    }
    let preamble = Replay::new(BUILD).finish();
    let mut progress = Vec::new();
    let outcome = reader()
        .read_browser(
            Cursor::new(&preamble),
            preamble.len() as u32,
            &mut accept,
            |pos| {
                progress.push(pos);
                Ok(())
            },
        )
        .unwrap();
    assert_eq!(progress, [preamble.len() as u32]);
    assert_eq!(outcome.frames, 0);
}

#[test]
fn browser_rejects_oversized_events_and_declared_plain_data_before_allocation() {
    use vrf_engine::Fault;
    let mut words = [0u8; 16];
    words[12..16].copy_from_slice(&(32 * 1024 * 1024 + 1i32).to_le_bytes());
    for (tag, body) in [(3, vec![0; 1_048_577]), (1, words.to_vec())] {
        let mut replay = Replay::new(BUILD);
        replay.push_chunk(tag, &body);
        let bytes = replay.finish();
        let mut count = 0;
        let result = browser::read(
            &mut Cursor::new(&bytes),
            bytes.len() as u32,
            ReadOptions::default(),
            |event| {
                assert!(matches!(event, ReplayEvent::Metadata(_)));
                count += 1;
                Ok::<_, ()>(())
            },
            |_| panic!("oversized body should not complete"),
        );
        assert_eq!(count, 1);
        assert!(
            matches!(result, Err(ReadError::Replay(Fault::Io(e))) if e.kind() == std::io::ErrorKind::OutOfMemory)
        );
    }
}

#[test]
fn browser_bounds_even_zero_length_unknown_chunks() {
    let mut replay = Replay::new(BUILD);
    for _ in 0..=65_536 {
        replay.push_chunk(999, &[]);
    }
    let bytes = replay.finish();
    let mut count = 0;
    let result =
        reader().read_browser(Cursor::new(&bytes), bytes.len() as u32, &mut accept, |_| {
            count += 1;
            Ok(())
        });
    assert!(matches!(result, Err(ReadError::Replay(_))));
    assert_eq!(count, 65_536);
}

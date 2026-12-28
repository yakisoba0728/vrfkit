use std::{convert::Infallible, io::Cursor};

use vrf_container::{
    ChunkIterator, ChunkType, ContainerError, EventValidation, EventValidationError,
    decompress_replay_data_into, parse_event_chunk, read_chunk_header, read_preamble,
    validate_known_event,
};
use vrf_frame::{
    FLAG_GAME_SPECIFIC_FRAME_DATA, FLAG_HAS_STREAMING_FIXES, FrameError, walk_demo_frames,
};
use vrf_schema::NetGuidCache;
use vrf_testkit::{
    add_u32, chunk,
    replay::{frame, replay_data},
    replay_preamble,
};
use vrfkit::{
    ReadError, ReadOptions, ReplayError, ReplayReader, ReplaySummary,
    gameplay::{MatchError, native_event},
};

use super::fixtures::{match_summary, replay, round_event, viewer_replay};
use super::viewer::assert_private;

fn read(data: &[u8]) -> Result<ReplaySummary, ReadError<Infallible>> {
    ReplayReader.read(data, |_| Ok(()))
}

#[test]
fn every_incomplete_preamble_fails_before_callbacks() {
    let data = replay_preamble();
    assert!(data.len() > 64);
    for end in 0..data.len() {
        let prefix = &data[..end];
        assert!(
            read_preamble(&mut Cursor::new(prefix)).is_err(),
            "prefix {end}"
        );
        let result = ReplayReader.read(prefix, |_| -> Result<(), Infallible> {
            panic!("callback for prefix {end}")
        });
        assert!(matches!(result, Err(ReadError::Replay(_))), "prefix {end}");
    }
    assert_eq!(read(&data).unwrap().metadata.remaining_offset, data.len());
}

#[test]
fn bounded_reader_probes_one_byte_past_the_limit_before_parsing() {
    let data = replay(&frame(1., &[], 0, &[]));
    for limit in [0, 1, 64, data.len() - 1, data.len()] {
        let mut input = data.as_slice();
        let mut calls = 0;
        let result = ReplayReader.read_bounded(&mut input, limit, ReadOptions::default(), |_| {
            calls += 1;
            Ok::<_, Infallible>(())
        });
        if limit == data.len() {
            assert_eq!(result.unwrap().frames, 1);
            assert!(calls > 0);
        } else {
            assert!(matches!(result, Err(ReadError::InputLimit { limit: n }) if n == limit));
            assert_eq!(calls, 0);
            assert_eq!(input.len(), data.len() - limit - 1);
        }
    }
}

#[test]
fn chunk_extents_fail_in_both_stream_and_slice_readers() {
    for raw in [i32::MIN as u32, u32::MAX, i32::MAX as u32, 1] {
        let mut header = Vec::new();
        add_u32(&mut header, 1);
        add_u32(&mut header, raw);
        let mut chunks = ChunkIterator::new(&header, 0);
        let error = chunks.next_chunk().unwrap_err();
        if (raw as i32) < 0 {
            assert!(
                matches!(error, ContainerError::InvalidChunkSize { size } if size == raw as i32)
            );
        } else {
            assert!(
                matches!(error, ContainerError::Truncated { needed, available: 0, .. }
                if needed == raw as usize)
            );
        }
        assert_eq!(chunks.position(), 0);
        assert!(read_chunk_header(&mut header.as_slice(), 8).is_err());
        assert!(read(&[replay_preamble(), header].concat()).is_err());
    }
}

#[test]
fn short_payload_does_not_reserve_an_oversized_output() {
    let mut output = vec![1; 32];
    let capacity = output.capacity();
    for compressed in [true, false] {
        let payload = replay_data(&[1, 2], i32::MAX as usize);
        let err =
            decompress_replay_data_into(&payload, compressed, false, &mut output).unwrap_err();
        assert!(matches!(
            err,
            ContainerError::InvalidMemorySize { size: i32::MAX }
        ));
        assert!(output.is_empty());
        assert_eq!(output.capacity(), capacity);
    }
}

#[test]
fn complete_unknown_chunks_are_skipped_and_short_trailers_are_refused() {
    let mut data = replay_preamble();
    let start = data.len();
    data.extend(chunk(u32::MAX, &[0xab; 80]));
    let next = ChunkIterator::new(&data, start)
        .next_chunk()
        .unwrap()
        .unwrap();
    assert_eq!(next.chunk_type, ChunkType::Unknown(u32::MAX));
    assert_eq!(read(&data).unwrap().unknown_chunks, 1);
    for tail in 1..8 {
        data.push(0xff);
        let error = read(&data).unwrap_err();
        assert!(matches!(
            error,
            ReadError::Replay(ReplayError::Container(ContainerError::Truncated {
                needed: 8, available, ..
            })) if available == tail
        ));
    }
}

#[test]
fn truncated_last_chunk_never_publishes_a_summary() {
    let mut unknown = replay_preamble();
    unknown.extend(chunk(99, &[0xab; 80]));
    for data in [unknown, viewer_replay()] {
        assert!(read(&data).is_ok());
        for cut in 1..=64 {
            let err = read(&data[..data.len() - cut]).unwrap_err();
            assert_private(&err.to_string());
            assert!(
                matches!(
                    err,
                    ReadError::Replay(ReplayError::Container(ContainerError::Truncated { .. }))
                ),
                "cut {cut}"
            );
        }
    }
}

#[test]
fn strict_events_distinguish_short_layout_clock_and_trailing_data() {
    let mut event = round_event(1.);
    let parsed = parse_event_chunk(&event).unwrap();
    assert!(native_event(&parsed).unwrap().is_some());
    for end in 0..event.len() {
        let err = parse_event_chunk(&event[..end]).unwrap_err();
        assert_private(&err.to_string());
    }
    let payload_start = event.len() - parsed.payload.len();
    let mut wrong_tag = event.clone();
    wrong_tag[payload_start] ^= 1;
    let malformed = parse_event_chunk(&wrong_tag).unwrap();
    assert_eq!(
        validate_known_event(&malformed, EventValidation::Strict),
        Err(EventValidationError::Layout)
    );
    let mut negative = event.clone();
    negative[payload_start - 4..payload_start].copy_from_slice(&i32::MIN.to_le_bytes());
    assert!(matches!(
        parse_event_chunk(&negative),
        Err(ContainerError::InvalidEventPayloadSize { size: i32::MIN })
    ));
    for seconds in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 1e8] {
        let body = round_event(seconds);
        let parsed = parse_event_chunk(&body).unwrap();
        assert_eq!(
            validate_known_event(&parsed, EventValidation::Strict),
            Err(EventValidationError::Time)
        );
        assert_private(&native_event(&parsed).unwrap_err().to_string());
    }
    event.push(1);
    let parsed = parse_event_chunk(&event).unwrap();
    assert_eq!(
        validate_known_event(&parsed, EventValidation::Strict),
        Err(EventValidationError::TrailingBytes)
    );
    let data = [replay_preamble(), chunk(3, &event)].concat();
    assert_eq!(read(&data).unwrap().event_trailing_bytes, 1);
    assert!(matches!(
        match_summary(&data),
        Err(ReadError::Consumer(MatchError::Event(_)))
    ));
}

#[test]
fn frame_time_bounds_include_backward_jumps_and_isolate_non_finite_clocks() {
    let mut frames = Vec::new();
    for seconds in [4_294_967., 0., 0.5] {
        frames.extend(frame(seconds, &[], 0, &[]));
    }
    let finite = replay(&frames);
    let range = read(&finite).unwrap().frame_times.unwrap();
    assert_eq!((range.min_ms, range.max_ms), (0, 4_294_967_000));
    assert!(match_summary(&finite).is_ok());
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        frames.extend(frame(bad, &[], 0, &[]));
    }
    let data = replay(&frames);
    let summary = read(&data).unwrap();
    assert_eq!(summary.non_finite_frame_times, 3);
    assert_eq!(summary.frame_times, Some(range));
    assert!(matches!(
        match_summary(&data),
        Err(ReadError::Consumer(MatchError::Clock))
    ));
    for seconds in [-1., 4_294_968., f32::MAX] {
        let bad = frame(seconds, &[], 0, &[]);
        let walk = walk_demo_frames(
            &bad,
            FLAG_GAME_SPECIFIC_FRAME_DATA | FLAG_HAS_STREAMING_FIXES,
            &mut NetGuidCache::new(),
            |_, _| panic!("unexpected packet"),
        );
        assert!(matches!(walk, Err(FrameError::TimeOutOfRange { .. })));
        assert!(read(&replay(&bad)).is_err());
    }
}

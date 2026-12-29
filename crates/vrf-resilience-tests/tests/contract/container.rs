#![forbid(unsafe_code)]

#[path = "container/mermaid.rs"]
mod mermaid;

use super::fixtures::{EVENT, NAME, populated, read};
use std::io::{Cursor, ErrorKind};
use vrf_container::{
    ChunkIter, ChunkType, ContainerError as Error, ContainerReadError, EventValidation,
    EventValidationError, InflateContext, MAX_CHUNK_SIZE, MAX_ENCODED_CHUNK_SIZE, header, inflate,
    inflate_reader, inflate_seek, parse_checkpoint_chunk, parse_event_chunk, parse_event_payload,
    preamble, read_checkpoint_header_with_id, read_chunk_header, read_preamble, read_preamble_seek,
    validate_known_event,
};
use vrf_testkit::{
    chunk,
    container::{checkpoint_at, replay_data},
    event::EventKind,
    mermaid::Mermaid,
    replay_preamble,
};

#[test]
fn preamble_requires_the_entire_first_chunk_and_stops_at_its_end() {
    let bytes = populated(false);
    let expected = preamble(&bytes).unwrap();
    assert_eq!(expected.info.friendly_name, NAME);
    for end in 0..expected.remaining_offset {
        let prefix = &bytes[..end];
        assert!(preamble(prefix).is_err(), "slice {end}");
        assert!(read_preamble(&mut &prefix[..]).is_err(), "stream {end}");
        assert!(
            read_preamble_seek(&mut Cursor::new(prefix)).is_err(),
            "seek {end}"
        );
    }
    let mut source = bytes.as_slice();
    assert_eq!(read_preamble(&mut source).unwrap(), expected);
    assert_eq!(source, &bytes[expected.remaining_offset..]);
    assert_eq!(
        header(&mut source).unwrap().unwrap().chunk_type,
        ChunkType::Event
    );
}

#[test]
fn invalid_chunk_extents_do_not_advance_the_slice_or_consume_a_payload() {
    for kind in [0u32, 1, 2, 3, 99, u32::MAX] {
        for size in [i32::MIN, -1, 4, MAX_CHUNK_SIZE + 1, i32::MAX] {
            let mut bytes = chunk(kind, &[1, 2, 3]);
            bytes[4..8].copy_from_slice(&size.to_le_bytes());
            let mut chunks = ChunkIter::new(&bytes, 0);
            let error = chunks.next().unwrap().unwrap_err();
            assert_eq!(chunks.position(), 0);
            assert!(chunks.next().is_none());
            let mut source = bytes.as_slice();
            let streamed = read_chunk_header(&mut source, bytes.len() as u64);
            assert!(matches!(streamed, Err(ContainerReadError::Container(e)) if e == error));
            assert_eq!(source, [1, 2, 3]);
            if size < 0 {
                assert_eq!(error, Error::InvalidChunkSize { size });
            } else {
                assert!(
                    matches!(error, Error::Truncated { needed, available: 3, .. }
                    if needed == size as usize)
                );
            }
        }
    }
    let mut file = replay_preamble();
    file.extend(chunk(u32::MAX, &[0x7a; 80]));
    assert_eq!(read(&file).unwrap().unknown_chunks, 1);
    for n in 1..8 {
        file.push(0);
        assert!(read(&file).is_err(), "trailer={n}");
    }
}

#[test]
fn event_layout_time_and_extent_errors_remain_distinct() {
    let mut round = EventKind::RoundStarted(1).at(1250);
    round.id = EVENT.into();
    let body = round.body();
    for cut in 0..body.len() {
        let error = parse_event_chunk(&body[..cut]).unwrap_err();
        assert!(!error.to_string().contains(EVENT));
    }
    assert!(parse_event_payload(&round.payload, usize::MAX).is_none());
    let strict = |bytes: &[u8]| {
        validate_known_event(&parse_event_chunk(bytes).unwrap(), EventValidation::Strict)
    };
    assert_eq!(strict(&body).unwrap().seconds, 1.25);
    let start = body.len() - round.payload.len();
    let mut wrong = body.clone();
    wrong[start] ^= 1;
    assert_eq!(strict(&wrong), Err(EventValidationError::Layout));
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -1., 1e8] {
        let mut wrong = body.clone();
        wrong[body.len() - 4..].copy_from_slice(&bad.to_le_bytes());
        assert_eq!(strict(&wrong), Err(EventValidationError::Time));
    }
    for size in [i32::MIN, -1, i32::MAX] {
        let mut wrong = body.clone();
        wrong[start - 4..start].copy_from_slice(&size.to_le_bytes());
        assert!(parse_event_chunk(&wrong).is_err());
    }
    let mut trailing = body;
    trailing.extend([9, 9]);
    assert_eq!(strict(&trailing), Err(EventValidationError::TrailingBytes));
    let data = [replay_preamble(), chunk(3, &trailing)].concat();
    assert_eq!(read(&data).unwrap().event_trailing_bytes, 2);
}

#[test]
fn checkpoint_reader_never_uses_trailing_bytes_to_extend_an_archive() {
    let archive = Mermaid::new().fill(3, true).archive(100);
    let mut bytes = checkpoint_at(1, 50, &archive);
    for end in 0..bytes.len() {
        let part = &bytes[..end];
        assert!(parse_checkpoint_chunk(part).is_err());
        assert!(read_checkpoint_header_with_id(part, end).is_err());
    }
    bytes.extend([1, 2, 3]);
    let envelope = parse_checkpoint_chunk(&bytes).unwrap();
    let mut source = bytes.as_slice();
    let header = read_checkpoint_header_with_id(&mut source, bytes.len()).unwrap();
    assert_eq!(header.trailing_bytes, 3);
    assert_eq!(envelope.archive, archive);
    assert_eq!(&bytes[header.archive], archive);
    assert_eq!(source.len(), archive.len() + 3);
}

#[test]
fn length_refusals_clear_scratch_before_any_large_reservation() {
    let mut out = Vec::with_capacity(32);
    let original = out.capacity();
    for compressed in [false, true] {
        let ctx = InflateContext::replay_data(compressed, false);
        for at in [8, 12, 16, 20] {
            if !compressed && at >= 16 {
                continue;
            }
            for bad in [i32::MIN, -1, MAX_CHUNK_SIZE + 1, i32::MAX] {
                let mut body = replay_data(&Mermaid::new().fill(2, false).archive(3), 3);
                body[at..at + 4].copy_from_slice(&bad.to_le_bytes());
                out.push(1);
                let error = inflate(&body, ctx, &mut out).unwrap_err();
                if at == 12 {
                    assert_eq!(error, Error::InvalidMemorySize { size: bad });
                }
                assert!(out.is_empty());
                out.push(1);
                assert!(inflate_reader(&body[..], body.len(), ctx, &mut out).is_err());
                assert!(out.is_empty());
                out.push(1);
                assert!(inflate_seek(&mut Cursor::new(&body), body.len(), ctx, &mut out).is_err());
                assert!(out.is_empty());
                assert_eq!(out.capacity(), original);
            }
        }
    }
    for size in [MAX_ENCODED_CHUNK_SIZE as usize + 1, usize::MAX] {
        let mut source = Cursor::new([0; 8]);
        let context = InflateContext::checkpoint(true, false);
        let result = inflate_reader(&mut source, size, context, &mut out);
        assert!(matches!(
            result,
            Err(ContainerReadError::Container(
                Error::InvalidChunkSize { .. }
            ))
        ));
        assert_eq!(source.position(), 0);
    }
}

#[test]
fn physical_eof_wins_even_if_some_output_was_staged() {
    let archive = Mermaid::new().stored(&[7; 24], false).archive(24);
    let bytes = replay_data(&archive, 24);
    for (body, ctx) in [
        (archive.as_slice(), InflateContext::checkpoint(true, false)),
        (bytes.as_slice(), InflateContext::replay_data(true, false)),
    ] {
        for end in 0..body.len() {
            let mut out = vec![9; 64];
            let result = inflate_reader(&body[..end], body.len(), ctx, &mut out);
            assert!(
                matches!(result, Err(ContainerReadError::Io(e)) if e.kind() == ErrorKind::UnexpectedEof)
            );
            assert!(out.is_empty());
            out.push(1);
            assert!(
                matches!(inflate_seek(&mut Cursor::new(&body[..end]), body.len(), ctx, &mut out),
                Err(ContainerReadError::Io(e)) if e.kind() == ErrorKind::UnexpectedEof)
            );
            assert!(out.is_empty());
        }
    }
}

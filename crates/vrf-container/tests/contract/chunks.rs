#![forbid(unsafe_code)]

use super::{Short, chunk, structure, words};
use std::io::{self, Read};
use vrf_container::{
    ChunkIter, ChunkReader, ChunkType, ContainerError as Error, ContainerReadError, header,
    read_chunk_header,
};

#[test]
fn iterator_and_reader_walk_all_discriminants_in_physical_order() {
    let mut data = Vec::new();
    for raw in [0, 1, 2, 3, 701, u32::MAX] {
        data.extend(chunk(raw, &raw.to_le_bytes()));
    }
    data.extend(chunk(0, &[]));
    let mut iter = ChunkIter::new(&data, 0);
    let mut stream = ChunkReader::with_remaining(Short(&data, 1), data.len() as u64);
    let mut pos = 0;
    for (raw, kind) in [
        (0u32, ChunkType::Header),
        (1, ChunkType::ReplayData),
        (2, ChunkType::Checkpoint),
        (3, ChunkType::Event),
        (701, ChunkType::Unknown(701)),
        (u32::MAX, ChunkType::Unknown(u32::MAX)),
    ] {
        assert_eq!(ChunkType::from_raw(raw), kind);
        assert_eq!(kind.to_raw(), raw);
        let row = iter.next().unwrap().unwrap();
        assert_eq!(row.size_in_bytes, 4);
        assert_eq!(row.chunk_type, kind);
        assert_eq!(row.data_offset, pos + 8);
        assert_eq!(row.payload(&data), Some(&raw.to_le_bytes()[..]));
        assert_eq!(row.payload(&data[..pos + 11]), None);
        let live = stream.next_chunk().unwrap().unwrap();
        assert_eq!(live.chunk_type, kind);
        assert_eq!(live.size(), 4);
        assert_eq!(stream.position(), row.data_offset as u64);
        let mut byte = [0];
        stream.read_exact(&mut byte).unwrap();
        assert_eq!(byte, [raw as u8]);
        assert_eq!(stream.body_remaining(), 3);
        pos += 12;
        assert_eq!(iter.position(), pos);
    }
    assert_eq!(iter.next_chunk().unwrap().unwrap().size_in_bytes, 0);
    assert!(iter.at_end());
    assert_eq!(stream.next_chunk().unwrap().unwrap().size(), 0);
    assert!(stream.next_chunk().unwrap().is_none());
    assert_eq!(stream.position(), data.len() as u64);
    assert!(stream.into_inner().0.is_empty());
    assert!(ChunkIter::new(&data, usize::MAX).next().is_none());
}

#[test]
fn known_extents_validate_before_payload_and_leave_later_bytes_unread() {
    let bytes = chunk(19, b"sample");
    for n in 0..=bytes.len() {
        let mut input = bytes.as_slice();
        let stream = read_chunk_header(&mut input, n as u64).map_err(structure);
        let mut iter = ChunkIter::new(&bytes[..n], 0);
        let slice = iter
            .next_chunk()
            .map(|o| o.map(|h| (h.chunk_type, h.size_in_bytes as usize)));
        assert_eq!(slice, stream);
        if stream.is_err() {
            assert_eq!(iter.position(), 0);
            assert!(iter.next().unwrap().is_err());
            assert!(iter.next().is_none());
        }
        let after = if n < 8 { 0 } else { 8 };
        assert_eq!(input, &bytes[after..]);
    }
    assert_eq!(
        read_chunk_header(&mut bytes.as_slice(), u64::MAX).unwrap(),
        Some((ChunkType::Unknown(19), 6))
    );
    let error = read_chunk_header(&mut &bytes[..7], 8).unwrap_err();
    assert!(matches!(error,ContainerReadError::Io(e) if e.kind()==io::ErrorKind::UnexpectedEof));
    let invalid = words(&[3, u32::MAX]);
    assert_eq!(
        ChunkIter::new(&invalid, 0).next_chunk(),
        Err(Error::InvalidChunkSize { size: -1 })
    );
    assert_eq!(
        structure(header(&mut invalid.as_slice()).unwrap_err()),
        Error::InvalidChunkSize { size: -1 }
    );
}

#[test]
fn forward_only_reader_never_crosses_a_body_even_on_a_large_request() {
    let mut data = chunk(3, b"ok");
    data.extend(chunk(2, b"unread"));
    let mut reader = ChunkReader::new(data.as_slice());
    assert_eq!(reader.read(&mut [0; 9]).unwrap(), 0);
    assert_eq!(
        reader.next_chunk().unwrap().unwrap().chunk_type,
        ChunkType::Event
    );
    let mut out = Vec::new();
    assert_eq!(reader.read_to_end(&mut out).unwrap(), 2);
    assert_eq!(out, b"ok");
    assert_eq!(
        reader.next_chunk().unwrap().unwrap().chunk_type,
        ChunkType::Checkpoint
    );
    assert_eq!(reader.into_inner(), b"unread");
    for n in 1..8 {
        let mut short = Short(&data[..n], 2);
        assert_eq!(
            structure(header(&mut short).unwrap_err()),
            Error::Truncated {
                context: "chunk header",
                needed: 8,
                available: n,
            }
        );
    }
    let mut early = ChunkReader::new(&data[..9]);
    early.next_chunk().unwrap();
    assert!(
        matches!(early.next_chunk(),Err(ContainerReadError::Io(e)) if e.kind()==io::ErrorKind::UnexpectedEof)
    );
}

#[test]
fn retry_interrupted_and_preserve_other_io_failures() {
    struct Transient<'a> {
        next: bool,
        bytes: &'a [u8],
    }
    impl Read for Transient<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.next = !self.next;
            if self.next {
                return Err(io::ErrorKind::Interrupted.into());
            }
            if self.bytes.is_empty() {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            self.bytes.read(&mut buf[..1])
        }
    }
    let data = chunk(2, &[]);
    let mut stream = Transient {
        next: false,
        bytes: &data,
    };
    assert_eq!(
        header(&mut stream).unwrap().unwrap().chunk_type,
        ChunkType::Checkpoint
    );
    assert!(
        matches!(header(&mut stream),Err(ContainerReadError::Io(e)) if e.kind()==io::ErrorKind::PermissionDenied)
    );
}

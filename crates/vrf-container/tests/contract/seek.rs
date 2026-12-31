#![forbid(unsafe_code)]

use super::{archive_bytes, replay_data, structure};
use std::io::{self, Cursor, Read, Seek, SeekFrom};
use vrf_container::{
    ContainerReadError, InflateContext, MAX_ENCODED_CHUNK_SIZE, MermaidPolicy, inflate,
    inflate_seek, inflate_seek_with_policy,
};

const CP: InflateContext = InflateContext::checkpoint(true, false);
const DATA: InflateContext = InflateContext::replay_data(true, false);

#[test]
fn every_seekable_body_prefix_preserves_outer_tail_accounting() {
    let encoded = [0x4c, 6, 9, 10, 11, 12, 13];
    let arc = archive_bytes(3, &encoded);
    let mut payload = replay_data(arc.len() as u32, 3, &arc);
    payload.extend_from_slice(&[88; 41]);
    let mut plain = replay_data(8, 8, b"abcdefgh");
    plain.extend_from_slice(&[99; 42]);
    for (body, context) in [
        (arc, CP),
        (payload, DATA),
        (plain, InflateContext::replay_data(false, false)),
        (vec![0; 3], InflateContext::checkpoint(false, false)),
        (vec![21; 48], InflateContext::checkpoint(true, true)),
    ] {
        for len in 0..=body.len() {
            let mut a = vec![99; 64];
            let mut b = vec![98; 64];
            let expected = inflate(&body[..len], context, &mut a);
            let mut file = Cursor::new([b"prefix".as_slice(), &body, b"end"].concat());
            file.set_position(6);
            let got = inflate_seek(&mut file, len, context, &mut b).map_err(structure);
            assert_eq!(got, expected);
            assert_eq!(file.position(), 6 + len as u64);
            assert_eq!(a, b);
            if got.is_err() {
                assert!(b.is_empty());
            }
        }
    }
}

struct Probe {
    data: Cursor<Vec<u8>>,
    fail_read: Option<u64>,
    fail_seek: Option<u64>,
    read_once: Option<std::ops::Range<usize>>,
}

impl Probe {
    fn new(body: Vec<u8>) -> Self {
        Self {
            data: Cursor::new(body),
            fail_read: None,
            fail_seek: None,
            read_once: None,
        }
    }
}

impl Read for Probe {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let pos = self.data.position();
        if self.fail_read == Some(pos) {
            return Err(io::Error::other("read failed"));
        }
        let len = buf.len().min(1);
        let n = self.data.read(&mut buf[..len])?;
        if n > 0
            && self
                .read_once
                .as_ref()
                .is_some_and(|range| range.contains(&(pos as usize)))
        {
            self.data.get_mut()[pos as usize] = 0xff;
        }
        Ok(n)
    }
}

impl Seek for Probe {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        if let SeekFrom::Start(at) = pos {
            if Some(at) == self.fail_seek {
                return Err(io::Error::other("seek failed"));
            }
        }
        self.data.seek(pos)
    }
}

// A type-three entropy stream expands one symbol into 96 bytes.
fn coded() -> Vec<u8> {
    let mut bytes = vec![0x8c, 10, 0, 0, 5, 0x30];
    bytes.extend(((95u32 << 18) | 1).to_be_bytes());
    bytes.push(42);
    archive_bytes(96, &bytes)
}

#[test]
fn indexed_controls_are_immutable_and_decoder_io_errors_keep_their_source() {
    let mut file = Probe::new(coded());
    let len = file.data.get_ref().len();
    file.read_once = Some(8..13);
    let mut out = Vec::new();
    let result = inflate_seek(&mut file, len, CP, &mut out).unwrap();
    assert_eq!(result.decoded_bytes, 96);
    assert_eq!(out, [42; 96]);
    assert_eq!(&file.data.get_ref()[8..13], &[255; 5]);
    assert_eq!(file.data.position(), len as u64);

    for pos in 0..len {
        let mut file = Probe::new(coded());
        file.fail_read = Some(pos as u64);
        out.resize(100, 33);
        let result = inflate_seek(&mut file, len, CP, &mut out);
        assert!(matches!(result, Err(ContainerReadError::Io(e)) if e.to_string() == "read failed"));
        assert!(out.is_empty());
    }
    for pos in [0, len - 1, len] {
        let mut file = Probe::new(coded());
        file.fail_seek = Some(pos as u64);
        out.resize(100, 9);
        let result =
            inflate_seek_with_policy(&mut file, len, CP, MermaidPolicy::StrictReset, &mut out);
        assert!(matches!(result, Err(ContainerReadError::Io(e)) if e.to_string() == "seek failed"));
        assert!(out.is_empty());
    }
}

#[test]
fn invalid_later_headers_precede_any_read_of_an_earlier_coded_body() {
    // The first block has a plausible quantum extent. Reading the body
    // would fail at byte 13. Preflight must report the later checksum flag.
    let input = [0x8c, 10, 0, 0, 2, 1, 2, 3, 0x8c, 0x8a];
    let archive = archive_bytes((1 << 18) + 1, &input);
    let replay = replay_data(archive.len() as u32, (1 << 18) + 1, &archive);
    for (body, context, offset) in [(archive, CP, 13), (replay, DATA, 29)] {
        let size = body.len();
        let mut file = Probe::new(body);
        file.fail_read = Some(offset);
        let mut out = Vec::new();
        let error = inflate_seek(&mut file, size, context, &mut out).unwrap_err();
        assert!(structure(error).to_string().contains("checksum"));
        assert_eq!(out.capacity(), 0);
        assert_eq!(file.data.position(), size as u64);
    }
}

#[test]
fn physical_extent_and_offset_overflow_win_before_allocation() {
    let body = coded();
    for n in 0..body.len() {
        let mut file = Cursor::new(&body[..n]);
        let mut out = vec![1; 8];
        let got = inflate_seek(&mut file, body.len(), CP, &mut out);
        assert!(
            matches!(got, Err(ContainerReadError::Io(e)) if e.kind() == io::ErrorKind::UnexpectedEof)
        );
        assert!(out.is_empty());
    }
    let mut file = Cursor::new(&body);
    let mut out = vec![7; 16];
    file.set_position(u64::MAX - 1);
    let got = inflate_seek(&mut file, 10, CP, &mut out);
    assert!(
        matches!(got, Err(ContainerReadError::Io(e)) if e.kind() == io::ErrorKind::InvalidData)
    );
    assert!(out.is_empty());
    let got = inflate_seek(&mut file, MAX_ENCODED_CHUNK_SIZE as usize + 1, CP, &mut out);
    assert!(matches!(got, Err(ContainerReadError::Container(_))));
    assert_eq!(file.position(), u64::MAX - 1);
}

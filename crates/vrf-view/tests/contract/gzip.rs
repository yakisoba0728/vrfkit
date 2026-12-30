#![forbid(unsafe_code)]

use super::*;
use flate2::{Compression, GzBuilder, read::GzDecoder};
use std::io::{BufWriter, Read, Write};

#[test]
fn gzip_is_a_single_reproducible_level_five_member_with_one_internal_lf() {
    let bundle = Options::default()
        .read(&viewer_replay(Build::V1210))
        .unwrap()
        .value;
    compare_member(&bundle);
}

fn compare_member(bundle: &Bundle) {
    let mut encoded = Vec::new();
    bundle.write_gzip(&mut encoded).unwrap();
    assert_eq!(&encoded[..10], &[31, 139, 8, 0, 0, 0, 0, 0, 0, 255]);
    let mut expected = Vec::new();
    let mut reference = BufWriter::with_capacity(
        64 << 10,
        GzBuilder::new()
            .operating_system(255)
            .mtime(0)
            .write(&mut expected, Compression::new(5)),
    );
    serde_json::to_writer(&mut reference, bundle).unwrap();
    reference.write_all(b"\n").unwrap();
    reference.into_inner().unwrap().finish().unwrap();
    assert_eq!(encoded, expected);
    let mut plain = Vec::new();
    GzDecoder::new(&encoded[..])
        .read_to_end(&mut plain)
        .unwrap();
    assert_eq!(plain.pop(), Some(b'\n'));
    assert_eq!(plain, encode(bundle));
}

struct Limited {
    room: usize,
    flushes: usize,
}

impl Write for Limited {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.room == 0 {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        let n = self.room.min(bytes.len()).min(23);
        self.room -= n;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.flushes += 1;
        Err(io::ErrorKind::WriteZero.into())
    }
}

#[test]
fn the_trailer_and_final_flush_cannot_fail_silently() {
    let bundle = Options::default()
        .read(&viewer_replay(Build::V1210))
        .unwrap()
        .value;
    let mut complete = Vec::new();
    bundle.write_gzip(&mut complete).unwrap();
    let mut pipe = Limited {
        room: complete.len() - 1,
        flushes: 0,
    };
    assert_eq!(
        bundle.write_gzip(&mut pipe).unwrap_err().kind(),
        io::ErrorKind::BrokenPipe
    );
    assert_eq!(pipe.flushes, 0);
    let mut pipe = Limited {
        room: usize::MAX,
        flushes: 0,
    };
    assert_eq!(
        bundle.write_gzip(&mut pipe).unwrap_err().kind(),
        io::ErrorKind::WriteZero
    );
    assert_eq!(pipe.flushes, 1);
}

#[test]
fn multiple_blocks_match_serial_compression_and_stop_on_a_broken_pipe() {
    use vrf_testkit::{
        actor::Actor,
        frame::Frame,
        movement::{self, Move, Update},
    };
    let build = Build::V1210;
    let controller = Actor::new(build, 2, 4);
    let mut frames = Vec::new();
    for i in 0..8192u32 {
        let time = 1600 + i * 10;
        let pose = Move::new(time, [i as f32, -0.5, 14.0], (i * 43) as u16);
        let args = movement::rpc(1, &[(0, Update::new(54, [pose]))], None);
        let calls = controller.calls(movement::SLOTS, &[(0, args)]);
        Frame::new(time as f32 / 1000.0)
            .bunch(controller.update(calls))
            .write_to(&mut frames);
    }
    let mut input = viewer_replay(build);
    let mut tail = Replay::new(build);
    tail.data(1600, 83_520, &frames);
    input.extend_from_slice(&tail.finish()[Replay::new(build).finish().len()..]);
    let bundle = Options::default()
        .with_sample_rate(SampleRate::ALL)
        .read(&input)
        .unwrap()
        .value;
    assert_eq!(bundle.counts()["movement"], 8193);
    compare_member(&bundle);
    let mut pipe = Limited {
        room: 0,
        flushes: 0,
    };
    assert_eq!(
        bundle.write_gzip(&mut pipe).unwrap_err().kind(),
        io::ErrorKind::BrokenPipe
    );
    assert_eq!(pipe.flushes, 0);
}

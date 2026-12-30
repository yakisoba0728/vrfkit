#![forbid(unsafe_code)]

//! The only files written by the tests contain generated testkit bytes.

use flate2::bufread::GzDecoder;
use std::{
    convert::Infallible,
    io::{self, Read, Write},
};
use vrf_engine::{ReadError, ReplayEvent, ReplayReader, ReplaySummary};
use vrf_testkit::{
    Build, Header, Info, Replay,
    actor::Actor,
    event::{Event, EventKind},
    frame::Frame,
    movement::viewer_replay,
    schema::{Group, Guid, Snapshot},
};

pub const NAME: &str = "metadata-canary";
pub const EVENT: &str = "event-canary";
pub const CLASS: &str = "/Script/Test.Switch";

/// A complete movement stream with late player identity and private metadata.
pub fn viewer() -> Vec<u8> {
    let build = Build::V1311;
    let source = viewer_replay(build);
    let info = Info {
        friendly_name: NAME,
        ..Info::default()
    };
    let mut bytes = Replay::from_parts(&info, &Header::for_build(build)).finish();
    bytes.extend_from_slice(&source[vrf_container::preamble(&source).unwrap().remaining_offset..]);
    bytes
}

pub fn bad_clock(seconds: f32) -> Event {
    let mut event = EventKind::SpikePlanted.at(2000);
    event.id = EVENT.into();
    let clock = event.payload.len() - 4;
    event.payload[clock..].copy_from_slice(&seconds.to_le_bytes());
    event
}

/// A single complete member with a checked footer. Bound decompression by
/// the independent JSON writer even if the member's length is corrupt.
pub fn check_gzip(bytes: &[u8], expected: &[u8]) {
    let mut decoder = GzDecoder::new(bytes);
    let mut actual = Vec::new();
    decoder
        .by_ref()
        .take(expected.len() as u64 + 1)
        .read_to_end(&mut actual)
        .unwrap();
    assert!(decoder.into_inner().is_empty());
    assert!(
        actual == expected,
        "gzip differs from the redacted plain document"
    );
}

pub struct ShortWriter {
    pub remaining: usize,
}

impl Write for ShortWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.remaining == 0 {
            return Err(io::Error::other("synthetic write limit"));
        }
        let accepted = bytes.len().min(self.remaining);
        self.remaining -= accepted;
        Ok(accepted)
    }

    fn flush(&mut self) -> io::Result<()> {
        Err(io::Error::other("synthetic flush failure"))
    }
}

pub fn read(bytes: &[u8]) -> Result<ReplaySummary, ReadError<Infallible>> {
    ReplayReader::default().read(bytes, &mut |_: ReplayEvent<'_>| Ok(()))
}

pub fn replay(frames: &[u8]) -> Vec<u8> {
    let mut file = Replay::default();
    file.data(0, 1000, frames);
    file.finish()
}

pub fn schema() -> Snapshot {
    Snapshot {
        guids: vec![Guid::new(3, 0, CLASS)],
        groups: vec![Group::new(7, CLASS, 4).field(2, "Enabled", 17)],
    }
}

/// A sparse property, a second write on the same channel and a snapshot
/// sharing numeric identifiers but requiring its own declarations.
pub fn populated(compressed: bool) -> Vec<u8> {
    let info = Info {
        friendly_name: NAME,
        compressed,
        ..Info::default()
    };
    let build = Build::V1311;
    let mut file = Replay::from_parts(&info, &Header::for_build(build));
    let mut event = EventKind::RoundStarted(0).at(1000);
    event.id = EVENT.into();
    let actor = Actor::new(build, 4, 3);
    let open = actor.open(None, &actor.properties(&[(2, vec![true])]));
    let update = actor.update(actor.properties(&[(2, vec![false])]));
    let schema = schema();
    let mut frames = Frame::new(1.0).schema(&schema).bunch(open.clone()).encode();
    Frame::new(1.5).bunch(update).write_to(&mut frames);
    let saved = Frame::new(1.5).bunch(open).encode();
    file.event(&event)
        .data(0, 1500, &frames)
        .checkpoint(0, 1500, &schema.encode(&saved));
    file.finish()
}

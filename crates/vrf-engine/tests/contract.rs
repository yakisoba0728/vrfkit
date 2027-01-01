#![forbid(unsafe_code)]

//! Public, end-to-end contracts over deterministic synthetic bytes only.

use vrf_engine::{CheckpointMode, ReadOptions, ReplayEvent, ReplayReader};
use vrf_testkit::{
    Build, Replay,
    actor::{Actor, delete},
    event::EventKind,
    frame::Frame,
    packet::unfinished_partial_packet,
    schema::{Group, Guid, Snapshot},
};

#[path = "contract/arrays.rs"]
mod arrays;
#[cfg(feature = "browser")]
#[path = "contract/browser.rs"]
mod browser;
#[path = "contract/comparison.rs"]
mod comparison;
#[cfg(all(feature = "native", not(target_arch = "wasm32")))]
#[path = "contract/native.rs"]
mod native;
#[path = "contract/packets.rs"]
mod packets;
#[path = "contract/reader.rs"]
mod reader;
#[path = "contract/seek.rs"]
mod seek;
#[path = "contract/snapshots.rs"]
mod snapshots;
#[path = "contract/verdict.rs"]
mod verdict;

const BUILD: Build = Build::V1311;
const MAIN: &str = "/Script/Test.Main";
const SAVED: &str = "/Script/Test.Snapshot";

fn accept(_: ReplayEvent<'_>) -> Result<(), &'static str> {
    Ok(())
}

fn reader() -> ReplayReader {
    ReplayReader::new(ReadOptions::default().with_checkpoints(CheckpointMode::Include))
}

fn declarations(group: &str, name: &str) -> Snapshot {
    Snapshot {
        guids: vec![Guid::new(5, 0, group)],
        groups: vec![Group::new(1, group, 3).field(1, name, 41)],
    }
}

fn first_frame() -> Vec<u8> {
    let a = Actor::new(BUILD, 3, 5);
    let fields = a.properties(&[(1, vec![true, true, false])]);
    Frame::new(1.0)
        .schema(&declarations(MAIN, "MainValue"))
        .bunch(a.open(None, &fields))
        .encode()
}

fn saved() -> Vec<u8> {
    let a = Actor::new(BUILD, 3, 5);
    let blocks = [
        a.properties(&[(1, vec![false])]),
        a.properties(&[]),
        delete(0, Some(1)),
        a.properties(&[(1, vec![true]), (2, vec![false])]),
    ]
    .concat();
    let frame = Frame::new(2.0)
        .bunch(a.open(None, &blocks))
        .packet(unfinished_partial_packet())
        .encode();
    declarations(SAVED, "SavedValue").encode(&frame)
}

fn timeline() -> Vec<u8> {
    let a = Actor::new(BUILD, 3, 5);
    let follow = Frame::new(3.0)
        .bunch(a.update(a.properties(&[(1, vec![true])])))
        .packet(unfinished_partial_packet())
        .encode();
    let mut replay = Replay::stored(BUILD);
    let body = saved();
    replay
        .data(0, 1000, &first_frame())
        .event(&EventKind::RoundStarted(0).at(1000))
        .checkpoint(4, 2000, &body)
        .push_chunk(1337, &[0; 8])
        .checkpoint(4, 1500, &body)
        .data(1000, 3000, &follow)
        .checkpoint(4, 2000, &body)
        .event(&EventKind::SpikePlanted.at(3250));
    replay.finish()
}

fn data_replay(frame: &[u8]) -> Vec<u8> {
    let mut replay = Replay::stored(BUILD);
    replay.data(0, 1000, frame);
    replay.finish()
}

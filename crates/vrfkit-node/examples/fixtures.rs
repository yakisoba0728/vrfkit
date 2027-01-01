#![forbid(unsafe_code)]

//! Generate tiny deterministic inputs and independent facade outputs for
//! node --test. No replay material or platform-specific binaries are tracked.

use serde_json::json;
use std::io;
use vrf_testkit::{
    BitBuf, BitWrite, Build, Header, Info, Replay,
    actor::{Actor, Spawn},
    archive_that_panics_the_codec, chunk,
    container::{replay_data, replay_data_at},
    event::EventKind,
    frame::{Frame, frame},
    movement::{self, Move, Update, viewer_replay},
    packet::unresolved_packet,
    replication::guid,
    schema::{Group, Guid, Snapshot},
};
use vrfkit::gameplay::timeline::{EventMask, read_timeline};
use vrfkit::{BuildId, SUPPORTED_BRANCHES, gameplay, vrfview};

// The stock viewer fixture uses a single modern SpawnedCharacter slot.
// Encode the measured PlayerState layout for each historical build instead.
fn catalog_replay(build: Build) -> Vec<u8> {
    let version = BuildId::for_branch(build.branch()).unwrap().version();
    let (slots, body) = match version {
        v if v <= "11.10" => (227, 210),
        v if v <= "12.05" => (212, 195),
        _ => (215, 198),
    };
    let schema = Snapshot {
        guids: vec![Guid::new(5, 0, movement::PLAYER_STATE)],
        groups: vec![
            Group::new(3, movement::PLAYER_STATE, slots)
                .field(23, "Subject", 739_601_100)
                .field(body, "SpawnedCharacter", 1_413_303_948),
        ],
    };
    let mut subject = BitBuf::new();
    subject.fstring(&[8, 4, 4, 4, 12].map(|n| "b".repeat(n)).join("-"));
    let player = Actor::new(build, 3, 8);
    let spawn = Spawn {
        archetype: 5,
        ..Spawn::default()
    };
    let fields = player.properties(&[(23, subject), (body, guid(26))]);
    let pose = Move::new(900, [7., 9., 3.], 0);
    let args = movement::rpc(1, &[(0, Update::new(26, [pose]))], None);
    let frame = Frame::new(0.9)
        .schema(&movement::schema(1, 3))
        .schema(&schema)
        .bunch(player.open(Some(spawn), &fields))
        .bunch(movement::opening(Actor::new(build, 2, 4), 3, args))
        .encode();
    let mut replay = Replay::stored(build);
    replay
        .event(&EventKind::RoundStarted(0).at(500))
        .data(900, 900, &frame);
    replay.finish()
}

// Continue the testkit viewer's open controller and tracked body at 100 Hz.
fn motion_chunk(build: Build) -> Vec<u8> {
    let controller = Actor::new(build, 2, 4);
    let mut stream = Vec::new();
    for ms in (1600..2000).step_by(10) {
        let pose = Move::new(ms, [(ms - 1600) as f32 / 10.0, -2., 3.], 0);
        let update = movement::rpc(1, &[(0, Update::new(54, [pose]))], None);
        let block = controller.calls(movement::SLOTS, &[(0, update)]);
        Frame::new(ms as f32 * 0.001)
            .bunch(controller.update(block))
            .write_to(&mut stream);
    }
    chunk(1, &replay_data_at(1600, 1990, &stream, stream.len()))
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let build = Build::V1311;
    let viewer = viewer_replay(build);
    let game = gameplay::read(&viewer)?;
    let timeline = read_timeline(&viewer, EventMask::ALL)?.to_json();
    let everything = read_timeline(&viewer, EventMask::EVERYTHING)?.to_json();
    let mut refused = Replay::new(build);
    refused
        .event(&EventKind::RoundStarted(0).at(10))
        .event(&EventKind::RoundStarted(1).at(10));
    let view = vrfview::Options::default()
        .with_sample_hz(24)?
        .read(&viewer)?;
    let mut gzip = Vec::new();
    view.value.write_gzip(&mut gzip)?;

    // Send one repeatable frame to keep the boundary fixture small on stdout.
    let frame_bytes = frame(2.0, &[], 64 << 10, &[]);
    let data_chunk = chunk(
        1,
        &replay_data_at(2000, 2000, &frame_bytes, frame_bytes.len()),
    );

    let mut failed = Replay::stored(build);
    let packets: &[&[u8]] = &[&unresolved_packet(), &[0]];
    failed.data(0, 1000, &frame(1.0, &[], 0, packets));

    let mut corrupt = Replay::stored(build);
    corrupt.push_chunk(1, &replay_data(&archive_that_panics_the_codec(), 64));

    let info = Info {
        friendly_name: "synthetic \"fixture\"\nonly",
        timestamp: 123,
        encryption_key: b"synthetic-key",
        ..Info::default()
    };
    let mut header = Header::for_build(build);
    header.platform = "synthetic-platform";
    header.game_data = vec!["synthetic-opaque"];
    let mut inventory = Replay::from_parts(&info, &header);
    inventory.checkpoint(0, 1000, &[0]).push_chunk(100, &[1, 2]);
    header.branch = "unmeasured";
    let unknown = Replay::from_parts(&info, &header);

    serde_json::to_writer(
        io::stdout().lock(),
        &json!({
            "catalog": Build::ALL.iter()
                .map(|&build| (build.branch(), catalog_replay(build)))
                .collect::<Vec<_>>(),
            "regional": SUPPORTED_BRANCHES.iter().copied()
                .filter(|branch| Build::from_branch(branch).is_none())
                .map(|branch| {
                    let header = Header { branch, ..Header::default() };
                    (branch, Replay::from_parts(&Info::default(), &header).finish())
                })
                .collect::<Vec<_>>(),
            "viewer": viewer,
            "motionChunk": motion_chunk(build),
            "dataChunk": data_chunk,
            "gameplay": game.value.to_json(&game.summary)?,
            "timeline": timeline,
            "everything": everything,
            "refused": refused.finish(),
            "gzip24": gzip,
            "preamble": Replay::new(build).finish(),
            "failed": failed.finish(),
            "inventory": inventory.finish(),
            "unknown": unknown.finish(),
            "corrupt": corrupt.finish(),
        }),
    )?;
    Ok(())
}

#![forbid(unsafe_code)]

use vrf_base::Cursor;
use vrf_decode::{Counts, Observation, Routes};
use vrf_engine::{ReplayReader, ReplaySummary};
use vrf_records::{ActorRecord, FieldRecord, FieldValue, Registry};
use vrf_testkit::{Build, Replay, frame::Frame, schema::Snapshot};

pub const PLAYER: &str = "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C";

pub fn schema(snapshot: &Snapshot) -> Registry {
    let bytes = Frame::new(1.0).schema(snapshot).encode();
    let mut input = Cursor::new(&bytes);
    input.take(64).unwrap();
    let mut registry = Registry::new();
    registry.apply(&mut input).unwrap();
    registry
}

pub fn summary(routes: Routes) -> ReplaySummary {
    let mut replay = ReplayReader::default()
        .read(
            &Replay::new(Build::V1311).finish(),
            &mut |_: vrf_engine::ReplayEvent<'_>| Ok::<_, ()>(()),
        )
        .unwrap();
    replay.wire_counts = (!routes.is_empty()).then(|| Counts::new(routes));
    replay
}

/// A real packetless checkpoint gives typed fixture rows an independent
/// branch, clock, identity and an empty set of route counts.
pub fn checkpoint_frame(
    routes: Routes,
    seconds: f32,
) -> (ReplaySummary, vrf_engine::CheckpointSummary) {
    use vrf_engine::{CheckpointEvent, CheckpointMode, ReadOptions, ReplayEvent};
    let frame = Frame::new(seconds).encode();
    let mut file = Replay::stored(Build::V1311);
    file.checkpoint(0, 10, &Snapshot::default().encode(&frame));
    let options = ReadOptions::default()
        .with_routes(routes)
        .with_checkpoints(CheckpointMode::Include);
    let mut saved = None;
    let main = ReplayReader::new(options)
        .read(&file.finish(), &mut |event: ReplayEvent<'_>| {
            if let ReplayEvent::Checkpoint(CheckpointEvent::Summary(s)) = event {
                saved = Some(s.clone());
            }
            Ok::<_, std::convert::Infallible>(())
        })
        .unwrap();
    (main, saved.unwrap())
}

pub fn count(
    summary: &mut ReplaySummary,
    fields: &[FieldRecord],
    actors: &[ActorRecord],
    observations: &[Observation],
) {
    summary.field_rows += fields.len() as u64;
    summary.actor_rows += actors.len() as u64;
    summary.packets += 1;
    for o in observations {
        summary
            .wire_counts
            .as_mut()
            .unwrap()
            .get_mut(o.route)
            .observe(o.source(fields).unwrap(), &o.value);
    }
}

pub fn field(guid: u32, group: &str, handle: u32, name: &str, checksum: u32) -> FieldRecord {
    FieldRecord {
        time_ms: 500,
        packet_id: 0,
        channel_index: guid,
        actor_net_guid: guid,
        object_net_guid: None,
        group_path: group.into(),
        field_name: Some(name.into()),
        handle,
        compatible_checksum: Some(checksum),
        bit_count: 0,
        raw_bits: Some(Default::default()),
        value: FieldValue::None,
    }
}

pub fn reference(mut row: FieldRecord, id: u32) -> FieldRecord {
    use vrf_testkit::{BitWrite, replication::guid};
    let (bytes, bits) = guid(id).finish();
    row.raw_bits = Some(bytes.into());
    row.bit_count = bits;
    row.value = FieldValue::I64(id.into());
    row
}

pub fn spawned(actor: u32, pawn: u32) -> FieldRecord {
    reference(
        field(actor, PLAYER, 198, "SpawnedCharacter", 1_413_303_948),
        pawn,
    )
}

pub fn open(id: u32, class: &str) -> ActorRecord {
    ActorRecord {
        time_ms: 500,
        channel_index: id,
        actor_net_guid: id,
        class_path: Some(class.into()),
        event: "open",
        ..Default::default()
    }
}

pub fn int(mut row: FieldRecord, n: i32) -> FieldRecord {
    row.raw_bits = Some(n.to_le_bytes().to_vec().into());
    row.bit_count = 32;
    row.value = FieldValue::I64(n.into());
    row
}

/// Generate deliberately repetitive, synthetic data at run time.
pub fn subject(actor: u32, digit: char) -> FieldRecord {
    let text = [8, 4, 4, 4, 12]
        .map(|count| digit.to_string().repeat(count))
        .join("-");
    let mut row = field(actor, PLAYER, 23, "Subject", 739_601_100);
    let mut bytes = Vec::new();
    vrf_testkit::add_fstring(&mut bytes, &text);
    row.value = FieldValue::Str(text);
    row.bit_count = (8 * bytes.len()) as u32;
    row.raw_bits = Some(bytes.into());
    row
}

/// Send genuine native event chunks, then the supplied typed row stream.
/// These tests deliberately exercise the optional no-companion projection.
pub fn match_history(
    events: &[(u32, vrf_testkit::event::EventKind)],
    fields: &[FieldRecord],
    actors: &[ActorRecord],
    wakes: bool,
) -> Result<vrf_game::MatchSummary, vrf_game::MatchError> {
    let mut bytes = Replay::new(Build::V1311);
    for &(t, kind) in events {
        bytes.event(&kind.at(t));
    }
    let mut builder =
        vrf_game::MatchBuilder::new(vrf_game::Options::default().with_custody_wakes(wakes));
    let mut replay = ReplayReader::default()
        .read(&bytes.finish(), &mut builder)
        .unwrap();
    builder.observe(&vrf_engine::ReplayEvent::Records(
        vrf_engine::ReplayRecords {
            fields,
            actors,
            ..Default::default()
        },
    ))?;
    count(&mut replay, fields, actors, &[]);
    replay.packets = fields
        .iter()
        .map(|r| r.packet_id)
        .chain(actors.iter().map(|a| a.packet_id))
        .max()
        .unwrap_or_default()
        .saturating_add(1);
    builder.finish(&replay)
}

pub fn at(mut f: FieldRecord, time_ms: u32) -> FieldRecord {
    f.time_ms = time_ms;
    f.packet_id = time_ms;
    f
}

pub fn boundary(id: u32, class: &str, event: &'static str, time_ms: u32) -> ActorRecord {
    ActorRecord {
        event,
        time_ms,
        packet_id: time_ms,
        ..open(id, class)
    }
}

pub fn phase(code: u8, time: u32) -> Vec<FieldRecord> {
    let group = format!("{}_ClassNetCache", super::STATE);
    let mut p = at(
        field(2, &group, 25, "MulticastSetPhase.NewPhase", 3_954_716_686),
        time,
    );
    p.raw_bits = Some(vec![code].into());
    p.value = FieldValue::I64(code.into());
    p.bit_count = 8;
    let (h, key) = match code {
        2 => (13, "ClientResetRound"),
        3 => (1, "ClientRoundStart"),
        4 => (0, "ClientBuyPhaseEnd"),
        6 => (2, "Multicast Side Switch Event"),
        _ => return vec![p],
    };
    let mut f = at(field(2, &group, h, key, 0), time);
    f.raw_bits = None;
    f.compatible_checksum = None;
    vec![p, f]
}

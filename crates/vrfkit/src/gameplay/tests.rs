//! Synthetic packet and roster evidence shared across gameplay tests.

use crate::groups::BOMB_PLAYER_STATE;
use crate::{
    ActorRecord, CheckpointIdentity, CheckpointMetadata, FieldRecord, FieldValue,
    MovementProvenance, MovementRecord, PacketSchema, ReadOptions, ReplayEvent, ReplayReader,
    ReplayRecords, ReplaySummary,
    wire::{Observation, Route},
};
use vrf_schema::{NetFieldExport, NetFieldExportGroup, NetGuidCache};

pub(super) fn observed_replay<E: std::fmt::Debug>(
    routes: &[Route],
    observe: impl FnMut(ReplayEvent<'_>) -> Result<(), E>,
) -> ReplaySummary {
    ReplayReader
        .read_with_options(
            &vrf_testkit::replay_preamble(),
            ReadOptions::default().with_wire_routes(routes),
            observe,
        )
        .unwrap()
}

pub(super) fn sample(version: &str, routes: &[Route]) -> ReplaySummary {
    let mut replay = observed_replay(routes, |_| Ok::<_, ()>(()));
    replay.metadata.header.replay_version.branch = format!("++Ares-Core+release-{version}");
    replay
}

pub(super) fn open(id: u32, class: &str) -> ActorRecord {
    ActorRecord {
        actor_net_guid: id,
        channel_index: id,
        class_path: Some(class.into()),
        event: "open",
        ..Default::default()
    }
}

pub(super) fn lifecycle(id: u32, class: &str, event: &'static str, time_ms: u32) -> ActorRecord {
    ActorRecord {
        channel_index: 0,
        event,
        time_ms,
        packet_id: time_ms,
        ..open(id, class)
    }
}

pub(super) fn packet<'a>(
    cache: &'a NetGuidCache,
    actors: &'a [ActorRecord],
    fields: &'a [FieldRecord],
) -> ReplayRecords<'a> {
    ReplayRecords {
        schema: PacketSchema(cache),
        actors,
        fields,
        ..batch(&[], &[])
    }
}

pub(super) fn count_wire(replay: &mut ReplaySummary, fields: &[FieldRecord], obs: &Observation) {
    replay
        .wire_counts
        .as_mut()
        .unwrap()
        .get_mut(obs.route)
        .observe(&fields[obs.fields.clone()], &obs.value);
}

pub(super) fn checkpoint() -> CheckpointMetadata {
    CheckpointMetadata {
        identity: CheckpointIdentity::new(0, "test"),
        group: String::new(),
        metadata: String::new(),
        time1: 0,
        time2: 0,
        archive_size_bytes: 0,
        trailing_bytes: 0,
    }
}

pub(super) fn unique(digit: &str) -> Vec<u8> {
    let mut raw = vec![0xf8, 5, 0, 0, 0];
    raw.extend(b"Riot\0");
    raw.extend(subject(0, digit).raw_bits.unwrap());
    raw
}

#[track_caller]
pub(super) fn refused<E: Copy + std::fmt::Debug + PartialEq>(
    mut observe: impl FnMut(&ReplayEvent<'_>) -> Result<(), E>,
    records: ReplayRecords<'_>,
    summary: &ReplaySummary,
    expected: E,
) {
    assert_eq!(observe(&ReplayEvent::Records(records)), Err(expected));
    assert_eq!(
        observe(&ReplayEvent::Metadata(&summary.metadata)),
        Err(expected)
    );
}

pub(crate) fn group(
    cache: &mut NetGuidCache,
    index: u32,
    path: &str,
    handles: &[(u32, &str, u32)],
) {
    group_sized(cache, index, path, 256, handles.iter().copied());
}

pub(crate) fn group_sized<'a>(
    cache: &mut NetGuidCache,
    index: u32,
    path: impl Into<String>,
    count: u32,
    handles: impl IntoIterator<Item = (u32, &'a str, u32)>,
) {
    cache
        .add_export_group(NetFieldExportGroup::new(path.into(), index, count))
        .unwrap();
    for (handle, name, crc) in handles {
        set_field(cache, index, handle, name, crc);
    }
}

#[track_caller]
pub(crate) fn set_field(
    cache: &mut NetGuidCache,
    index: u32,
    handle: u32,
    name: &str,
    compatible_checksum: u32,
) {
    let field = NetFieldExport {
        handle,
        name: name.into(),
        compatible_checksum,
    };
    assert!(cache.set_field_on_group(index, field).unwrap());
}

pub(super) fn packed(mut value: u32) -> Vec<u8> {
    let mut raw = Vec::new();
    loop {
        let part = ((value & 0x7f) as u8) << 1;
        value >>= 7;
        raw.push(part | u8::from(value != 0));
        if value == 0 {
            return raw;
        }
    }
}

pub(crate) fn declaration(packet: u32, state: u32, body: u32) -> FieldRecord {
    let raw = packed(body);
    FieldRecord {
        time_ms: 1000 - packet,
        packet_id: packet,
        channel_index: state,
        actor_net_guid: state,
        object_net_guid: None,
        group_path: BOMB_PLAYER_STATE.into(),
        handle: 14,
        field_name: Some("SpawnedCharacter".into()),
        compatible_checksum: Some(1_413_303_948),
        bit_count: raw.len() as u32 * 8,
        raw_bits: Some(raw.into()),
        value: FieldValue::I64(i64::from(body)),
    }
}

pub(crate) fn batch<'a>(
    movement: &'a [MovementRecord],
    provenance: &'a [MovementProvenance],
) -> ReplayRecords<'a> {
    ReplayRecords {
        schema: crate::PacketSchema::empty(),
        fields: &[],
        actors: &[],
        movement_count: movement.len() as u64,
        movement,
        movement_provenance: provenance,
        movement_wire: None,
        wire_routes: crate::wire::Routes::NONE,
        wire_values: None,
        partials: &[],
    }
}

pub(crate) fn subject(guid: u32, digit: &str) -> FieldRecord {
    let id = [8, 4, 4, 4, 12].map(|n| digit.repeat(n)).join("-");
    let mut raw = 37_i32.to_le_bytes().to_vec();
    raw.extend(id.as_bytes());
    raw.push(0);
    FieldRecord {
        handle: 23,
        bit_count: 328,
        compatible_checksum: Some(739_601_100),
        raw_bits: Some(raw.into()),
        field_name: Some("Subject".into()),
        value: FieldValue::Str(id),
        ..declaration(1, guid, 0)
    }
}

pub(super) fn empty_snapshot(index: u32) -> crate::CheckpointSummary {
    use crate::CheckpointEvent;
    use vrf_testkit::{
        chunk,
        replay::{checkpoint, checkpoint_tables},
        replay_preamble,
    };

    let mut data = replay_preamble();
    data.extend(chunk(2, &checkpoint(0, &checkpoint_tables(&[]), 0)));
    let mut result = None;
    ReplayReader
        .read_with_options(
            &data,
            ReadOptions::default().with_checkpoints(true),
            |event| {
                if let ReplayEvent::Checkpoint(CheckpointEvent::Summary(summary)) = event {
                    result = Some(summary.clone());
                }
                Ok::<(), ()>(())
            },
        )
        .unwrap();
    let mut summary = result.unwrap();
    summary.metadata.identity.checkpoint_index = index;
    summary
}

#[test]
fn failed_observations_survive_later_callbacks_and_completion() {
    use super::{
        InputTimeline, MatchBuilder, abilities, blinds, connections, economy, effects, firing,
        health, lives, scores, targets, ultimates, weapons,
    };
    let mut replay = observed_replay(&[], |_| Ok::<_, ()>(()));
    replay.non_finite_frame_times = 1;
    let premature = ReplayEvent::Records(batch(&[], &[]));
    let valid = ReplayEvent::Metadata(&replay.metadata);
    macro_rules! check {
        ($builder:ty $(, $arg:expr)?) => {{
            let mut builder = <$builder>::default();
            let first = builder.observe(&premature).unwrap_err();
            assert_eq!(builder.observe(&valid).unwrap_err(), first);
            assert_eq!(builder.finish(&replay $(, $arg)?).err(), Some(first));
        }};
    }
    check!(blinds::Builder);
    check!(connections::Builder);
    check!(economy::Builder);
    check!(abilities::Builder);
    check!(abilities::contexts::Builder);
    check!(health::Builder);
    check!(lives::Builder);
    check!(targets::Builder);
    check!(effects::Builder);
    check!(firing::Builder);
    check!(scores::Builder, scores::Origin::FirstWrite);
    check!(ultimates::Builder, ultimates::Origin::FirstWrite);
    check!(weapons::Builder);
    check!(InputTimeline);
    check!(MatchBuilder);
}

#[test]
fn main_histories_require_one_supported_branch_before_snapshots() {
    use super::*;
    let snapshot = empty_snapshot(0);
    let event = ReplayEvent::Checkpoint(crate::CheckpointEvent::Summary(&snapshot));
    let metadata = |branch: &str| {
        let mut m = vrf_container::parse_preamble(&vrf_testkit::replay_preamble()).unwrap();
        m.header.replay_version.branch = branch.into();
        m
    };
    let unsupported = metadata("unknown");
    let measured = metadata("++Ares-Core+release-13.11");
    let bad = ReplayEvent::Metadata(&unsupported);
    let valid = ReplayEvent::Metadata(&measured);
    macro_rules! check {
        ($($domain:ident),+) => {$({
            use $domain::{Builder, Error::*};
            assert_eq!(Builder::default().observe(&event), Err(Incomplete));
            let mut b = Builder::default();
            assert_eq!(b.observe(&bad), Err(Unsupported));
            assert_eq!(b.observe(&valid), Err(Unsupported));
            let mut b = Builder::default();
            b.observe(&valid).unwrap();
            b.observe(&event).unwrap();
            assert_eq!(b.observe(&bad), Err(Incomplete));
        })+};
    }
    check!(health, lives, ultimates, weapons, firing, scores, blinds);
}

#[test]
fn invalid_frame_clocks_never_supply_gameplay_timestamps() {
    use super::*;
    let mut replay = sample("13.11", Route::SUPPORTED);
    replay.non_finite_frame_times = 1;
    let metadata = ReplayEvent::Metadata(&replay.metadata);
    macro_rules! check {
        ($module:ident $(, $arg:expr)?) => {{
            let mut builder = $module::Builder::default();
            builder.observe(&metadata).unwrap();
            assert_eq!(builder.finish(&replay $(, $arg)?).err(), Some($module::Error::Clock));
        }};
    }
    check!(abilities);
    check!(blinds);
    check!(connections);
    check!(economy);
    check!(effects);
    check!(firing);
    check!(health);
    check!(lives);
    check!(scores, scores::Origin::FirstWrite);
    check!(targets);
    check!(ultimates, ultimates::Origin::FirstWrite);
    check!(weapons);
    let mut input = InputTimeline::default();
    input.observe(&metadata).unwrap();
    assert_eq!(input.finish(&replay).err(), Some(InputTimelineError::Clock));
    let mut game = MatchBuilder::default();
    game.observe(&metadata).unwrap();
    assert_eq!(game.finish(&replay).err(), Some(MatchError::Clock));
    assert_eq!(
        arenas::Builder::default().finish(&replay).err(),
        Some(arenas::Error::Clock)
    );
    let branch = &replay.metadata.header.replay_version.branch;
    let mut snapshot = empty_snapshot(0);
    snapshot.non_finite_frame_times = 1;
    assert_eq!(
        arenas::Builder::default()
            .finish_checkpoint(branch, &snapshot)
            .err(),
        Some(arenas::Error::Clock)
    );
    assert_eq!(
        blinds::SnapshotBuilder::new(branch, 0)
            .unwrap()
            .finish(&snapshot)
            .err(),
        Some(blinds::Error::Clock)
    );
    let mut targets = targets::Builder::default();
    targets.observe(&metadata).unwrap();
    let end = ReplayEvent::Checkpoint(crate::CheckpointEvent::Summary(&snapshot));
    assert_eq!(targets.observe(&end), Err(targets::Error::Clock));
}

//! Independent clocks, component registries and scopes.

use super::*;
use crate::gameplay::{
    RecordProvenance,
    scores::source::COUNTERS,
    tests::{declaration, empty_snapshot, group, open, packet, sample},
};
use crate::groups::BOMB_PLAYER_STATE;
use crate::{
    CheckpointEvent, CheckpointIdentity, CheckpointSummary, FieldRecord, FieldValue, NetGuidRecord,
    ReplayEvent,
};
use vrf_schema::{NetGuidCache, NetworkGuid};

const KILL: &str = "AggregateKills";
const CRC: u32 = 1_809_942_570;
const COMPONENT: &str = "BasicCombatStatsComponent";

fn reading(row: u64, time_ms: u32, value: i32) -> Reading {
    Reading {
        counter: Counter::Kills,
        write: Write {
            position: Position {
                field_row_ordinal: row,
                source: RecordProvenance {
                    actor_net_guid: 2,
                    object_net_guid: Some(12),
                    time_ms,
                    packet_id: 0,
                    channel_index: 2,
                },
            },
            value,
        },
    }
}

#[test]
fn through_frame_uses_the_last_physical_write_and_keeps_later_evidence_separate() {
    let first = reading(8, 100, 1);
    let tied = reading(10, 100, 2);
    let next = reading(15, 200, 3);
    let history = History::compare(
        vec![first, tied, next],
        vec![
            (0, reading(0, 100, 2)),
            (1, reading(100, 199, 3)),
            (2, reading(101, 200, 3)),
        ],
    )
    .unwrap();
    let rows: Vec<_> = history.for_counter(2, Counter::Kills).collect();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].agrees(), Some(true));
    assert_eq!(rows[0].prior, Some(tied.write));
    assert_eq!(rows[1].agrees(), Some(false));
    assert_eq!(rows[1].following, Some(next.write));
    assert!(rows[1].next_millisecond());
    assert_eq!(history.echoes_after(tied.write, 99).count(), 1);
    assert_eq!(history.echoes_after(tied.write, 100).count(), 0);
    assert_eq!(history.echoes_after(first.write, 0).count(), 0);
    assert_eq!(history.echoes_after(next.write, 199).count(), 1);
    assert_eq!(history.for_counter(2, Counter::Assists).count(), 0);
}

#[test]
fn no_prior_never_uses_a_future_write_or_another_component() {
    let first = reading(8, 100, 1);
    let mut other = reading(0, 150, 1);
    other.write.position.source.object_net_guid = Some(14);
    let mut actor = reading(1, 100, 1);
    actor.write.position.source.actor_net_guid = 4;
    let mut counter = reading(2, 100, 1);
    counter.counter = Counter::Deaths;
    let rows = History::compare(
        vec![first],
        vec![
            (0, reading(0, 99, 1)),
            (1, other),
            (1, actor),
            (1, counter),
            (2, reading(4, 99, 0)),
        ],
    )
    .unwrap()
    .snapshots;
    assert!(rows.iter().all(|row| row.agrees().is_none()));
    assert!(rows[0].next_millisecond());
    assert!(rows[1..].iter().all(|row| !row.next_millisecond()));
}

#[test]
fn same_snapshot_duplicates_and_main_regressions_are_not_comparable() {
    let a = reading(1, 50, 1);
    let b = reading(2, 49, 2);
    assert_eq!(History::compare(vec![a, b], vec![]), Err(Error::Order));
    assert_eq!(History::compare(vec![a, a], vec![]), Err(Error::Order));
    assert_eq!(
        History::compare(vec![], vec![(1, a), (1, b)]),
        Err(Error::Duplicate {
            checkpoint_index: 1
        })
    );
}

fn context() -> (NetGuidCache, ReplaySummary, FieldRecord) {
    let mut replay = sample("13.05", &[]);
    let mut cache = NetGuidCache::default();
    group(&mut cache, 1, COUNTERS, &[(2, KILL, CRC)]);
    cache
        .set_net_guid_path(12, COMPONENT, Some(NetworkGuid(2)))
        .unwrap();
    replay.net_guids.push(NetGuidRecord {
        net_guid: 12,
        path: COMPONENT.into(),
        outer_net_guid: Some(2),
    });
    replay.field_rows = 1;
    replay.actor_rows = 1;
    replay.packets = 1;
    let field = FieldRecord {
        time_ms: 100,
        object_net_guid: Some(12),
        handle: 2,
        field_name: Some(KILL.into()),
        group_path: COUNTERS.into(),
        compatible_checksum: Some(CRC),
        bit_count: 32,
        raw_bits: Some(1_i32.to_le_bytes().to_vec().into()),
        value: FieldValue::I64(1),
        ..declaration(0, 2, 4)
    };
    (cache, replay, field)
}

fn checkpoint(replay: &ReplaySummary, index: u32) -> CheckpointSummary {
    let mut end = empty_snapshot(index);
    end.metadata.identity = CheckpointIdentity::new(index, "repeated");
    end.net_guids.clone_from(&replay.net_guids);
    end.packets = 1;
    end.actor_rows = 1;
    end.field_rows = 1;
    end
}

fn saved(
    b: &mut Builder,
    end: &CheckpointSummary,
    cache: &NetGuidCache,
    field: FieldRecord,
) -> Result<(), Error> {
    let mut actor = open(2, BOMB_PLAYER_STATE);
    actor.channel_index = 6;
    b.observe(&ReplayEvent::Checkpoint(CheckpointEvent::Metadata(
        &end.metadata,
    )))?;
    b.observe(&ReplayEvent::Checkpoint(CheckpointEvent::Records {
        checkpoint: &end.metadata,
        records: packet(cache, &[actor], &[field]),
        blocks: &[],
    }))?;
    b.observe(&ReplayEvent::Checkpoint(CheckpointEvent::Summary(end)))
}

#[test]
fn repeated_wire_labels_use_local_openings_but_global_saved_ordinals() {
    let (cache, mut replay, field) = context();
    let mut builder = Builder::default();
    builder
        .observe(&ReplayEvent::Metadata(&replay.metadata))
        .unwrap();
    builder
        .observe(&ReplayEvent::Records(packet(
            &cache,
            &[open(2, BOMB_PLAYER_STATE)],
            &[field.clone()],
        )))
        .unwrap();
    for index in 0..2 {
        let end = checkpoint(&replay, index);
        let mut local = field.clone();
        local.channel_index = 6;
        local.time_ms += 1 + index;
        saved(&mut builder, &end, &cache, local).unwrap();
        replay.checkpoints.chunks += 1;
        replay.checkpoints.actor_rows += 1;
        replay.checkpoints.field_rows += 1;
    }
    let history = builder.finish(&replay).unwrap();
    assert_eq!(history.snapshots.len(), 2);
    for (i, snap) in history.snapshots.iter().enumerate() {
        assert_eq!(snap.checkpoint_index, i as u32);
        assert_eq!(snap.saved.write.position.field_row_ordinal, i as u64);
        assert_eq!(snap.saved.write.position.source.channel_index, 6);
        assert_eq!(snap.agrees(), Some(true));
    }
}

#[test]
fn malformed_scope_local_sources_remain_refused_through_finish() {
    for case in 0..8 {
        let (cache, replay, mut field) = context();
        let mut builder = Builder::default();
        builder
            .observe(&ReplayEvent::Metadata(&replay.metadata))
            .unwrap();
        let mut end = checkpoint(&replay, 0);
        field.channel_index = 6;
        match case {
            0 => field.channel_index = 2,
            1 => field.compatible_checksum = None,
            2 => field.object_net_guid = Some(14),
            3 => field.value = FieldValue::I64(2),
            4 => field.bit_count = 31,
            5 => field.field_name = None,
            6 => end.net_guids[0].outer_net_guid = Some(4),
            _ => field.handle = 3,
        }
        let error = Error::Source {
            checkpoint_index: Some(0),
            row: 0,
        };
        assert_eq!(saved(&mut builder, &end, &cache, field), Err(error));
        assert_eq!(builder.finish(&replay), Err(error));
    }
}

#[test]
fn mismatched_checkpoint_identity_incomplete_counts_and_nonfinite_clocks_are_refused() {
    for case in 0..4 {
        let (cache, replay, mut field) = context();
        let mut builder = Builder::default();
        builder
            .observe(&ReplayEvent::Metadata(&replay.metadata))
            .unwrap();
        let mut end = checkpoint(&replay, 0);
        field.channel_index = 6;
        match case {
            0 => end.metadata.identity.checkpoint_index = 1,
            1 => end.field_rows += 1,
            2 => end.non_finite_frame_times += 1,
            _ => {
                builder
                    .observe(&ReplayEvent::Checkpoint(CheckpointEvent::Metadata(
                        &end.metadata,
                    )))
                    .unwrap();
                end.metadata.identity = CheckpointIdentity::new(0, "other");
                assert_eq!(
                    builder.observe(&ReplayEvent::Checkpoint(CheckpointEvent::Summary(&end))),
                    Err(Error::Incomplete)
                );
                continue;
            }
        }
        assert_eq!(
            saved(&mut builder, &end, &cache, field),
            Err(if case == 2 {
                Error::Clock
            } else {
                Error::Incomplete
            })
        );
    }
}

#[test]
fn the_slice_and_bounded_helpers_accept_an_empty_population() {
    let bytes = vrf_testkit::replay_preamble();
    let (direct, _) = read(&bytes).unwrap();
    let (stream, _) = read_bounded(&mut &bytes[..], bytes.len()).unwrap();
    assert_eq!(direct, stream);
    assert!(stream.snapshots.is_empty());
    assert!(matches!(
        read_bounded(&mut &bytes[..], bytes.len() - 1),
        Err(ReadError::InputLimit { .. })
    ));
}

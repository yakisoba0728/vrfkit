//! Snapshot identity, offset and independent population controls.

mod bomb;

use super::*;
use crate::{
    CheckpointEvent, CheckpointIdentity, CheckpointSummary, FieldRecord, ReplayEvent,
    gameplay::tests::{declaration, empty_snapshot, group, open, packet, sample},
    wire::Route,
};
use vrf_schema::NetGuidCache;

const PASSIVE: &str = "/Game/Characters/Paprika/S0/Passive/Ability_Paprika_Passive_Telekinesis.Ability_Paprika_Passive_Telekinesis_C";
const KEY: &str = "PulledEquippable";
const CRC: u32 = 3_530_381_729;

fn passive(value: u32) -> FieldRecord {
    FieldRecord {
        group_path: PASSIVE.into(),
        field_name: Some(KEY.into()),
        handle: 61,
        compatible_checksum: Some(CRC),
        ..declaration(0, 8, value)
    }
}

fn builder(selected: Selection) -> (Builder, ReplaySummary) {
    let replay = sample("13.11", &[]);
    let mut b = Builder::new(selected);
    b.observe(&ReplayEvent::Metadata(&replay.metadata)).unwrap();
    (b, replay)
}

fn submit(
    b: &mut Builder,
    replay: &mut ReplaySummary,
    end: &CheckpointSummary,
    rows: &[FieldRecord],
) -> Result<(), Error> {
    submit_fields(b, replay, end, rows, PASSIVE, &[(61, KEY, CRC)])
}

fn submit_fields(
    b: &mut Builder,
    replay: &mut ReplaySummary,
    end: &CheckpointSummary,
    rows: &[FieldRecord],
    class: &str,
    fields: &[(u32, &str, u32)],
) -> Result<(), Error> {
    let mut cache = NetGuidCache::default();
    group(&mut cache, 1, class, fields);
    b.observe(&ReplayEvent::Checkpoint(CheckpointEvent::Metadata(
        &end.metadata,
    )))?;
    if !rows.is_empty() {
        b.observe(&ReplayEvent::Checkpoint(CheckpointEvent::Records {
            checkpoint: &end.metadata,
            records: packet(&cache, &[open(8, class)], rows),
            blocks: &[],
        }))?;
    }
    b.observe(&ReplayEvent::Checkpoint(CheckpointEvent::Summary(end)))?;
    replay.checkpoints.chunks += 1;
    replay.checkpoints.field_rows += end.field_rows;
    replay.checkpoints.actor_rows += end.actor_rows;
    Ok(())
}

fn snapshot(index: u32, fields: u64) -> CheckpointSummary {
    let mut end = empty_snapshot(index);
    end.metadata.identity = CheckpointIdentity::new(index, "again");
    end.actor_rows = u64::from(fields > 0);
    end.packets = u32::from(fields > 0);
    end.field_rows = fields;
    end
}

#[test]
fn selection_keeps_requested_routes_and_enables_only_the_saved_blind_decoder() {
    let base = ReadOptions::default()
        .with_movement_wire(true)
        .with_wire_routes(&[Route::BombBeep]);
    let selected = Selection::default().extend_options(base);
    assert!(selected.checkpoints && selected.movement_wire && !selected.omit_movement_rows);
    assert_eq!(selected.wire_routes, base.wire_routes);
    let all = Selection::all().extend_options(base);
    assert!(all.wire_routes.contains(Route::BombBeep));
    assert!(all.wire_routes.contains(Route::ActiveBlinds));
    assert_eq!(all.wire_routes.len(), 2);
    assert!(Selection::all().options().omit_movement_rows);
    assert_eq!(
        Selection::all().extend_options(all).wire_routes,
        all.wire_routes
    );
}

#[test]
fn repeated_labels_and_empty_snapshots_keep_global_provenance_and_local_targets() {
    let (mut b, mut replay) = builder(Selection {
        items: true,
        ..Selection::default()
    });
    submit(&mut b, &mut replay, &snapshot(0, 1), &[passive(10)]).unwrap();
    submit(&mut b, &mut replay, &snapshot(1, 0), &[]).unwrap();
    submit(&mut b, &mut replay, &snapshot(2, 1), &[passive(0)]).unwrap();
    let history = b.finish(&replay).unwrap();
    let first = history.checkpoint(0).unwrap();
    assert_eq!(history.for_field(0), Some(first));
    assert_eq!(
        first.items.as_ref().unwrap().pulled_writes[0].value,
        Some(10)
    );
    assert!(first.blinds.is_none() && first.reports.is_none() && first.streaks.is_none());
    assert!(first.blind_position(0).is_none());
    let empty = history.checkpoint(1).unwrap();
    assert_eq!(empty.fields, 1..1);
    assert_eq!(empty.items, Some(items::SavedTargets::default()));
    let last = history.for_field(1).unwrap();
    assert_eq!(last.index, 2);
    assert_eq!(last.actors, 1..2);
    let targets = last.items.as_ref().unwrap();
    assert!(targets.origins.is_empty());
    assert_eq!(targets.pulled_writes[0].position.field_row_ordinal, 1);
    assert_eq!(targets.pulled_writes[0].value, Some(0));
    assert!(history.for_field(2).is_none() && history.checkpoint(3).is_none());
}

#[test]
fn bad_targets_are_neither_explicit_clears_nor_inherited_values() {
    let (mut b, mut replay) = builder(Selection::all());
    for case in 0..7 {
        let mut bad = passive(10);
        match case {
            0 => bad.channel_index = 2,
            1 => bad.object_net_guid = Some(12),
            2 => bad.compatible_checksum = None,
            3 => bad.bit_count -= 1,
            4 => bad = passive(11),
            5 => bad.field_name = None,
            _ => bad.value = crate::FieldValue::I64(0),
        }
        submit(&mut b, &mut replay, &snapshot(case, 2), &[passive(0), bad]).unwrap();
    }
    for (i, cp) in b
        .finish(&replay)
        .unwrap()
        .checkpoints
        .into_iter()
        .enumerate()
    {
        let targets = cp.items.unwrap();
        assert_eq!(targets.pulled_writes.len(), 1);
        assert_eq!(targets.refused, [2 * i as u64 + 1]);
        assert_eq!(cp.reports.unwrap(), Reports::default());
        assert_eq!(cp.rewards.unwrap(), Rewards::default());
        assert_eq!(cp.spike.unwrap(), Spike::default());
        assert!(cp.phases.unwrap().readings.is_empty());
    }
}

#[test]
fn omitted_words_and_anonymous_slots_remain_unobservable() {
    let at = Position::new(&declaration(1, 8, 4), 2);
    let mut value = RewardWrite::default();
    value.words[5] = Some([0; 4]);
    value.words[6] = Some(2_u32.to_le_bytes());
    let mut slot = Slot {
        position: at,
        binding: rewards::Binding::default(),
        first_row: 2,
        presence: 1 << 5,
        value,
    };
    assert_eq!(slot.transmitted_word(5), Some(0));
    assert_eq!(slot.transmitted_word(6), None);
    assert_eq!(slot.transmitted_word(usize::MAX), None);
    let mut saved = Rewards::default();
    saved.slots.push(slot.clone());
    slot.binding.direct = Some(at);
    saved.slots.push(slot);
    assert_eq!(saved.for_player(8).count(), 1);
    assert_eq!(saved.for_player(4).count(), 0);
}

#[test]
fn incorrect_scope_order_identity_count_and_clock_poison_the_read() {
    for case in 0..6 {
        let (mut b, mut replay) = builder(Selection::default());
        let mut end = snapshot(0, 1);
        match case {
            0 => end.metadata.identity = CheckpointIdentity::new(1, "again"),
            1 => end.metadata.identity = CheckpointIdentity::new(0, ""),
            2 => end.actor_rows += 1,
            3 => end.field_rows += 1,
            4 => end.non_finite_frame_times += 1,
            _ => end.packets = 0,
        }
        let expected = if case == 4 {
            Error::Clock
        } else {
            Error::Incomplete
        };
        assert_eq!(
            submit(&mut b, &mut replay, &end, &[passive(0)]),
            Err(expected)
        );
        assert_eq!(b.finish(&replay), Err(expected));
    }
}

#[test]
fn callbacks_cannot_relabel_a_snapshot_or_resume_main_early() {
    for mismatch in [false, true] {
        let (mut b, replay) = builder(Selection::default());
        let mut end = snapshot(0, 0);
        b.observe(&ReplayEvent::Checkpoint(CheckpointEvent::Metadata(
            &end.metadata,
        )))
        .unwrap();
        end.metadata.identity = CheckpointIdentity::new(0, "other");
        let error = if mismatch {
            b.observe(&ReplayEvent::Checkpoint(CheckpointEvent::Summary(&end)))
        } else {
            b.observe(&ReplayEvent::Records(packet(
                &NetGuidCache::default(),
                &[],
                &[],
            )))
        };
        assert_eq!(error, Err(Error::Incomplete));
        assert_eq!(b.finish(&replay), Err(Error::Incomplete));
    }
}

#[test]
fn missing_summary_and_wrong_table_totals_are_incomplete() {
    for case in 0..4 {
        let (mut b, mut replay) = builder(Selection::default());
        let end = snapshot(0, 0);
        if case == 0 {
            b.observe(&ReplayEvent::Checkpoint(CheckpointEvent::Metadata(
                &end.metadata,
            )))
            .unwrap();
        } else {
            submit(&mut b, &mut replay, &end, &[]).unwrap();
            match case {
                1 => replay.checkpoints.chunks += 1,
                2 => replay.checkpoints.field_rows += 1,
                _ => replay.checkpoints.actor_rows += 1,
            }
        }
        assert_eq!(b.finish(&replay), Err(Error::Incomplete));
    }
}

#[test]
fn bounded_and_slice_reads_cover_the_same_empty_populations() {
    let bytes = vrf_testkit::replay_preamble();
    let select = Selection::all();
    let (direct, _) = read(&bytes, select).unwrap();
    let (stream, _) = read_bounded(&mut &bytes[..], bytes.len(), select).unwrap();
    assert_eq!(direct, stream);
    assert!(stream.checkpoints.is_empty());
    assert!(matches!(
        read_bounded(&mut &bytes[..], bytes.len() - 1, select),
        Err(ReadError::InputLimit { .. })
    ));
}

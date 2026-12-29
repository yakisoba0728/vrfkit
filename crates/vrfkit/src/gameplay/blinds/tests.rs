use super::*;
use crate::{
    ActorRecord, FieldValue,
    gameplay::tests::{batch, empty_snapshot, group_sized, sample},
    wire::{ActiveBlinds, Capture},
};
use vrf_decode::continuous_effects::Layout;
use vrf_schema::{NetGuidCache, NetworkGuid};
use vrf_testkit::{BitWrite, BitWriter};

const BRANCH: &str = "++Ares-Core+release-12.04";

fn slot(w: &mut BitWriter, index: u32, id: u32, causer: u32, early: bool) {
    w.int_packed(index + 1)
        .int_packed(4)
        .int_packed(32)
        .u32(id)
        .int_packed(5);
    let effect = u64::from(id + 100);
    if early {
        w.int_packed(9)
            .bit(true)
            .int_packed(0)
            .int_packed(6)
            .int_packed(64)
            .bits(effect, 64);
    } else {
        w.int_packed(64)
            .bits(effect, 64)
            .int_packed(6)
            .int_packed(297)
            .bit(false)
            .fstring("DedicatedServerWorldSourceID")
            .i32(0);
    }
    w.int_packed(7)
        .int_packed(1)
        .bit(false)
        .int_packed(8)
        .int_packed(1)
        .bit(false)
        .int_packed(9)
        .int_packed(32)
        .f32(1.1)
        .int_packed(10)
        .int_packed(32)
        .f32(4.)
        .int_packed(11)
        .int_packed(16)
        .int_packed(129)
        .int_packed(12)
        .int_packed(8)
        .int_packed(causer)
        .int_packed(0);
}

fn array(items: &[(u32, u32)]) -> (Vec<u8>, u32) {
    let mut w = BitWriter::new();
    w.int_packed(items.len() as u32);
    for (i, &(id, cause)) in items.iter().enumerate() {
        slot(&mut w, i as u32, id, cause, true);
    }
    w.int_packed(0).finish()
}

fn delta(items: &[(u32, u32)]) -> ActiveBlinds {
    let (bytes, n) = array(items);
    Layout::for_branch(BRANCH)
        .unwrap()
        .decode_blinds(&bytes, n)
        .unwrap()
}

fn position(packet: u32) -> Position {
    let mut row = crate::gameplay::tests::declaration(packet, 4, 10);
    row.object_net_guid = Some(6);
    row.time_ms = 10 * packet;
    Position::new(&row, u64::from(packet) * 2)
}

fn apply(inputs: &[ActiveBlinds]) -> Result<History, Error> {
    let mut state = Component::default();
    let mut h = History::default();
    for (i, update) in inputs.iter().enumerate() {
        state.apply(&mut h, position(i as u32 + 1), update, false)?;
    }
    Ok(h)
}

#[test]
fn overlapping_blinds_move_and_clear_without_estimated_endings() {
    let initial = delta(&[(9, 8), (10, 12)]);
    let mut moved = delta(&[(10, 0)]);
    let patch = &mut moved.writes[0];
    patch.source_id = None;
    patch.start_net_movement_time = None;
    patch.initial_duration = None;
    let mut retained = moved.clone();
    retained.writes.clear();
    let h = apply(&[initial, moved, retained]).unwrap();
    let [a, b] = h.lifetimes() else { panic!() };
    assert_eq!(a.end, Some(position(2)));
    assert_eq!(
        (b.first_index, b.last_index, b.moves, b.end),
        (1, 0, 1, None)
    );
    assert_eq!(b.values.causing_actor_net_guid, 12);
    assert_eq!(b.last, position(3));
    let moved = h.updates()[1].slots[0];
    assert_eq!((moved.previous_index, moved.lifetime), (Some(1), 1));
    assert_eq!(moved.values.causing_actor_net_guid, 0);
    assert_eq!(h.active_at(9).count(), 0);
    assert_eq!(h.active_at(10).count(), 2);
    assert_eq!(h.active_at(20).collect::<Vec<_>>(), [b]);
}

#[test]
fn only_the_two_tick_aligned_handoff_shapes_may_inherit_a_new_slot() {
    let run = |next| apply(&[delta(&[(9, 8)]), next]);
    for config in [false, true] {
        let mut next = delta(&[(11, 12)]);
        let patch = &mut next.writes[0];
        patch.source_id = None;
        patch.local = None;
        patch.transient = None;
        patch.start_net_movement_time = Some(4. + 141. / 128.);
        patch.initial_duration = config.then_some(2.);
        patch.blind_config_net_guid = config.then_some(131);
        let h = run(next.clone()).unwrap();
        assert_eq!(h.lifetimes()[0].end, Some(position(2)));
        assert_eq!(h.lifetimes()[1].inherited_from, Some(0));
        assert_eq!(
            h.lifetimes()[1].values.initial_duration,
            if config { 2. } else { 1.1 }
        );
        for bad in 0..6 {
            let mut next = next.clone();
            let patch = &mut next.writes[0];
            match bad {
                0 => patch.start_net_movement_time = Some(4. + 140. / 128.),
                1 => patch.blind_config_net_guid = (!config).then_some(131),
                2 => patch.local = Some(false),
                3 => patch.causing_actor_net_guid = Some(0),
                4 => patch.effect_id = Some(109),
                _ => patch.causing_actor_net_guid = Some(8),
            }
            assert_eq!(run(next), Err(Error::Baseline));
        }
    }
}

#[test]
fn incomplete_conflicting_and_reappearing_effects_are_refused() {
    let mut incomplete = delta(&[(9, 8)]);
    incomplete.writes[0].local = None;
    let mut duplicate = delta(&[(10, 8), (11, 12)]);
    duplicate.writes[1].effect_id = Some(110);
    for updates in [
        vec![incomplete],
        vec![duplicate],
        vec![delta(&[(9, 8), (9, 12)])],
        vec![delta(&[(9, 8)]), delta(&[(9, 12)])],
        vec![delta(&[(9, 8)]), delta(&[(9, 0)]), delta(&[(9, 8)])],
        vec![delta(&[(9, 8)]), delta(&[]), delta(&[(9, 8)])],
    ] {
        assert_eq!(apply(&updates), Err(Error::Baseline));
    }
}

fn fields(causer: u32) -> [FieldRecord; 2] {
    let (raw, bit_count) = array(&[(9, causer)]);
    let row = FieldRecord {
        packet_id: 0,
        time_ms: 10,
        channel_index: 7,
        actor_net_guid: 4,
        object_net_guid: Some(6),
        group_path: PATH.into(),
        handle: 2,
        field_name: Some("ActiveBlinds".into()),
        compatible_checksum: Some(3_853_965_310),
        bit_count,
        raw_bits: Some(raw.into()),
        value: FieldValue::None,
    };
    let longest = FieldRecord {
        handle: 13,
        field_name: Some(LONGEST.into()),
        compatible_checksum: Some(3_668_710_569),
        bit_count: 32,
        raw_bits: Some(1.1f32.to_le_bytes().to_vec().into()),
        value: FieldValue::F64(f64::from(1.1f32)),
        ..row.clone()
    };
    [row, longest]
}

fn consume(
    rows: &[FieldRecord],
    checkpoint: bool,
    send: impl FnMut(ReplayRecords<'_>) -> Result<(), Error>,
) -> Result<wire::Counts, Error> {
    let actor = classes::Agent::Breach.classes().next().unwrap().path;
    consume_as(rows, checkpoint, BRANCH, actor, "BlindConfig", send)
}

fn consume_as(
    rows: &[FieldRecord],
    checkpoint: bool,
    branch: &str,
    actor: &str,
    config: &str,
    mut send: impl FnMut(ReplayRecords<'_>) -> Result<(), Error>,
) -> Result<wire::Counts, Error> {
    let mut cache = NetGuidCache::new();
    let mut declarations = vec![
        (2, "ActiveBlinds", 3_853_965_310),
        (13, LONGEST, 3_668_710_569),
    ];
    declarations.extend(
        crate::groups::blind_members(branch == BRANCH)
            .into_iter()
            .enumerate()
            .map(|(i, (s, c))| (i as u32 + 3, s, c)),
    );
    group_sized(&mut cache, 1, PATH, 15, declarations);
    cache
        .set_net_guid_path(6, "BlindManagerComponent", Some(NetworkGuid(4)))
        .unwrap();
    cache.set_net_guid_path(129, config, None).unwrap();
    let routes = options().wire_routes;
    let mut capture = Capture::new(branch, routes);
    if checkpoint {
        capture.set_checkpoint();
    }
    let mut actors = vec![ActorRecord {
        event: "open",
        actor_net_guid: 4,
        channel_index: 7,
        class_path: Some("Target".into()),
        ..Default::default()
    }];
    if !checkpoint {
        actors.push(ActorRecord {
            event: "open",
            actor_net_guid: 8,
            channel_index: 9,
            class_path: Some(actor.into()),
            ..Default::default()
        });
    }
    for packet in rows.chunk_by(|a, b| a.packet_id == b.packet_id) {
        capture.clear_packet();
        capture.block(&cache, packet);
        send(ReplayRecords {
            schema: PacketSchema(&cache),
            actors: &actors,
            fields: packet,
            wire_routes: routes,
            wire_values: Some(&capture.rows),
            ..batch(&[], &[])
        })?;
        actors.clear();
    }
    Ok(capture.counts)
}

#[test]
fn guide_refresh_needs_both_ids_the_previous_tick_config_class_and_duration() {
    let run = |bad: &str| -> Result<History, Error> {
        let branch = if bad == "branch" {
            "++Ares-Core+release-13.10"
        } else {
            "++Ares-Core+release-13.11"
        };
        let actor = classes::Agent::Guide
            .classes()
            .find(|c| {
                c.ability.unwrap().slot == classes::Slot::Ability2
                    && (c.category == classes::Category::Effect) != (bad == "actor")
            })
            .unwrap()
            .path;
        let config = if bad == "config" {
            "Other"
        } else {
            "BlindConfig_Guide_E_Flash_C"
        };
        let [mut first, _] = fields(8);
        let mut w = BitWriter::new();
        w.int_packed(1);
        slot(&mut w, 0, 9, if bad == "clear" { 0 } else { 8 }, false);
        let (raw, n) = w.int_packed(0).finish();
        first.bit_count = n;
        first.raw_bits = Some(raw.into());
        let [mut next, mut longest] = fields(8);
        for row in [&mut next, &mut longest] {
            row.packet_id = 1;
            row.time_ms = 1104;
        }
        let tick = match bad {
            "early" => 139.,
            "late" => 141.,
            _ => 140.,
        };
        let duration: f32 = if bad == "shorter" { 1. } else { 1.5 };
        let mut w = BitWriter::new();
        w.int_packed(1)
            .int_packed(1)
            .int_packed(4)
            .int_packed(32)
            .u32(if bad == "id" { 9 } else { 10 })
            .int_packed(5)
            .int_packed(64)
            .bits(if bad == "effect" { 109 } else { 110 }, 64)
            .int_packed(9)
            .int_packed(32)
            .f32(duration)
            .int_packed(10)
            .int_packed(32)
            .f32(4. + tick / 128.);
        if bad == "explicit" {
            w.int_packed(12).int_packed(8).int_packed(8);
        }
        let (raw, n) = w.int_packed(0).int_packed(0).finish();
        next.bit_count = n;
        next.raw_bits = Some(raw.into());
        longest.raw_bits = Some(duration.to_le_bytes().to_vec().into());
        longest.value = FieldValue::F64(duration.into());
        let rows = [first, next, longest];
        let mut p = Population::default();
        p.stream.branch = Some(branch.into());
        let end = if bad == "no duration" { 2 } else { 3 };
        let counts = consume_as(&rows[..end], false, branch, actor, config, |b| {
            p.records(b, false)
        })?;
        p.finish(Some(&counts))
    };
    let h = run("").unwrap();
    let [a, b] = h.lifetimes() else { panic!() };
    assert_eq!(a.end, Some(b.first));
    assert_eq!(b.inherited_from, Some(0));
    assert_eq!(b.values.initial_duration, 1.5);
    assert_eq!(
        (
            b.values.causing_actor_net_guid,
            b.values.blind_config_net_guid
        ),
        (8, 129)
    );
    assert_eq!(h.updates()[1].reported_longest, Some(1.5));
    for bad in [
        "branch", "actor", "config", "clear", "early", "late", "shorter", "id", "effect",
        "explicit",
    ] {
        assert_eq!(run(bad), Err(Error::Baseline), "{bad}");
    }
    assert_eq!(run("no duration"), Err(Error::Duration));
}

fn main_history(rows: &[FieldRecord]) -> Result<History, Error> {
    let mut summary = sample("12.04", &[]);
    let mut b = Builder::default();
    b.observe(&ReplayEvent::Metadata(&summary.metadata))?;
    summary.wire_counts = Some(consume(rows, false, |r| {
        b.observe(&ReplayEvent::Records(r))
    })?);
    summary.actor_rows = 2;
    summary.field_rows = rows.len() as u64;
    summary.packets = 1;
    b.finish(&summary)
}

#[test]
fn typed_duration_projection_requires_exact_adjacent_source_and_raw_value() {
    assert_eq!(
        main_history(&fields(8)[..1]).unwrap().updates()[0].reported_longest,
        None
    );
    for bad in 0..6 {
        let mut rows = fields(8);
        match bad {
            0 => rows[1].value = FieldValue::F64(1.1),
            1 => rows[1].raw_bits = None,
            2 => rows[1].time_ms += 1,
            3 => rows[1].object_net_guid = Some(12),
            4 => rows[1].compatible_checksum = None,
            _ => rows.swap(0, 1),
        }
        assert_eq!(main_history(&rows), Err(Error::Duration));
    }
}

pub(crate) fn open_history() -> History {
    main_history(&fields(8)).unwrap()
}

#[test]
fn snapshot_comparison_preserves_cleared_causer_and_excludes_removal_time() {
    let mut h = open_history();
    assert_eq!(h.updates()[0].reported_longest, Some(1.1));
    assert_eq!(
        h.lifetimes()[0].causing_class,
        classes::Agent::Breach.classes().next()
    );
    let mut summary = empty_snapshot(2);
    summary.actor_rows = 1;
    summary.field_rows = 2;
    summary.packets = 1;
    summary.frame_times = None;
    let mut cp = SnapshotBuilder::new(BRANCH, 2).unwrap();
    summary.wire_counts =
        Some(consume(&fields(0), true, |r| cp.observe(&summary.metadata, r)).unwrap());
    let saved = cp.finish(&summary).unwrap();
    assert_eq!(saved.updates()[0].position.field_row_ordinal, 0);
    let e = saved.entries()[0];
    assert_eq!(e.causing_class, None);
    assert_eq!(e.values.causing_actor_net_guid, 0);
    let m = h.compare(&saved, 0).unwrap();
    assert!(m.causer_cleared);
    assert_eq!(m.main.values.causing_actor_net_guid, 8);
    assert_eq!(h.compare(&saved, 1), None);
    h.lifetimes[0].end = Some(position(1));
    assert_eq!(h.compare(&saved, 0), None);

    let mut mixed = SnapshotBuilder::new(BRANCH, 3).unwrap();
    assert_eq!(
        mixed.observe(&summary.metadata, batch(&[], &[])),
        Err(Error::Incomplete)
    );
    assert_eq!(mixed.finish(&summary), Err(Error::Incomplete));
}

#[test]
fn snapshot_distinguishes_current_causer_from_original_through_same_time_moves() {
    let mut main = History::default();
    let mut component = Component::default();
    for (i, (ms, items)) in [
        (10, &[(8, 2), (9, 8)][..]),
        (20, &[(9, 8)]),
        (20, &[(9, 0)]),
        (30, &[(9, 0)]),
        (40, &[]),
    ]
    .into_iter()
    .enumerate()
    {
        let mut at = position(i as u32 + 1);
        at.source.time_ms = ms;
        component
            .apply(&mut main, at, &delta(items), false)
            .unwrap();
    }
    let entry = main.lifetimes()[1];
    assert_eq!(entry.causer_clear, Some(main.updates()[2].position));
    assert_eq!(entry.values_at(9), None);
    assert_eq!(entry.values_at(19).unwrap().causing_actor_net_guid, 8);
    assert_eq!(entry.values_at(20).unwrap().causing_actor_net_guid, 0);
    assert_eq!(entry.values_at(40), None);
    for time in [10, 19, 20, 30, 40] {
        for actor in [8, 0] {
            let mut cp = SnapshotBuilder::new(BRANCH, 2).unwrap();
            let mut summary = empty_snapshot(2);
            summary.actor_rows = 1;
            summary.field_rows = 2;
            summary.packets = 1;
            summary.frame_times = Some(crate::FrameTimeRange::at(time));
            let mut rows = fields(actor);
            for row in &mut rows {
                row.time_ms = time;
            }
            summary.wire_counts =
                Some(consume(&rows, true, |r| cp.observe(&summary.metadata, r)).unwrap());
            let snapshot = cp.finish(&summary).unwrap();
            let comparison = main.compare(&snapshot, 0);
            if time == 40 {
                assert_eq!(comparison, None);
            } else {
                let c = comparison.unwrap();
                assert_eq!(c.causer_cleared, actor == 0);
                assert_eq!(c.current_agrees, (actor == 0) == (time >= 20));
            }
        }
    }
}

#[test]
fn row_cut_does_not_apply_a_future_deletion_or_clear() {
    let h = apply(&[delta(&[(9, 8)]), delta(&[(9, 0)]), delta(&[])]).unwrap();
    let entry = &h.lifetimes()[0];
    let id = entry.first.source.actor_net_guid;
    assert_eq!(h.for_recipient(id).count(), 1);
    assert_eq!(h.for_recipient(id + 2).count(), 0);
    assert_eq!(
        entry
            .values_at_row(position(1).field_row_ordinal)
            .unwrap()
            .causing_actor_net_guid,
        8
    );
    assert_eq!(
        entry
            .values_at_row(position(2).field_row_ordinal)
            .unwrap()
            .causing_actor_net_guid,
        0
    );
    assert!(entry.values_at_row(position(3).field_row_ordinal).is_none());
    assert_eq!(h.departures().collect::<Vec<_>>(), [(0, position(3))]);
}

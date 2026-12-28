use super::*;
use crate::gameplay::tests::{
    batch, checkpoint, count_wire, declaration, observed_replay, packet, refused,
};
use crate::wire::{GameplayEffectDelta, GameplayEffectSource::*, Observation, Routes};
use crate::{CheckpointEvent, FieldValue, NetGuidRecord};
use vrf_decode::gameplay_effects::{Window, decode};
use vrf_schema::NetGuidCache;
use vrf_testkit::{
    BitWrite,
    gameplay_effects::{body, fields},
};

fn delta(base: i32, key: i32, changes: &[(i32, u32, f32)], deletes: &[i32]) -> GameplayEffectDelta {
    let (raw, bits) = body(&fields()).finish();
    let mut result = decode(&raw, bits, Window::Body).unwrap();
    let template = result.changed_items.pop().unwrap();
    result.header.base_replication_key = base;
    result.header.array_replication_key = key;
    result.header.num_changed = changes.len() as u32;
    result.header.num_deletes = deletes.len() as u32;
    result.deleted_replication_ids = deletes.to_vec();
    result.changed_items = changes
        .iter()
        .map(|&(id, def, start)| {
            let mut item = template.clone();
            item.replication_id = id;
            item.definition_net_guid = def;
            item.start_server_world_time = start;
            item
        })
        .collect();
    result
}

struct Fixture {
    cache: NetGuidCache,
    replay: ReplaySummary,
    builder: Builder,
}

impl Fixture {
    fn new() -> Self {
        Self::using(Builder::default())
    }

    fn using(mut builder: Builder) -> Self {
        let mut replay = observed_replay(Builder::WIRE_ROUTES, |event| builder.observe(&event));
        let mut cache = NetGuidCache::new();
        for (net_guid, name) in [(301, "A"), (303, "B")] {
            cache.set_net_guid_path(net_guid, name, None).unwrap();
            replay.net_guids.push(NetGuidRecord {
                net_guid,
                path: name.into(),
                outer_net_guid: None,
            });
        }
        Self {
            cache,
            replay,
            builder,
        }
    }

    fn write(
        &mut self,
        owner: (u32, u32),
        source: GameplayEffectSource,
        delta: Result<GameplayEffectDelta, wire::Error>,
    ) {
        let (actor, object) = owner;
        let mut row = declaration(self.replay.packets, actor, object);
        row.object_net_guid = Some(object);
        row.group_path = if source == Chained {
            "/Script/ShooterGame.AresAbilitySystemComponent"
        } else {
            "AbilitiesAndBuffsComponent"
        }
        .into();
        row.field_name = Some(
            if source == Chained {
                "__vrfkit_chained_cnc_h1__"
            } else {
                "_cnc_h1"
            }
            .into(),
        );
        row.handle = 1;
        row.value = FieldValue::None;
        row.compatible_checksum = None;
        row.time_ms = 5000;
        let value = delta.map(|d| Value::GameplayEffects {
            source,
            delta: Box::new(d),
        });
        let mut fields = vec![declaration(self.replay.packets, 6, 8), row];
        if value.is_err() {
            fields.push(fields[1].clone());
        }
        let obs = Observation {
            fields: 1..fields.len(),
            route: Route::GameplayEffects,
            value,
        };
        let mut records = packet(&self.cache, &[], &fields);
        records.wire_values = Some(std::slice::from_ref(&obs));
        records.wire_routes = Routes::ALL;
        self.builder
            .observe(&ReplayEvent::Records(records))
            .unwrap();
        count_wire(&mut self.replay, &fields, &obs);
        self.replay.field_rows += fields.len() as u64;
        self.replay.packets += 1;
    }

    fn finish(self) -> Result<History, Error> {
        self.builder.finish(&self.replay)
    }
}

#[test]
fn repeat_refresh_and_explicit_deletion_follow_one_id_across_sources() {
    let mut f = Fixture::new();
    let owner = (2, 4);
    f.write(
        owner,
        AbilitiesAndBuffs,
        Ok(delta(0, -1, &[(-5, 301, -0.0)], &[])),
    );
    f.write(owner, Chained, Ok(delta(-1, 2, &[(-5, 301, 0.0)], &[])));
    let mut last = delta(2, 4, &[(-5, 301, 5.0)], &[]);
    last.changed_items[0].duration = -1.0;
    last.changed_items[0].stack_count = 7;
    f.write(owner, Chained, Ok(last));
    f.write(owner, AbilitiesAndBuffs, Ok(delta(4, 5, &[], &[-5])));
    f.write(owner, Chained, Ok(delta(5, 6, &[(-5, 303, 10.0)], &[])));
    let h = f.finish().unwrap();
    let [a, b] = h.lifetimes() else { panic!() };
    assert_eq!(
        (a.definition_net_guid, a.definition_path.as_ref()),
        (301, "A")
    );
    assert_eq!(
        (a.first.row_ordinal, a.last.row_ordinal, a.last.source),
        (1, 5, Chained)
    );
    assert_eq!(
        (a.observations, a.start_time_changes, a.last_stack_count),
        (3, 1, 7)
    );
    assert_eq!(
        (a.last_duration, a.last_start_server_world_time),
        (-1.0, 5.0)
    );
    let End::Deleted(end) = a.end else { panic!() };
    assert_eq!(
        (end.row_ordinal, end.packet_id, end.source),
        (7, 3, AbilitiesAndBuffs)
    );
    assert_eq!(
        (b.definition_path.as_ref(), b.first.row_ordinal, b.end),
        ("B", 9, End::StreamEnd)
    );
    let c = h.coverage;
    assert_eq!(
        (
            c.first_observations,
            c.repeated_updates,
            c.start_time_changes
        ),
        (2, 2, 1)
    );
    assert_eq!(
        (
            c.changed_items,
            c.deleted_items,
            c.modified_attributes,
            c.evaluated_magnitudes
        ),
        (4, 1, 4, 8)
    );
    assert_eq!(
        (
            c.deleted_histories,
            c.open_at_stream_end,
            c.interrupted_histories
        ),
        (1, 1, 0)
    );
    assert_eq!(
        (
            c.wire.observed,
            c.wire.decoded,
            c.wire.elements,
            c.wire.leaves
        ),
        (5, 5, 5, 61)
    );
}

#[test]
fn a_key_gap_interrupts_before_deletions_and_conflict_only_closes_the_reused_id() {
    let mut f = Fixture::new();
    let owner = (2, 4);
    let pair = &[(8, 301, 0.0), (1, 301, 0.0)];
    f.write(owner, Chained, Ok(delta(0, 2, pair, &[])));
    f.write(owner, Chained, Ok(delta(2, 3, &[(8, 303, 0.0)], &[])));
    f.write(owner, Chained, Ok(delta(4, 5, &[(8, 303, 0.0)], &[1, 6])));
    let h = f.finish().unwrap();
    let [a, b, c, d] = h.lifetimes() else {
        panic!()
    };
    assert_eq!((a.replication_id, b.replication_id), (8, 1));
    assert_eq!(a.end, End::DefinitionConflict(c.first));
    assert_eq!(b.end, End::KeyGap(d.first));
    assert_eq!(c.end, b.end);
    assert_eq!(d.end, End::StreamEnd);
    let c = h.coverage;
    assert_eq!(
        (c.key_gaps, c.orphan_deletions, c.definition_conflicts),
        (1, 2, 1)
    );
    assert_eq!(
        (
            c.interrupted_histories,
            c.deleted_histories,
            c.open_at_stream_end
        ),
        (3, 0, 1)
    );
}

#[test]
fn refusal_only_invalidates_the_affected_component_and_resets_its_base() {
    let mut f = Fixture::new();
    let change = &[(8, 301, 0.0)];
    for owner in [(2, 4), (2, 6), (10, 4)] {
        f.write(owner, Chained, Ok(delta(0, 1, change, &[])));
    }
    f.write((2, 4), Chained, Err(wire::Error::Declaration));
    f.write((2, 4), Chained, Ok(delta(0, 2, &[], &[8])));
    f.write((2, 6), Chained, Ok(delta(1, 2, &[], &[8])));
    f.write((10, 4), Chained, Ok(delta(1, 2, change, &[])));
    let h = f.finish().unwrap();
    let [a, b, c] = h.lifetimes() else { panic!() };
    assert_eq!(a.end, End::RejectedWindow(0));
    assert!(matches!(b.end,End::Deleted(pos) if pos.row_ordinal==12));
    assert_eq!((c.end, c.observations), (End::StreamEnd, 2));
    let [r] = h.refusals() else { panic!() };
    assert_eq!(r.fields, 7..9);
    assert_eq!(r.source.object_net_guid, Some(4));
    assert_eq!(r.error, wire::Error::Declaration);
    let c = h.coverage;
    assert_eq!(
        (c.key_gaps, c.orphan_deletions, c.interrupted_histories),
        (0, 1, 1)
    );
    assert_eq!(
        (c.wire.observed, c.wire.decoded, c.wire.declaration_refusals),
        (7, 6, 1)
    );
}

#[test]
fn checkpoint_batches_do_not_vote_and_empty_streams_have_explicit_zeroes() {
    let mut f = Fixture::new();
    let checkpoint = checkpoint();
    let mut records = batch(&[], &[]);
    let rows = [declaration(0, 2, 4)];
    records.fields = &rows;
    f.builder
        .observe(&ReplayEvent::Checkpoint(CheckpointEvent::Records {
            checkpoint: &checkpoint,
            records,
            blocks: &[],
        }))
        .unwrap();
    assert_eq!(f.finish().unwrap(), History::default());
}

#[test]
fn a_conflicting_definition_cannot_hide_behind_a_matching_registry_entry() {
    let mut f = Fixture::new();
    f.write((2, 4), Chained, Ok(delta(0, 3, &[(8, 301, 1.0)], &[])));
    let mut conflict = f.replay.net_guids[0].clone();
    conflict.path = "Other".into();
    f.replay.net_guids.insert(0, conflict);
    assert_eq!(f.finish(), Err(Error::Definition));
}

#[test]
fn missing_observations_incomplete_summaries_and_definition_rebindings_are_refused() {
    for mutation in 0..8 {
        let mut f = Fixture::new();
        f.write((2, 4), Chained, Ok(delta(0, 3, &[(8, 301, 1.0)], &[])));
        let expected = match mutation {
            0 => {
                f.replay.net_guids.clear();
                Error::Definition
            }
            1 => {
                f.replay.net_guids[0].path = "Changed".into();
                Error::Definition
            }
            2 => {
                f.replay.field_rows += 1;
                Error::Incomplete
            }
            3 => {
                f.replay.metadata.header.replay_version.branch.clear();
                Error::Incomplete
            }
            4 => {
                f.replay
                    .wire_counts
                    .as_mut()
                    .unwrap()
                    .get_mut(Route::GameplayEffects)
                    .leaves += 1;
                Error::Incomplete
            }
            5 => {
                f.replay.actor_rows += 1;
                Error::Incomplete
            }
            6 => {
                f.replay.packets = 0;
                Error::Incomplete
            }
            _ => {
                f.replay.wire_counts.as_mut().unwrap().routes = Routes::NONE;
                Error::MissingWire
            }
        };
        assert_eq!(f.finish(), Err(expected));
    }
}

#[test]
fn callback_errors_are_sticky_including_missing_routes_and_malformed_ranges() {
    for mutation in 0..7 {
        let mut f = Fixture::new();
        let mut records = batch(&[], &[]);
        let rows = [declaration(0, 2, 4)];
        let mut windows = vec![Observation {
            route: Route::GameplayEffects,
            fields: 0..1,
            value: Err(wire::Error::Declaration),
        }];
        let mut supplied = true;
        records.fields = &rows;
        records.wire_routes = Routes::ALL;
        let expected = match mutation {
            0 => {
                records.wire_routes = Routes::NONE;
                Error::MissingWire
            }
            1 => {
                supplied = false;
                Error::MissingWire
            }
            2 => {
                windows[0].fields = 0..0;
                Error::Incomplete
            }
            3 => {
                windows[0].fields = 0..2;
                Error::Incomplete
            }
            4 => {
                windows.push(windows[0].clone());
                Error::Incomplete
            }
            5 => {
                windows[0].value = Ok(Value::BombBeep(None));
                Error::Incomplete
            }
            _ => {
                f.write((2, 4), Chained, Ok(delta(0, 1, &[], &[])));
                Error::Incomplete
            }
        };
        records.wire_values = supplied.then_some(&windows);
        refused(
            |event| f.builder.observe(event),
            records,
            &f.replay,
            expected,
        );
        assert_eq!(f.finish(), Err(expected));
    }
}

#[test]
fn a_mixed_packet_batch_is_refused_even_without_wire_matches() {
    let mut f = Fixture::new();
    let records = ReplayRecords {
        fields: &[declaration(0, 2, 4), declaration(1, 2, 6)],
        wire_routes: Routes::ALL,
        wire_values: Some(&[]),
        ..batch(&[], &[])
    };
    assert_eq!(
        f.builder.observe(&ReplayEvent::Records(records)),
        Err(Error::Incomplete)
    );
    assert_eq!(f.finish(), Err(Error::Incomplete));
}

#[test]
fn context_changes_keep_generation_and_do_not_manufacture_deletions() {
    let mut f = Fixture::using(Builder::with_changes());
    let owner = (2, 4);
    for (i, def, causer) in [(0, 301, Some(6)), (1, 301, Some(0)), (2, 303, None)] {
        let mut update = delta(i, i + 1, &[(9, def, 4.)], &[]);
        update.changed_items[0].context.causer_net_guid = causer;
        f.write(owner, Chained, Ok(update));
    }
    f.write(owner, Chained, Ok(delta(3, 4, &[], &[9])));
    let h = f.finish().unwrap();
    let changes = h.changes().unwrap();
    assert_eq!(
        changes
            .iter()
            .map(|r| (r.lifetime, r.context.causer_net_guid))
            .collect::<Vec<_>>(),
        [(0, Some(6)), (0, Some(0)), (1, None)]
    );
    assert_eq!(h.for_recipient(2).count(), 2);
    assert_eq!(h.for_recipient(4).count(), 0);
    assert_eq!(
        h.deletions()
            .map(|(i, p)| (i, p.row_ordinal))
            .collect::<Vec<_>>(),
        [(1, 7)]
    );
    assert!(Fixture::new().finish().unwrap().changes().is_none());
}

#[test]
fn latest_before_requires_selected_changes_and_strict_physical_order() {
    let empty = Fixture::new().finish().unwrap();
    assert!(empty.latest_before(2, 10).is_none());
    let mut f = Fixture::using(Builder::with_changes());
    f.write(
        (2, 4),
        Chained,
        Ok(delta(0, 1, &[(8, 301, 0.), (9, 303, 0.)], &[])),
    );
    f.write((2, 4), Chained, Ok(delta(1, 2, &[(8, 301, 1.)], &[])));
    f.write((2, 4), Chained, Ok(delta(2, 3, &[], &[8])));
    let h = f.finish().unwrap();
    let ids = |who, row| {
        h.latest_before(who, row)
            .unwrap()
            .map(|(i, _)| i)
            .collect::<Vec<_>>()
    };
    assert!(ids(2, 1).is_empty());
    assert_eq!(ids(2, 3), [1, 0]);
    assert_eq!(ids(2, 4), [2, 1]);
    assert_eq!(ids(2, 5), [2, 1]);
    assert_eq!(ids(2, 6), [1]);
    assert!(ids(4, 6).is_empty());
}

#[test]
fn all_three_interruption_kinds_cut_off_prior_changes_without_a_delete() {
    let mut f = Fixture::using(Builder::with_changes());
    let key = (2, 4);
    f.write(key, Chained, Ok(delta(0, 1, &[(8, 301, 0.)], &[])));
    f.write(key, Chained, Ok(delta(1, 2, &[(8, 303, 0.)], &[])));
    f.write(key, Chained, Ok(delta(0, 3, &[(8, 303, 0.)], &[])));
    f.write(key, Chained, Err(wire::Error::Declaration));
    f.write(key, Chained, Ok(delta(0, 4, &[(8, 303, 0.)], &[])));
    let h = f.finish().unwrap();
    let generations = |row| {
        h.latest_before(2, row)
            .unwrap()
            .map(|(_, v)| v.lifetime)
            .collect::<Vec<_>>()
    };
    assert_eq!(generations(3), [0]);
    assert_eq!(generations(5), [1]);
    assert_eq!(generations(7), [2]);
    assert!(generations(8).is_empty());
    assert_eq!(generations(11), [3]);
    assert_eq!(h.deletions().count(), 0);
}

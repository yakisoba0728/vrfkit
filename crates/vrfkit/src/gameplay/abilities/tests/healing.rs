use super::*;

pub(super) const ITEM: u32 = 200;

impl Fixture {
    pub(super) fn bound() -> Self {
        let mut f = Self::new();
        f.actors[2] = actor(ITEM, ABILITY);
        f.fields.extend([
            field(2, HERO, OWNER, 6),
            field(12, STATE, OWNER, 6),
            field(ITEM, ABILITY, OWNER, 2),
            field(ITEM, ABILITY, INSTIGATOR, 2),
            FieldRecord {
                object_net_guid: Some(10),
                ..field(2, ARES_INVENTORY, SLOT, 18)
            },
        ]);
        for row in &mut f.fields {
            row.time_ms = 400;
        }
        f
    }

    pub(super) fn single(&mut self, item: u32) {
        self.fields.push(FieldRecord {
            object_net_guid: Some(18),
            time_ms: 420,
            ..field(2, SINGLE, (0, "Contents", 914122246), item)
        });
    }

    pub(super) fn observation(&mut self, route: Route, row: FieldRecord, value: Value) -> u64 {
        let start = self.fields.len();
        self.fields.push(row);
        self.calls.push(Observation {
            fields: start..start + 1,
            route,
            value: Ok(value),
        });
        start as u64
    }

    fn multi(&mut self, capacity: u32, items: &[(u32, u32)]) -> u64 {
        let bits = array(
            capacity,
            items.iter().map(|&(i, item)| (i, vec![(2, guid(item))])),
        );
        let (raw, n) = bits.finish();
        let delta = vrf_decode::replicated::multi_contents(&raw, n).unwrap();
        let row = FieldRecord {
            object_net_guid: Some(18),
            time_ms: 420,
            bit_count: n,
            value: FieldValue::None,
            raw_bits: Some(raw.into()),
            ..field(2, MULTI, MULTIPLE, 0)
        };
        self.observation(Route::MultiContents, row, Value::MultiContents(delta))
    }

    fn heal(&mut self, time_ms: u32, n: f32) -> u64 {
        let value = wire::health::Call {
            rpc_bits: 40,
            parameter_bits: 32,
            parameter_count: 1,
            update: health::Update::Heal(wire::health::Heal {
                event_instigator: Some(6),
                event_instigator_pawn: Some(2),
                heal_causer: Some(ITEM),
                heal_taken: n,
                placed_actor: None,
                change: health::Change {
                    component_net_guid: 14,
                    life_result: n,
                    delta_life: n,
                    alive_after_change: true,
                },
            }),
        };
        let row = FieldRecord {
            time_ms,
            object_net_guid: Some(16),
            bit_count: 32,
            raw_bits: Some(n.to_le_bytes().as_slice().into()),
            value: FieldValue::F64(f64::from(n)),
            ..field(
                2,
                "Damage",
                (6, "MulticastNotifyHeal.HealTaken", 1894010429),
                0,
            )
        };
        self.observation(Route::Heal, row, Value::Health(value))
    }
}

fn result(h: &History, index: usize) -> &Prefix {
    h.changes[index].targets[0].healing.as_ref().unwrap()
}

#[test]
fn match_only_consecutive_prior_calls_keep_future_controls_and_sparse_item_evidence() {
    let mut f = Fixture::bound();
    let item = f.multi(2, &[(0, 202), (1, ITEM)]);
    let latest = f.multi(2, &[(0, 204)]);
    f.heal(900, 1.);
    f.heal(980, 2.);
    f.add(array(1, [(0, cast(1.))]));
    f.add(target(3.));
    f.multi(2, &[(0, 204), (1, 206)]);
    f.heal(1040, 7.);
    let h = f.collect().unwrap();
    assert_eq!(
        (
            h.coverage.inventory_rows,
            h.coverage.bound_heals,
            h.coverage.matched_heals
        ),
        (4, 2, 2)
    );
    let slot = h.heals[0].inventory.unwrap();
    assert_eq!(
        (slot.slot, slot.item_index, slot.item_net_guid),
        (4, 1, ITEM)
    );
    assert_eq!(
        (
            slot.slot_row_ordinal,
            slot.contents_update_ordinal,
            slot.contents_row_ordinal
        ),
        (7, latest, item)
    );
    assert_eq!(h.heals[1].inventory, Some(slot));
    assert_eq!(h.heals[2].binding, Binding::NoInventory);
    let Prefix::Unique(a) = result(&h, 0) else {
        panic!()
    };
    assert_eq!(a.calls, [0]);
    assert_eq!((a.lag_ms, a.first_minus_observation_ms), (100, -100));
    assert_eq!((a.one_fewer, a.one_more), (0., Some(3.)));
    assert_eq!(
        a.comparison,
        Comparison {
            from_zero: true,
            equal_prefixes: 1,
            all_preceding: Some(3.),
            minus_100_ms: Some(1.),
            plus_100_ms: Some(3.)
        }
    );
    let Prefix::Unique(b) = result(&h, 1) else {
        panic!()
    };
    assert_eq!(b.calls, [1]);
    assert!(!b.comparison.from_zero);
    assert_eq!((b.one_fewer, b.one_more), (1., None));
    assert_eq!(
        h.heals[1].counter,
        Some(Counter {
            change: 1,
            target: 0
        })
    );
    assert_eq!(h.heals[2].counter, None);
}

#[test]
fn later_calls_are_controls_only_even_in_the_same_packet() {
    let mut f = Fixture::bound();
    f.single(ITEM);
    f.heal(901, 1.);
    f.add(array(1, [(0, cast(3.))]));
    f.heal(1000, 2.);
    f.add(one(13, one(17, amount(1.))));
    f.add(target(6.));
    let h = f.collect().unwrap();
    let Prefix::Unresolved(Reason::NoEqualSum, Some(a)) = result(&h, 0) else {
        panic!()
    };
    assert_eq!(
        (a.minus_100_ms, a.all_preceding, a.plus_100_ms),
        (Some(0.), Some(1.), Some(3.))
    );
    assert_eq!(result(&h, 1), &Prefix::Unchanged);
    assert_eq!(h.coverage.unchanged_targets, 1);
    let (call, links) = h.heal_evidence(1).unwrap();
    assert_eq!(links, &h.health().links()[h.heals()[1].link]);
    assert_eq!(call.source.time_ms, 1000);
    assert!(h.heal_evidence(2).is_none());
    assert!(matches!(
        result(&h, 2),
        Prefix::Unresolved(Reason::PriorUnresolved, Some(_))
    ));
    assert_eq!(h.coverage.bound_heals, 2);
    assert!(h.heals.iter().all(|v| v.counter.is_none()));
}

#[test]
fn float32_ties_do_not_consume_either_candidate() {
    let mut f = Fixture::bound();
    f.single(ITEM);
    f.heal(920, 16777216.);
    f.heal(940, 1.);
    f.add(array(1, [(0, cast(16777216.))]));
    let h = f.collect().unwrap();
    let Prefix::Unresolved(Reason::AmbiguousSum, Some(a)) = result(&h, 0) else {
        panic!()
    };
    assert_eq!(a.equal_prefixes, 2);
    assert_eq!(h.coverage.matched_heals, 0);
}

#[test]
fn the_latest_binding_must_be_unique_earlier_and_owned_by_this_character() {
    for variant in 0..7 {
        let mut f = Fixture::bound();
        f.single(ITEM);
        let expected = match variant {
            0 => {
                f.single(202);
                Binding::NoInventory
            }
            1 => {
                f.fields.push(FieldRecord {
                    object_net_guid: Some(10),
                    time_ms: 410,
                    ..field(2, ARES_INVENTORY, (7, "ItemSlots", 2408533797), 18)
                });
                Binding::NoInventory
            }
            2 => {
                f.fields.last_mut().unwrap().time_ms = 1001;
                Binding::NoInventory
            }
            3 => {
                f.events.push(round(1000, 1));
                Binding::NoRound
            }
            4 => {
                f.fields.push(field(12, STATE, OWNER, 20));
                Binding::NoController
            }
            5 => {
                f.fields.push(field(ITEM, ABILITY, OWNER, 20));
                Binding::NoOrigin
            }
            _ => {
                f.fields.push(field(2, HERO, PLAYER, 0));
                Binding::NoSender
            }
        };
        f.heal(1000, 1.);
        let h = f.collect().unwrap();
        assert_eq!(h.heals[0].binding, expected);
        assert_eq!(h.heals[0].round.is_none(), variant == 3);
        assert_eq!(h.coverage.bound_heals, 0);
    }
}

#[test]
fn invalid_contributions_or_out_of_order_writes_invalidate_the_comparison() {
    for (first, second, time) in [
        (1., 1., 890),
        (1., 0., 930),
        (1., -1., 930),
        (f32::MAX, f32::MAX, 930),
    ] {
        let mut f = Fixture::bound();
        f.single(ITEM);
        f.heal(900, first);
        f.heal(time, second);
        f.add(array(1, [(0, cast(1.))]));
        assert_eq!(f.collect(), Err(Error::Counter));
    }
}

#[test]
fn inherited_targets_and_unmeasured_labels_cannot_take_calls() {
    let mut f = Fixture::bound();
    f.single(ITEM);
    f.heal(1000, 2.);
    f.add(array(1, [(0, cast(2.))]));
    f.add(one(13, one(18, one(19, guid(18)))));
    f.add(one(13, one(15, text(window::REPORT, "Other"))));
    let h = f.collect().unwrap();
    assert!(matches!(result(&h, 0), Prefix::Unique(_)));
    assert_eq!(
        result(&h, 1),
        &Prefix::Unresolved(Reason::InheritedValue, None)
    );
    assert!(h.changes[2].targets[0].healing.is_none());
    assert_eq!(h.coverage.healing_targets, 2);
}

#[test]
fn multi_item_payload_and_annotation_must_agree() {
    let mut f = Fixture::bound();
    f.multi(2, &[(0, 202), (1, ITEM)]);
    let Ok(Value::MultiContents(delta)) = &mut f.calls[0].value else {
        panic!()
    };
    delta.writes[1].1 = 204;
    f.heal(960, 1.);
    assert!(matches!(f.collect(), Err(Error::Inventory)));
}

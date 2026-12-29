//! Synthetic calls using the public wire observation boundary.
use super::*;
use crate::{
    ActorRecord, FieldRecord, ReplayRecords,
    gameplay::{
        actors::Actors,
        review,
        scores::example_hit,
        tests::{count_wire, declaration, open, packet, sample},
    },
    wire::{
        Observation, Route, Routes, Value,
        health::{Call, Damage, Point, Update},
    },
};
use vrf_schema::{NetGuidCache, NetworkGuid};

const HERO: &str = "/Game/Characters/Vampire/Vampire_PC.Vampire_PC_C";
const BOLT: &str = super::super::RECON;

fn damage() -> Box<Damage> {
    let mut d = example_hit(2, 80., 1, 0).damage;
    d.damage_causer = 20;
    d.character = 2;
    d.net_timestamp = 0.25;
    d.damage_origin.x = 17.;
    d.life_changes = Some(vec![
        Change {
            component_net_guid: 6,
            life_result: 0.,
            delta_life: -65.,
            alive_after_change: false,
        },
        Change {
            component_net_guid: 8,
            life_result: 0.,
            delta_life: -15.,
            alive_after_change: false,
        },
    ]);
    d
}

fn observation(d: Box<Damage>) -> Observation {
    Observation {
        route: if d.point.is_some() {
            Route::DamagePoint
        } else {
            Route::DamageBase
        },
        fields: 0..1,
        value: Ok(Value::Health(Call {
            rpc_bits: 16,
            parameter_bits: 8,
            parameter_count: 1,
            update: Update::Damage(d),
        })),
    }
}

fn field(id: u32) -> FieldRecord {
    FieldRecord {
        time_ms: 100,
        packet_id: 10,
        actor_net_guid: id,
        channel_index: id,
        object_net_guid: Some(id + 2),
        ..declaration(10, id, 0)
    }
}

fn run(events: &[ActorRecord], row: FieldRecord, obs: Observation, outer: u32) -> History {
    let mut builder = Builder::default();
    let mut actors = Actors::default();
    let mut cache = NetGuidCache::default();
    for (id, name) in [(6, "HealthDamageSection"), (8, "ShieldDamageSection")] {
        cache
            .set_net_guid_path(id, name, Some(NetworkGuid(outer)))
            .unwrap();
    }
    let mut replay = sample("13.11", &[Route::DamageBase, Route::DamagePoint]);
    for packet_id in 0..=12 {
        let current: Vec<_> = events
            .iter()
            .filter(|a| a.packet_id == packet_id)
            .cloned()
            .collect();
        for a in &current {
            actors.observe(a, |_| true);
        }
        let (fields, values) = if packet_id == 10 {
            count_wire(&mut replay, std::slice::from_ref(&row), &obs);
            (std::slice::from_ref(&row), std::slice::from_ref(&obs))
        } else {
            (&[][..], &[][..])
        };
        let batch = ReplayRecords {
            wire_values: Some(values),
            wire_routes: Routes::ALL,
            ..packet(&cache, &current, fields)
        };
        builder.observe(&actors, batch, 44).unwrap();
    }
    builder.finish(&replay, &actors).unwrap()
}

fn read(d: Box<Damage>, outer: u32) -> History {
    run(
        &[open(2, HERO), open(20, BOLT)],
        field(2),
        observation(d),
        outer,
    )
}

#[test]
fn verified_section_decrements_do_not_substitute_for_character_identity() {
    let h = read(damage(), 2);
    assert!(h.layout_supported && h.refused.is_empty());
    let hit = h.character_hits().next().unwrap();
    assert_eq!(hit.delta(), Some(-80.));
    assert!(hit.health_decreased());
    assert_eq!(hit.at.field_row_ordinal, 44);
    assert_eq!(hit.receiver_opening, 0);
    assert_eq!(hit.causer.opening, 1);
    assert_eq!(hit.impact, None);
    assert_eq!(h.for_causer(20).next(), h.for_receiver(2).next());
    assert_eq!(h.projectiles().count(), 1);
    let h = read(damage(), 20);
    assert!(h.hits[0].character_hit());
    assert!(!h.hits[0].health_decreased());
    for case in 0..5 {
        let mut d = damage();
        match case {
            0 => d.damage_taken = 0.,
            1 => d.character = 20,
            2 => d.net_timestamp = 0.,
            3 => d.life_changes = None,
            _ => d.life_changes.as_mut().unwrap()[0].delta_life = 100.,
        }
        let h = read(d, 2);
        assert_eq!(h.character_hits().count(), 0);
        assert_eq!(h.hits[0].delta().is_none(), case == 3);
    }
}

#[test]
fn zero_point_impact_and_nonzero_origin_remain_distinct() {
    let mut d = damage();
    let zero = FVector {
        x: 0.,
        y: 0.,
        z: 0.,
    };
    d.point = Some(Point {
        damaged_component: 0,
        damaged_bone: None,
        wall_penetration: false,
        falloff_multiplier: 1.,
        direction: zero,
        impact_location: zero,
        impact_normal: zero,
        impact_bone_relative_location: zero,
    });
    let h = read(d, 2);
    let hit = h.projectiles().next().unwrap();
    assert_eq!(hit.impact, Some(zero));
    assert_eq!(hit.origin.x, 17.);
}

#[test]
fn late_open_and_prior_close_do_not_enter_live_hits() {
    for (packet, kind) in [
        (9, Timing::Closed),
        (10, Timing::InLifetime),
        (11, Timing::LaterOpen),
    ] {
        let mut events = vec![open(2, HERO)];
        if packet <= 10 {
            events.push(open(20, BOLT));
        }
        events.push(ActorRecord {
            packet_id: packet,
            time_ms: 100,
            event: if packet <= 10 { "close" } else { "open" },
            ..open(20, BOLT)
        });
        let h = run(&events, field(2), observation(damage()), 2);
        assert_eq!(h.hits[0].timing, kind);
        assert_eq!(h.projectiles().count(), usize::from(packet == 10));
        assert_eq!(h.for_receiver(2).count(), h.for_causer(20).count());
        assert_eq!(h.character_hits().count(), h.projectiles().count());
    }
}

#[test]
fn placed_target_requires_current_channel_and_preserves_opening_across_wake() {
    let placed = ActorRecord {
        class_path: None,
        ..open(3, "")
    };
    let events = [
        open(20, BOLT),
        placed.clone(),
        ActorRecord {
            packet_id: 3,
            event: "dormant",
            ..placed.clone()
        },
        ActorRecord {
            packet_id: 4,
            channel_index: 9,
            ..placed
        },
    ];
    let mut target = field(3);
    let h = run(&events, target.clone(), observation(damage()), 2);
    assert_eq!(h.refused[0].reason, Issue::Receiver);
    target.channel_index = 9;
    let h = run(&events, target, observation(damage()), 2);
    assert_eq!(h.hits[0].receiver_opening, 1);
    assert_eq!(h.hits[0].receiver_class, None);
    assert!(!h.hits[0].character_hit());
}

#[test]
fn changed_causer_and_other_wire_errors_stay_explicit() {
    let h = run(
        &[open(2, HERO), open(20, BOLT), open(20, HERO)],
        field(2),
        observation(damage()),
        2,
    );
    assert_eq!(h.refused[0].reason, Issue::CauserConflict);
    let mut obs = observation(damage());
    obs.value = Err(wire::Error::Declaration);
    let h = run(&[open(2, HERO)], field(2), obs, 2);
    assert_eq!(h.refused[0].reason, Issue::Wire(wire::Error::Declaration));
    let mut d = damage();
    d.damage_causer = 2;
    let h = read(d, 2);
    assert_eq!(h.other_causers, 1);
    assert!(h.hits.is_empty() && h.refused.is_empty());
}

#[test]
fn a_missing_damage_route_is_local_and_absent_layout_is_explicit() {
    let selection = review::Selection {
        ability_damage: true,
        spike: true,
        ..Default::default()
    };
    assert_eq!(
        selection.wire_routes(),
        [Route::DamageBase, Route::DamagePoint]
    );
    for routes in [&[Route::DamagePoint][..], &selection.wire_routes()] {
        let replay = sample("12.10", routes);
        let mut b = review::Builder::new(selection);
        b.observe(&crate::ReplayEvent::Metadata(&replay.metadata))
            .unwrap();
        let h = b.finish(&replay).unwrap();
        assert!(h.spike.is_some());
        let result = h.ability_damage.unwrap();
        if routes.len() == 1 {
            assert_eq!(result, Err(Error::MissingWire));
        } else {
            assert!(!result.unwrap().layout_supported);
        }
    }
}

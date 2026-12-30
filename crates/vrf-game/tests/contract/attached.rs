#![forbid(unsafe_code)]

//! Lifetime boundaries for effects, weapon claims and aim targets.
use super::support::*;
use vrf_decode::{
    Observation, Route, Routes, Value,
    wire::{self, GameplayEffectSource},
};
use vrf_engine::{ReplayEvent, ReplayRecords};
use vrf_game::{
    classes::{Agent, Category, Slot},
    effects, targets, weapons,
};
use vrf_records::{ActorRecord, FieldRecord, FieldValue, NetGuidRecord};
use vrf_testkit::{
    BitWrite, gameplay_effects as sample,
    schema::{Group, Guid, Snapshot},
};

#[test]
fn only_the_affected_component_loses_its_baseline() {
    use vrf_decode::gameplay_effects::{Window, decode};
    let registry = schema(&Snapshot {
        guids: vec![Guid::new(301, 0, "ExampleA"), Guid::new(303, 0, "ExampleB")],
        groups: Vec::new(),
    });
    let (raw, bits) = sample::body(&sample::fields()).finish();
    let delta = decode(&raw, bits, Window::Body).unwrap();
    let mut fields = Vec::new();
    let mut obs = Vec::new();
    let path = "/Script/ShooterGame.AresAbilitySystemComponent_ClassNetCache";
    for (i, (object, key)) in [(6, 1), (8, 1), (6, 2), (6, 4), (6, 5), (6, 6), (8, 2)]
        .into_iter()
        .enumerate()
    {
        let mut f = field(2, path, 1, "ActiveGameplayEffects", 0);
        f.compatible_checksum = None;
        f.object_net_guid = Some(object);
        f.raw_bits = Some(raw.clone().into());
        f.bit_count = bits;
        fields.push(f);
        let mut d = delta.clone();
        d.header.base_replication_key = key - 1;
        d.header.array_replication_key = key;
        d.deleted_replication_ids.clear();
        d.header.num_deletes = 0;
        d.changed_items[0].start_server_world_time = key as f32;
        if key == 5 {
            d.changed_items[0].definition_net_guid = 303
        }
        if i == 6 {
            d.header.num_deletes = 1;
            d.deleted_replication_ids
                .push(d.changed_items[0].replication_id);
            d.header.num_changed = 0;
            d.changed_items.clear();
        }
        let value = if key == 6 {
            Err(wire::Error::Declaration)
        } else {
            Ok(Value::GameplayEffects {
                source: GameplayEffectSource::Named,
                delta: Box::new(d),
            })
        };
        obs.push(Observation {
            fields: i..i + 1,
            route: Route::GameplayEffects,
            value,
        });
    }
    let mut builder = effects::Builder::with_changes();
    let routes = builder.requirements().routes();
    let mut r = summary(routes);
    for (net_guid, name) in [(301, "ExampleA"), (303, "ExampleB")] {
        r.net_guids.push(NetGuidRecord {
            net_guid,
            path: name.into(),
            outer_net_guid: None,
        });
    }
    builder
        .observe(&ReplayEvent::Metadata(&r.metadata))
        .unwrap();
    builder
        .observe(&ReplayEvent::Records(ReplayRecords {
            schema: registry.packet_schema(),
            fields: &fields,
            wire_routes: routes,
            wire_values: Some(&obs),
            ..Default::default()
        }))
        .unwrap();
    count(&mut r, &fields, &[], &obs);
    let history = builder.finish(&r).unwrap();
    let stats = history.coverage;
    assert_eq!(
        (
            stats.first_observations,
            stats.repeated_updates,
            stats.start_time_changes
        ),
        (4, 1, 1)
    );
    assert_eq!(
        (
            stats.definition_conflicts,
            stats.key_gaps,
            stats.deleted_histories
        ),
        (1, 1, 1)
    );
    assert_eq!(
        (stats.interrupted_histories, stats.open_at_stream_end),
        (3, 0)
    );
    assert_eq!(history.changes().unwrap().len(), 5);
    assert_eq!(history.refusals()[0].fields, 5..6);
    assert_eq!(history.latest_before(2, 3).unwrap().count(), 2);
    assert_eq!(history.latest_before(2, 6).unwrap().count(), 1);
    assert_eq!(history.latest_before(2, 7).unwrap().count(), 0);
}

fn weapon(ms: u32, pawn: u32) -> Result<weapons::History, weapons::Error> {
    const COMPONENT: &str = "/Script/ShooterGame.AbilitySubequippableComponent";
    let path = |category| {
        Agent::Deadeye
            .classes()
            .find(|c| c.category == category && c.ability.unwrap().slot == Slot::Ultimate)
            .unwrap()
            .path
    };
    let ability = path(Category::Ability);
    let gun = path(Category::AbilityWeapon);
    let roles = |i, name| {
        Group::new(i, name, 14)
            .field(11, "Owner", 1022089157)
            .field(13, "Instigator", 220456479)
    };
    let registry = schema(&Snapshot {
        guids: vec![Guid::new(10, 2, "AbilitySubequippable")],
        groups: vec![
            roles(1, ability),
            roles(2, gun),
            Group::new(3, COMPONENT, 3).field(2, "Subequippable", 3069725431),
        ],
    });
    let mut r = summary(Routes::NONE);
    let mut builder = weapons::Builder::default();
    builder.observe(&ReplayEvent::Metadata(&r.metadata))?;
    let mut packet = |actors: &[ActorRecord], fields: &[FieldRecord]| {
        count(&mut r, fields, actors, &[]);
        builder.observe(&ReplayEvent::Records(ReplayRecords {
            schema: registry.packet_schema(),
            fields,
            actors,
            ..Default::default()
        }))
    };
    let mut item = reference(field(2, COMPONENT, 2, "Subequippable", 3069725431), 204);
    item.object_net_guid = Some(10);
    item.value = FieldValue::None;
    let first = [
        reference(field(2, ability, 11, "Owner", 1022089157), 8),
        reference(field(2, ability, 13, "Instigator", 220456479), 8),
        item,
    ];
    packet(
        &[open(2, ability), open(8, Agent::Deadeye.character_class())],
        &first,
    )?;
    let mut second = [
        reference(field(204, gun, 11, "Owner", 1022089157), 8),
        reference(field(204, gun, 13, "Instigator", 220456479), pawn),
    ];
    for f in &mut second {
        f.time_ms = ms;
        f.packet_id = 1
    }
    let mut weapon = open(204, gun);
    weapon.time_ms = ms;
    weapon.packet_id = 1;
    packet(&[weapon], &second)?;
    builder.finish(&r)
}

#[test]
fn late_weapon_open_must_match_the_millisecond_and_both_roles() {
    let history = weapon(500, 8).unwrap();
    let written = history.latest_at(2, 10, 0).unwrap();
    assert!(written.opened_later());
    assert_eq!(written.weapon.unwrap().owner.weapon_row, 3);
    assert_eq!(history.latest_at(2, 12, 1), None);
    assert_eq!(weapon(501, 8), Err(weapons::Error::Actor));
    assert_eq!(weapon(500, 12), Err(weapons::Error::Participants));
}

fn target(closed: bool, id: u8) -> Result<targets::History, targets::Error> {
    let group = "/Script/InputTooling.AimToolingSkeletalTargetComponent";
    let mut r = summary(Routes::NONE);
    let mut builder = targets::Builder::default();
    builder.observe(&ReplayEvent::Metadata(&r.metadata))?;
    let mut entries = Vec::new();
    for (i, actor) in [2, 4].into_iter().enumerate() {
        let parent = actor + 200;
        let object = actor + 400;
        for (net_guid, path) in [
            (parent, "CollisionCylinder"),
            (object, "PMAimToolingTarget"),
        ] {
            entries.push(NetGuidRecord {
                net_guid,
                path: path.into(),
                outer_net_guid: Some(actor),
            });
        }
        let registry = schema(&Snapshot {
            guids: vec![
                Guid::new(parent, actor, "CollisionCylinder"),
                Guid::new(object, actor, "PMAimToolingTarget"),
            ],
            groups: vec![
                Group::new(1, group, 20)
                    .field(2, "AttachParent", 4168371630)
                    .field(14, "bShouldBeAttached", 78135473)
                    .field(19, "TargetID", 2097128563),
            ],
        });
        let mut flag = field(actor, group, 14, "bShouldBeAttached", 78135473);
        flag.bit_count = 1;
        flag.raw_bits = Some(vec![1].into());
        flag.value = FieldValue::Bool(true);
        let mut code = field(actor, group, 19, "TargetID", 2097128563);
        code.bit_count = 8;
        code.raw_bits = Some(vec![id].into());
        let mut fields = [
            reference(field(actor, group, 2, "AttachParent", 4168371630), parent),
            flag,
            code,
        ];
        for f in &mut fields {
            f.object_net_guid = Some(object);
            f.packet_id = i as u32
        }
        let mut actor = open(actor, Agent::Deadeye.character_class());
        actor.packet_id = i as u32;
        let mut actors = vec![actor.clone()];
        if i == 0 && closed {
            actor.event = "close";
            actors.push(actor)
        }
        count(&mut r, &fields, &actors, &[]);
        builder.observe(&ReplayEvent::Records(ReplayRecords {
            schema: registry.packet_schema(),
            fields: &fields,
            actors: &actors,
            ..Default::default()
        }))?;
    }
    entries.sort_by_key(|e| e.net_guid);
    r.net_guids = entries;
    builder.finish(&r)
}
#[test]
fn reusing_target_bytes_needs_strict_packet_separation() {
    let h = target(true, 0).unwrap();
    assert_eq!(h.reuse_count(), 1);
    assert_eq!(h.at_packet(0, 0).unwrap().source.actor_net_guid, 2);
    assert_eq!(h.at_packet(0, 1).unwrap().source.actor_net_guid, 4);
    assert_eq!(h.at_packet(0, 2), None);
    assert_eq!(target(false, 0).unwrap_err(), targets::Error::Reuse);
    assert_eq!(target(true, 255).unwrap_err(), targets::Error::Window);
}

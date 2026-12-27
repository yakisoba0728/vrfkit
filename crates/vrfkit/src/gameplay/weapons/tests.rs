use super::*;
use crate::{
    ActorRecord, FieldRecord, FieldValue, PacketSchema, ReplayReader,
    gameplay::tests::{batch, group, packed},
};
use vrf_schema::{NetGuidCache, NetworkGuid};

const GUN: &str = "/Script/ShooterGame.AbilitySubequippableComponent";
const OWNER: (u32, &str, u32) = (11, "Owner", 1022089157);
const INSTIGATOR: (u32, &str, u32) = (13, "Instigator", 220456479);
const SUB: (u32, &str, u32) = (2, "Subequippable", 3069725431);

fn path(slot: Slot, category: Category) -> &'static str {
    let mut all = Agent::Deadeye
        .classes()
        .filter(|c| c.ability.unwrap().slot == slot && c.category == category);
    let item = all.next().unwrap();
    assert_eq!(all.next(), None);
    item.path
}

fn open(packet_id: u32, actor: u32, path: &str) -> ActorRecord {
    ActorRecord {
        time_ms: 300,
        packet_id,
        event: "open",
        actor_net_guid: actor,
        channel_index: actor,
        class_path: Some(path.into()),
        ..Default::default()
    }
}

fn row(actor: &ActorRecord, prop: (u32, &str, u32), guid: u32) -> FieldRecord {
    let sub = prop == SUB;
    let raw = packed(guid);
    FieldRecord {
        time_ms: actor.time_ms,
        packet_id: actor.packet_id,
        channel_index: actor.channel_index,
        actor_net_guid: actor.actor_net_guid,
        object_net_guid: sub.then_some(6),
        group_path: if sub {
            GUN.into()
        } else {
            actor.class_path.clone().unwrap()
        },
        field_name: Some(prop.1.into()),
        compatible_checksum: Some(prop.2),
        handle: prop.0,
        bit_count: raw.len() as u32 * 8,
        raw_bits: Some(raw.into()),
        value: FieldValue::None,
    }
}

fn read(slot: Slot, change: &str) -> Result<History, Error> {
    let mut summary = ReplayReader
        .read(&vrf_testkit::replay_preamble(), |_| Ok::<_, ()>(()))
        .unwrap();
    summary.metadata.header.replay_version.branch = "++Ares-Core+release-13.11".into();
    let ability = path(slot, Category::Ability);
    let weapon = path(slot, Category::AbilityWeapon);
    let mut cache = NetGuidCache::new();
    group(&mut cache, 1, ability, &[OWNER, INSTIGATOR]);
    group(&mut cache, 2, weapon, &[OWNER, INSTIGATOR]);
    group(&mut cache, 3, GUN, &[SUB]);
    cache
        .set_net_guid_path(
            6,
            "AbilitySubequippable",
            Some(NetworkGuid(if change == "outer" { 12 } else { 4 })),
        )
        .unwrap();
    let mut builder = Builder::default();
    builder.observe(&ReplayEvent::Metadata(&summary.metadata))?;
    let mut packet = |actors: &[ActorRecord], fields: &[FieldRecord]| {
        summary.actor_rows += actors.len() as u64;
        summary.field_rows += fields.len() as u64;
        summary.packets += 1;
        builder.observe(&ReplayEvent::Records(ReplayRecords {
            schema: PacketSchema(&cache),
            actors,
            fields,
            ..batch(&[], &[])
        }))
    };
    let a = open(0, 4, ability);
    let other = open(0, 160, weapon);
    let instigator = if change == "split" { 202 } else { 200 };
    let roles = [
        row(&a, OWNER, 200),
        row(&a, INSTIGATOR, instigator),
        row(&other, OWNER, 300),
        row(&other, INSTIGATOR, 300),
    ];
    let pawn = open(
        0,
        200,
        if change == "pawn" {
            Agent::Wushu.character_class()
        } else {
            Agent::Deadeye.character_class()
        },
    );
    packet(&[a.clone(), other, pawn], &roles)?;
    let mut write = row(&a, SUB, 162);
    write.packet_id = 1;
    packet(&[], &[write.clone()])?;
    let mut gun = open(2, 162, weapon);
    if change == "late" {
        gun.time_ms += 1;
    }
    if change == "class" {
        gun.class_path = Some(path(Slot::Ultimate, Category::AbilityWeapon).into());
    }
    let mut roles = [row(&gun, OWNER, 200), row(&gun, INSTIGATOR, instigator)];
    match change {
        "owner" => roles[0] = row(&gun, OWNER, 300),
        "instigator" => roles[1] = row(&gun, INSTIGATOR, 302),
        "null" => roles[1] = row(&gun, INSTIGATOR, 0),
        "bad" => roles[0].compatible_checksum = None,
        _ => (),
    }
    packet(&[gun], &roles)?;
    let mut replacement = open(3, 164, weapon);
    replacement.time_ms = 400;
    write = row(&a, SUB, 164);
    write.time_ms = 400;
    write.packet_id = 3;
    let owner = row(&replacement, OWNER, 200);
    let instigator = row(&replacement, INSTIGATOR, 200);
    packet(&[replacement], &[owner, instigator, write])?;
    let mut clear = row(&a, SUB, 0);
    clear.time_ms = 401;
    clear.packet_id = 4;
    packet(&[], &[clear])?;
    if change == "reopen" {
        let mut duplicate = open(5, 162, weapon);
        duplicate.time_ms = 500;
        packet(&[duplicate], &[])?;
    }
    if change == "truncated" {
        summary.field_rows += 1;
    }
    builder.finish(&summary)
}

#[test]
fn resolve_the_exact_same_frame_weapon_then_replace_and_clear_it() {
    for slot in [Slot::Ability1, Slot::Ultimate] {
        let h = read(slot, "").unwrap();
        let [first, second, clear] = h.writes() else {
            panic!()
        };
        assert_eq!(h.latest_at(4, 6, 0), None);
        assert_eq!(h.latest_at(4, 6, 1), Some(first));
        assert!(first.opened_later());
        let gun = first.weapon.unwrap();
        assert_eq!(
            (
                gun.actor_net_guid,
                gun.opened_actor_ordinal,
                gun.opened_packet
            ),
            (162, 3, 2)
        );
        assert_eq!(gun.pawn_opened_actor_ordinal, 2);
        assert_eq!(
            gun.owner,
            SharedReference {
                net_guid: 200,
                ability_row: 0,
                weapon_row: 5
            }
        );
        assert_eq!(
            gun.instigator,
            SharedReference {
                net_guid: 200,
                ability_row: 1,
                weapon_row: 6
            }
        );
        assert_eq!(h.latest_at(4, 6, 3), Some(second));
        assert!(!second.opened_later());
        assert_eq!(second.weapon.unwrap().actor_net_guid, 164);
        assert_eq!(h.latest_at(4, 6, 4), Some(clear));
        assert!(clear.weapon.is_none());
        assert_eq!(h.latest_at(4, 8, 4), None);
        assert_eq!(h.latest_at(8, 6, 4), None);
    }
}

#[test]
fn require_both_registered_properties_the_correct_pair_and_same_millisecond() {
    for change in ["owner", "instigator", "null", "bad", "split", "pawn"] {
        assert_eq!(
            read(Slot::Ability1, change),
            Err(Error::Participants),
            "{change}"
        );
    }
    for change in ["class", "late", "reopen"] {
        assert_eq!(read(Slot::Ability1, change), Err(Error::Actor), "{change}");
    }
    assert_eq!(
        read(Slot::Ability1, "outer"),
        Err(Error::Property(aliases::Error::Component))
    );
    assert_eq!(read(Slot::Ability1, "truncated"), Err(Error::Incomplete));
}

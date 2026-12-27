use super::*;
use crate::gameplay::tests::{batch, group};
use crate::{ActorRecord, FieldRecord, FieldValue, PacketSchema};
use source::{ALIASES, ARENA, COMPONENT, COVER, NAMES};
use vrf_schema::{NetGuidCache, NetworkGuid};
use vrf_testkit::{BitWrite, BitWriter};

const BUILD: &str = "++Ares-Core+release-13.11";
const ROOT: u32 = 202;
const PARENT: u32 = 200;

fn actor(id: u32, path: &str, p: u32) -> ActorRecord {
    ActorRecord {
        event: "open",
        class_path: Some(path.into()),
        packet_id: p,
        time_ms: p,
        actor_net_guid: id,
        channel_index: id,
        ..Default::default()
    }
}

fn id(n: u32) -> BitWriter {
    let mut bits = BitWriter::new();
    bits.int_packed(n);
    bits
}

fn value(n: u64, width: u32) -> BitWriter {
    let mut bits = BitWriter::new();
    bits.bits(n, width);
    bits
}

fn row(
    actor: &ActorRecord,
    obj: Option<u32>,
    path: &str,
    handle: u32,
    bits: BitWriter,
) -> FieldRecord {
    let (raw, bit_count) = bits.finish();
    FieldRecord {
        actor_net_guid: actor.actor_net_guid,
        object_net_guid: obj,
        channel_index: actor.channel_index,
        packet_id: actor.packet_id,
        time_ms: actor.time_ms,
        group_path: path.into(),
        field_name: None,
        handle,
        compatible_checksum: None,
        bit_count,
        raw_bits: Some(raw.into()),
        value: FieldValue::None,
    }
}

fn collect(change: &str) -> Result<Vec<Arena>, Error> {
    let mut cache = NetGuidCache::new();
    group(
        &mut cache,
        1,
        COMPONENT,
        &[
            (0, "bReplicates", 1099658017),
            (2, "AttachParent", 4168371630),
            (4, "AttachChildren", 810359350),
            (
                5,
                "AttachChildren",
                if change == "schema" { 0 } else { 204961225 },
            ),
            (14, "bShouldBeAttached", 78135473),
            (19, "ChildActor", 4147009495),
        ],
    );
    group(
        &mut cache,
        2,
        COVER,
        &[
            (1, "bHidden", 4123802426),
            (3, "216", 4109980037),
            (4, "AttachParent", 3846863854),
            (6, "RelativeScale3D", 1992268157),
            (9, "AttachComponent", 924082277),
            (12, "215", 1710918439),
        ],
    );
    cache
        .set_net_guid_path(ROOT, "DefaultSceneRoot", Some(NetworkGuid(PARENT)))
        .unwrap();
    let parent = actor(PARENT, ARENA, 0);
    let mut child_actors = Vec::new();
    let mut component_rows = Vec::new();
    let mut child_rows = Vec::new();
    for (i, (&name, &alias)) in NAMES.iter().zip(&ALIASES).enumerate() {
        let component = 204 + 2 * i as u32;
        let child = 224 + 2 * i as u32;
        let scene = if change == "self" {
            child
        } else {
            244 + 2 * i as u32
        };
        cache
            .set_net_guid_path(component, name, Some(NetworkGuid(PARENT)))
            .unwrap();
        if change != "scene" {
            cache
                .set_net_guid_path(scene, "TheScene", Some(NetworkGuid(child)))
                .unwrap();
        }
        let mut children = BitWriter::new();
        children
            .int_packed(1)
            .int_packed(1)
            .int_packed(6)
            .int_packed(16)
            .int_packed(scene)
            .int_packed(0)
            .int_packed(0);
        if change == "tail" {
            children.bit(false);
        }
        for (h, bits) in [
            (0, value(1, 1)),
            (2, id(ROOT)),
            (4, children),
            (14, value(1, 1)),
            (19, id(child)),
        ] {
            component_rows.push(row(&parent, Some(component), name, h, bits));
        }
        let mut scale = BitWriter::new();
        scale
            .bits(if change == "scale" { 71 } else { 72 }, 7)
            .u8(100)
            .u8(100)
            .u8(100);
        let opened = actor(child, if change == "class" { ALIASES[0] } else { alias }, 1);
        for (h, bits) in [
            (1, value(1, 1)),
            (3, value(1, 3)),
            (4, id(PARENT)),
            (6, scale),
            (9, id(if change == "crossed" { 204 } else { component })),
            (12, value(3, 3)),
        ] {
            child_rows.push(row(&opened, None, alias, h, bits));
        }
        child_actors.push(opened);
    }
    if change == "missing" {
        child_rows.pop();
    }
    if change == "extra" {
        child_rows.push(child_rows[3].clone());
    }
    if change == "roles" {
        child_rows.push(child_rows[1].clone());
    }
    let mut builder = Builder::default();
    let mut n = 0;
    let later = [row(
        &actor(224, ALIASES[0], 2),
        None,
        ALIASES[0],
        1,
        value(0, 1),
    )];
    for (actors, fields) in [
        (std::slice::from_ref(&parent), component_rows.as_slice()),
        (&child_actors, &child_rows),
        (&[][..], &later),
    ] {
        let records = ReplayRecords {
            schema: PacketSchema(&cache),
            actors,
            fields,
            ..batch(&[], &[])
        };
        n += fields.len() as u64;
        if let Err(e) = builder.observe(records) {
            assert_eq!(builder.observe(batch(&[], &[])), Err(e));
            return Err(e);
        }
    }
    let build = if change == "scope" {
        "++Ares-Core+release-11.07"
    } else {
        BUILD
    };
    builder.complete(build, n + u64::from(change == "count"), 4, 3, 0)
}

#[test]
fn arena_components_wait_for_later_opens_and_keep_sparse_visibility() {
    let arenas = collect("").unwrap();
    let [arena] = &arenas[..] else { panic!() };
    assert_eq!(arena.scene_root_net_guid, ROOT);
    for (i, cover) in arena.covers.iter().enumerate() {
        assert_eq!(cover.slot, i as u8 + 1);
        assert_eq!(cover.class().category, classes::Category::ArenaCover);
        assert_eq!(
            cover.class().ability,
            classes::lookup(ARENA).unwrap().ability
        );
        assert_eq!(cover.open_ordinal, i as u64 + 1);
        assert_eq!(cover.writes.len(), 11 + usize::from(i == 0));
        assert_eq!(cover.last_hidden(), Some(i != 0));
        assert!(
            cover
                .writes
                .windows(2)
                .all(|p| p[0].position.field_row_ordinal < p[1].position.field_row_ordinal)
        );
    }
}

#[test]
fn one_bad_link_declaration_or_shape_refuses_the_entire_arena() {
    for (change, reason) in [
        ("crossed", Error::Attachment),
        ("missing", Error::Attachment),
        ("scene", Error::Attachment),
        ("extra", Error::Attachment),
        ("roles", Error::Attachment),
        ("self", Error::Attachment),
        ("tail", Error::Window),
        ("scale", Error::Window),
        ("schema", Error::Declaration),
        ("class", Error::Actor),
        ("count", Error::Incomplete),
        ("scope", Error::Branch),
    ] {
        assert_eq!(collect(change), Err(reason), "{change}");
    }
}

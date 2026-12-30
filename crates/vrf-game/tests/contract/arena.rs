#![forbid(unsafe_code)]

//! Generated cover aliases borrow the registered parent and child tables.
//! Each scene is independently tied to the matching child actor.
use super::support::*;
use vrf_decode::Routes;
use vrf_engine::ReplayRecords;
use vrf_game::arenas::{Arena, Builder, Error};
use vrf_records::{ActorRecord, FieldRecord};
use vrf_testkit::{
    BitWrite,
    replication::{dense, guid, uint},
    schema::{Group, Guid, Snapshot},
};

const PARENT: u32 = 300;
const ROOT: u32 = 302;
const ARENA: &str = "/Game/Characters/Sequoia/S0/Ability_X/Actor_Sequoia_X_StandardArena.Actor_Sequoia_X_StandardArena_C";
const CLASS: &str = "/Game/Characters/Sequoia/S0/Ability_X/GameObject_Sequoia_X_ArenaCover.GameObject_Sequoia_X_ArenaCover_C";

fn property(actor: u32, path: &str, handle: u32, bits: Vec<bool>) -> FieldRecord {
    let mut f = field(actor, path, handle, "", 0);
    let (raw, n) = bits.finish();
    f.raw_bits = Some(raw.into());
    f.bit_count = n;
    f.field_name = None;
    f.compatible_checksum = None;
    f
}

struct Sample {
    registry: Snapshot,
    parents: Vec<FieldRecord>,
    actors: Vec<ActorRecord>,
    children: Vec<FieldRecord>,
}
impl Sample {
    fn new() -> Self {
        let component = Group::new(1, "/Script/Engine.ChildActorComponent", 20)
            .field(0, "bReplicates", 1_099_658_017)
            .field(2, "AttachParent", 4_168_371_630)
            .field(4, "AttachChildren", 810_359_350)
            .field(5, "AttachChildren", 204_961_225)
            .field(14, "bShouldBeAttached", 78_135_473)
            .field(19, "ChildActor", 4_147_009_495);
        let cover = Group::new(2, CLASS, 13)
            .field(1, "bHidden", 4_123_802_426)
            .field(3, "216", 4_109_980_037)
            .field(4, "AttachParent", 3_846_863_854)
            .field(6, "RelativeScale3D", 1_992_268_157)
            .field(9, "AttachComponent", 924_082_277)
            .field(12, "215", 1_710_918_439);
        let mut s = Self {
            registry: Snapshot {
                groups: vec![component, cover],
                guids: vec![Guid::new(ROOT, PARENT, "DefaultSceneRoot")],
            },
            parents: Vec::new(),
            actors: Vec::new(),
            children: Vec::new(),
        };
        // Deliberately open the children in a different order from their slots.
        for slot in [2, 3, 1] {
            let name = format!("Cover{slot}");
            let prefix = if slot == 1 { "ChildActor" } else { &name };
            let alias = format!(
                "{name}_GEN_VARIABLE.{prefix}_GEN_VARIABLE_GameObject_Sequoia_X_ArenaCover_C_CAT"
            );
            let component = PARENT + slot * 10;
            let actor = component + 2;
            let scene = component + 4;
            s.registry.guids.extend([
                Guid::new(component, PARENT, &name),
                Guid::new(scene, actor, "TheScene"),
            ]);
            let attachment = dense(&[vec![(5, guid(scene))]]);
            let parent = [
                (0, vec![true]),
                (2, guid(ROOT)),
                (4, attachment),
                (14, vec![true]),
                (19, guid(actor)),
            ];
            for (h, bits) in parent {
                let mut row = property(PARENT, &name, h, bits);
                row.object_net_guid = Some(component);
                s.parents.push(row);
            }
            let mut scale = uint(72, 7);
            scale.bytes(&[100; 3]);
            let mut open = open(actor, &alias);
            open.packet_id = 1;
            s.actors.push(open);
            for (h, bits) in [
                (3, uint(1, 3)),
                (4, guid(PARENT)),
                (6, scale),
                (9, guid(component)),
                (12, uint(3, 3)),
                (1, vec![slot == 2]),
            ] {
                let mut row = property(actor, &alias, h, bits);
                row.packet_id = 1;
                s.children.push(row);
            }
        }
        s
    }
    fn read(&self) -> Result<Vec<Arena>, Error> {
        let registry = schema(&self.registry);
        let parent = [open(PARENT, ARENA)];
        let mut b = Builder::default();
        let mut summary = summary(Routes::NONE);
        for (actors, fields) in [
            (&parent[..], self.parents.as_slice()),
            (self.actors.as_slice(), self.children.as_slice()),
        ] {
            b.observe(ReplayRecords {
                actors,
                fields,
                schema: registry.packet_schema(),
                ..Default::default()
            })?;
            count(&mut summary, fields, actors, &[]);
        }
        b.finish(&summary)
    }
}

#[test]
fn slots_are_stable_when_actors_open_later_in_a_different_order() {
    let out = Sample::new().read().unwrap();
    assert_eq!(out.len(), 1);
    let arena = &out[0];
    assert_eq!(
        (arena.actor_net_guid, arena.scene_root_net_guid),
        (PARENT, ROOT)
    );
    assert_eq!(arena.covers.each_ref().map(|c| c.open_ordinal), [3, 1, 2]);
    assert_eq!(
        arena.covers.each_ref().map(|c| c.last_hidden()),
        [Some(false), Some(true), Some(false)]
    );
    assert!(
        arena
            .covers
            .iter()
            .all(|c| c.class().path == CLASS && c.writes.len() == 11)
    );
}

#[test]
fn reciprocal_attachments_must_be_unique_and_roles_paired() {
    let mut s = Sample::new();
    s.children[3].raw_bits = Some(guid(310).finish().0.into());
    assert_eq!(s.read(), Err(Error::Attachment));
    let mut s = Sample::new();
    s.children.push(s.children[0].clone());
    assert_eq!(s.read(), Err(Error::Attachment));
    let mut s = Sample::new();
    s.registry.guids.pop();
    assert_eq!(s.read(), Err(Error::Attachment));
}

#[test]
fn aliases_must_have_no_direct_field_and_child_payloads_have_exact_widths() {
    let mut s = Sample::new();
    s.registry
        .groups
        .push(Group::new(3, "Cover2", 20).field(0, "bReplicates", 1_099_658_017));
    assert_eq!(s.read(), Err(Error::Declaration));
    let mut s = Sample::new();
    s.children[2].raw_bits.as_mut().unwrap()[0] ^= 1;
    assert_eq!(s.read(), Err(Error::Window));
    let mut s = Sample::new();
    s.parents[2].bit_count -= 1;
    assert_eq!(s.read(), Err(Error::Window));
}

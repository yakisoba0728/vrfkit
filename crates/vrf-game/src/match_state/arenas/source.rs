#![forbid(unsafe_code)]

use super::{Error, Property};
use vrf_base::Cursor;
use vrf_records::{FieldRecord, PacketSchema};

pub(super) const ARENA: &str = "/Game/Characters/Sequoia/S0/Ability_X/Actor_Sequoia_X_StandardArena.Actor_Sequoia_X_StandardArena_C";
pub(super) const COVER: &str = "/Game/Characters/Sequoia/S0/Ability_X/GameObject_Sequoia_X_ArenaCover.GameObject_Sequoia_X_ArenaCover_C";
const COMPONENT: &str = "/Script/Engine.ChildActorComponent";
const COMPONENTS: [&str; 3] = ["Cover1", "Cover2", "Cover3"];
const GENERATED: [&str; 3] = [
    "Cover1_GEN_VARIABLE.ChildActor_GEN_VARIABLE_GameObject_Sequoia_X_ArenaCover_C_CAT",
    "Cover2_GEN_VARIABLE.Cover2_GEN_VARIABLE_GameObject_Sequoia_X_ArenaCover_C_CAT",
    "Cover3_GEN_VARIABLE.Cover3_GEN_VARIABLE_GameObject_Sequoia_X_ArenaCover_C_CAT",
];
pub(super) fn component(path: &str) -> Option<usize> {
    COMPONENTS.iter().position(|&p| p == path)
}
pub(super) fn alias(path: &str) -> Option<usize> {
    GENERATED.iter().position(|&p| p == path)
}

fn payload<'a>(
    schema: PacketSchema<'_>,
    row: &'a FieldRecord,
    path: &str,
) -> Result<&'a [u8], Error> {
    let signature = match (path, row.handle) {
        (COMPONENT, 0) => ("bReplicates", 1_099_658_017),
        (COMPONENT, 2) => ("AttachParent", 4_168_371_630),
        (COMPONENT, 4) => ("AttachChildren", 810_359_350),
        (COMPONENT, 14) => ("bShouldBeAttached", 78_135_473),
        (COMPONENT, 19) => ("ChildActor", 4_147_009_495),
        (COVER, 1) => ("bHidden", 4_123_802_426),
        (COVER, 3) => ("216", 4_109_980_037),
        (COVER, 4) => ("AttachParent", 3_846_863_854),
        (COVER, 6) => ("RelativeScale3D", 1_992_268_157),
        (COVER, 9) => ("AttachComponent", 924_082_277),
        (COVER, 12) => ("215", 1_710_918_439),
        _ => return Err(Error::Declaration),
    };
    if row.compatible_checksum.is_some()
        || row.field_name.is_some()
        || schema.field(&row.group_path, row.handle).is_some()
        || schema.field(path, row.handle) != Some(signature)
    {
        return Err(Error::Declaration);
    }
    row.raw_bits
        .as_deref()
        .filter(|raw| row.value.is_none() && vrf_decode::is_zero_padded(raw, row.bit_count))
        .ok_or(Error::Window)
}
fn reference(raw: &[u8], bits: u32) -> Result<u32, Error> {
    if bits != 16 {
        return Err(Error::Window);
    }
    let id = vrf_decode::replicated::net_guid(raw, bits).map_err(|_| Error::Window)?;
    (id != 0 && id % 2 == 0)
        .then_some(id)
        .ok_or(Error::Attachment)
}
pub(super) fn parent(schema: PacketSchema<'_>, row: &FieldRecord) -> Result<Property, Error> {
    let id = row
        .object_net_guid
        .filter(|&v| v != 0 && v % 2 == 0 && v != row.actor_net_guid)
        .ok_or(Error::Attachment)?;
    if schema.guid(id) != Some((&row.group_path, Some(row.actor_net_guid))) {
        return Err(Error::Attachment);
    }
    let raw = payload(schema, row, COMPONENT)?;
    match (row.handle, row.bit_count, raw) {
        (0, 1, [1]) => Ok(Property::Replicates(true)),
        (14, 1, [1]) => Ok(Property::ShouldBeAttached(true)),
        (19, width, _) => Ok(Property::ChildActor(reference(raw, width)?)),
        (2, width, _) => {
            let root = reference(raw, width)?;
            if schema.guid(root) != Some(("DefaultSceneRoot", Some(row.actor_net_guid))) {
                return Err(Error::Attachment);
            }
            Ok(Property::ParentScene(root))
        }
        (4, 64, _) => {
            if schema.field(COMPONENT, 5) != Some(("AttachChildren", 204_961_225)) {
                return Err(Error::Declaration);
            }
            // One child at index zero, field handle 5, a 16-bit GUID.
            if raw[..4] != [2, 2, 12, 32] {
                return Err(Error::Window);
            }
            let scene_net_guid = reference(&raw[4..6], 16)?;
            if raw[6..] != [0, 0] {
                return Err(Error::Window);
            }
            let Some(("TheScene", Some(actor_net_guid))) = schema.guid(scene_net_guid) else {
                return Err(Error::Attachment);
            };
            Ok(Property::ChildScene {
                scene_net_guid,
                actor_net_guid,
            })
        }
        _ => Err(Error::Window),
    }
}

pub(super) fn child(schema: PacketSchema<'_>, row: &FieldRecord) -> Result<Property, Error> {
    if row.object_net_guid.is_some() {
        return Err(Error::Actor);
    }
    let bytes = payload(schema, row, COVER)?;
    match (row.handle, row.bit_count, bytes) {
        (1, 1, [v]) => Ok(Property::Hidden(*v != 0)),
        (3, 3, [1]) => Ok(Property::RemoteRole(1)),
        (12, 3, [3]) => Ok(Property::Role(3)),
        (4, width, _) => Ok(Property::ParentActor(reference(bytes, width)?)),
        (9, width, _) => Ok(Property::AttachComponent(reference(bytes, width)?)),
        (6, 31, _) => {
            let mut bits = Cursor::new(bytes);
            if bits.read_bits(7) != Ok(72) || (0..3).any(|_| bits.read_u8() != Ok(100)) {
                return Err(Error::Window);
            }
            Ok(Property::RelativeScale([100; 3]))
        }
        _ => Err(Error::Window),
    }
}

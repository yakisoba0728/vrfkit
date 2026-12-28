//! Only the generated paths below can borrow the corresponding declaration.

use super::{Error, Property};
use crate::{FieldRecord, PacketSchema};
use vrf_bitio::BitReader;

pub(super) const ARENA: &str = "/Game/Characters/Sequoia/S0/Ability_X/Actor_Sequoia_X_StandardArena.Actor_Sequoia_X_StandardArena_C";
pub(super) const COVER: &str = "/Game/Characters/Sequoia/S0/Ability_X/GameObject_Sequoia_X_ArenaCover.GameObject_Sequoia_X_ArenaCover_C";
pub(super) const COMPONENT: &str = "/Script/Engine.ChildActorComponent";
pub(super) const NAMES: [&str; 3] = ["Cover1", "Cover2", "Cover3"];
pub(super) const ALIASES: [&str; 3] = [
    "Cover1_GEN_VARIABLE.ChildActor_GEN_VARIABLE_GameObject_Sequoia_X_ArenaCover_C_CAT",
    "Cover2_GEN_VARIABLE.Cover2_GEN_VARIABLE_GameObject_Sequoia_X_ArenaCover_C_CAT",
    "Cover3_GEN_VARIABLE.Cover3_GEN_VARIABLE_GameObject_Sequoia_X_ArenaCover_C_CAT",
];

pub(super) fn component(path: &str) -> Option<usize> {
    NAMES.iter().position(|&p| path == p)
}

pub(super) fn alias(path: &str) -> Option<usize> {
    ALIASES.iter().position(|&p| path == p)
}

fn window<'a>(
    schema: PacketSchema<'_>,
    row: &'a FieldRecord,
    group: &str,
) -> Result<(&'a [u8], u32), Error> {
    let expected = match (group, row.handle) {
        (COMPONENT, 0) => ("bReplicates", 1099658017),
        (COMPONENT, 2) => ("AttachParent", 4168371630),
        (COMPONENT, 4) => ("AttachChildren", 810359350),
        (COMPONENT, 14) => ("bShouldBeAttached", 78135473),
        (COMPONENT, 19) => ("ChildActor", 4147009495),
        (COVER, 1) => ("bHidden", 4123802426),
        (COVER, 3) => ("216", 4109980037),
        (COVER, 4) => ("AttachParent", 3846863854),
        (COVER, 6) => ("RelativeScale3D", 1992268157),
        (COVER, 9) => ("AttachComponent", 924082277),
        (COVER, 12) => ("215", 1710918439),
        _ => return Err(Error::Declaration),
    };
    if row.field_name.is_some()
        || row.compatible_checksum.is_some()
        || schema.field(&row.group_path, row.handle).is_some()
        || schema.field(group, row.handle) != Some(expected)
    {
        return Err(Error::Declaration);
    }
    let raw = row.raw_bits.as_deref().ok_or(Error::Window)?;
    if !row.value.is_none() || !vrf_decode::is_zero_padded(raw, row.bit_count) {
        return Err(Error::Window);
    }
    Ok((raw, row.bit_count))
}

fn reference(raw: &[u8], bits: u32) -> Result<u32, Error> {
    if bits != 16 {
        return Err(Error::Window);
    }
    let id = vrf_decode::replicated::net_guid(raw, bits).map_err(|_| Error::Window)?;
    if id == 0 || id & 1 != 0 {
        return Err(Error::Attachment);
    }
    Ok(id)
}

pub(super) fn parent(schema: PacketSchema<'_>, row: &FieldRecord) -> Result<Property, Error> {
    let component = row
        .object_net_guid
        .filter(|&g| g != 0 && g & 1 == 0 && g != row.actor_net_guid)
        .ok_or(Error::Attachment)?;
    if schema.guid(component) != Some((&row.group_path, Some(row.actor_net_guid))) {
        return Err(Error::Attachment);
    }
    let (raw, bits) = window(schema, row, COMPONENT)?;
    match (row.handle, bits, raw) {
        (0, 1, [1]) => Ok(Property::Replicates(true)),
        (14, 1, [1]) => Ok(Property::ShouldBeAttached(true)),
        (2, _, _) => {
            let root = reference(raw, bits)?;
            if schema.guid(root) != Some(("DefaultSceneRoot", Some(row.actor_net_guid))) {
                return Err(Error::Attachment);
            }
            Ok(Property::ParentScene(root))
        }
        (4, 64, _) => {
            if schema.field(COMPONENT, 5) != Some(("AttachChildren", 204961225)) {
                return Err(Error::Declaration);
            }
            let mut r = BitReader::new(raw);
            // One item, first index, handle 5, one 16-bit reference.
            for expected in [1, 1, 6, 16] {
                if r.read_minimal_int_packed() != Ok(Some(expected)) {
                    return Err(Error::Window);
                }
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
        (19, _, _) => Ok(Property::ChildActor(reference(raw, bits)?)),
        _ => Err(Error::Window),
    }
}

pub(super) fn child(schema: PacketSchema<'_>, row: &FieldRecord) -> Result<Property, Error> {
    if row.object_net_guid.is_some() {
        return Err(Error::Actor);
    }
    let (raw, bits) = window(schema, row, COVER)?;
    match (row.handle, bits, raw) {
        (1, 1, [v]) => Ok(Property::Hidden(*v != 0)),
        (3, 3, [1]) => Ok(Property::RemoteRole(1)),
        (12, 3, [3]) => Ok(Property::Role(3)),
        (4, _, _) => Ok(Property::ParentActor(reference(raw, bits)?)),
        (9, _, _) => Ok(Property::AttachComponent(reference(raw, bits)?)),
        (6, 31, _) => {
            let mut reader = BitReader::new(raw);
            if reader.read_bits(7) != Ok(72) {
                return Err(Error::Window);
            }
            let mut scale = [0; 3];
            for component in &mut scale {
                *component = reader.read_u8().map_err(|_| Error::Window)? as i8;
            }
            if scale != [100; 3] {
                return Err(Error::Window);
            }
            Ok(Property::RelativeScale(scale))
        }
        _ => Err(Error::Window),
    }
}

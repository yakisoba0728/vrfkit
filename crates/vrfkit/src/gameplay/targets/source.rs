//! The three measured registration shapes. A point attachment carries
//! both a projected child row and its original single-element array.

use super::{Error, Kind, Registration};
use crate::gameplay::{RecordProvenance, identity::checked_guid};
use crate::{ActorRecord, FieldRecord, PacketSchema};

pub(super) const SKELETAL: &str = "/Script/InputTooling.AimToolingSkeletalTargetComponent";
pub(super) const POINTS: &str = "/Script/InputTooling.AimToolingPointsTargetComponent";
pub(super) const SEEKER: &str =
    "/Game/Characters/AggroBot/S0/Ability_Q/Pawn_Aggrobot_SeekerNade.Pawn_Aggrobot_SeekerNade_C";
pub(super) const POINT: &str = "PMAimToolingTargetPoint";
pub(super) const COMPONENTS: [&str; 3] = [
    "PMAimToolingTarget",
    "PMAimToolingPointsTarget",
    "AimToolingSkeletalTarget",
];

type Member = (u32, &'static str, u32);
pub(super) const PARENT: Member = (2, "AttachParent", 4168371630);
pub(super) const CHILDREN: Member = (4, "AttachChildren", 810359350);
pub(super) const CHILD: Member = (5, "AttachChildren", 204961225);
pub(super) const FLAG: Member = (14, "bShouldBeAttached", 78135473);
pub(super) const ID: Member = (19, "TargetID", 2097128563);

pub(super) fn selected(row: &FieldRecord) -> bool {
    matches!(row.group_path.as_ref(), SKELETAL | POINTS)
        || row.compatible_checksum == Some(ID.2)
        || row.field_name.as_deref() == Some(ID.1)
}

fn member(schema: PacketSchema<'_>, row: &FieldRecord, member: Member) -> Result<(), Error> {
    let (handle, name, checksum) = member;
    let exported = if handle == CHILD.0 {
        ("AttachChildren[0].AttachChildren", None)
    } else {
        (name, Some(checksum))
    };
    if row.handle != handle
        || (row.field_name.as_deref(), row.compatible_checksum) != (Some(exported.0), exported.1)
        || schema.field(&row.group_path, handle) != Some((name, checksum))
    {
        return Err(Error::Declaration);
    }
    Ok(())
}

fn component(schema: PacketSchema<'_>, actor: u32, guid: u32) -> Result<&str, Error> {
    let Some((path, Some(outer))) = schema.guid(guid) else {
        return Err(Error::Component);
    };
    if guid == 0 || guid & 1 != 0 || guid == actor || outer != actor {
        return Err(Error::Component);
    }
    Ok(path)
}

fn reference(row: &FieldRecord) -> Result<u32, Error> {
    if !matches!(row.bit_count, 16 | 24) {
        return Err(Error::Window);
    }
    checked_guid(row).map_err(|_| Error::Window)
}

fn point(schema: PacketSchema<'_>, child: &FieldRecord, array: &FieldRecord) -> Result<u32, Error> {
    member(schema, child, CHILD)?;
    member(schema, array, CHILDREN)?;
    let guid = reference(child)?;
    // Canonical packed capacity 1, index 1, handle 5 + 1, width in
    // bits, the exact child reference, then both zero terminators.
    let Some([2, 2, 12, width, raw @ .., 0, 0]) = array.raw_bits.as_deref() else {
        return Err(Error::Window);
    };
    if !array.value.is_none()
        || array.bit_count != child.bit_count + 48
        || u32::from(*width) != 2 * child.bit_count
        || child.raw_bits.as_deref() != Some(raw)
    {
        return Err(Error::Window);
    }
    if component(schema, child.actor_net_guid, guid)? != POINT {
        return Err(Error::Component);
    }
    Ok(guid)
}

fn target_id(row: &FieldRecord) -> Result<u8, Error> {
    let Some(&[code @ 0..=254]) = row.raw_bits.as_deref() else {
        return Err(Error::Window);
    };
    if row.bit_count != 8 || !(row.value.is_none() || row.value_i64() == Some(i64::from(code))) {
        return Err(Error::Window);
    }
    Ok(code)
}

#[derive(Clone, Copy)]
pub(super) struct Layout {
    points: bool,
    seeker: bool,
}

impl Layout {
    pub(super) fn new(branch: &str) -> Result<Self, Error> {
        let points =
            crate::sink::ArrayRoutePlan::target_points(branch).ok_or(Error::Unsupported)?;
        let version = branch
            .strip_prefix("++Ares-Core+release-")
            .ok_or(Error::Unsupported)?;
        Ok(Self {
            points,
            seeker: matches!(
                version,
                "11.07"
                    | "11.08"
                    | "11.09"
                    | "11.10"
                    | "11.11"
                    | "12.00"
                    | "12.01"
                    | "12.02"
                    | "12.03"
                    | "12.06"
                    | "12.07"
                    | "13.01"
                    | "13.02"
                    | "13.04"
                    | "13.05"
                    | "13.08"
                    | "13.10"
                    | "13.11"
                    | "china-13.11"
            ),
        })
    }

    // The caller grouped consecutive rows on all source coordinates
    // and looked up a unique actor open in this packet.
    pub(super) fn decode(
        self,
        checkpoint: bool,
        schema: PacketSchema<'_>,
        opening: (u64, &ActorRecord),
        fields: &[FieldRecord],
        ordinal: u64,
    ) -> Result<Registration, Error> {
        let [parent, extra @ .., flag, id] = fields else {
            return Err(Error::Declaration);
        };
        let (open_ordinal, actor) = opening;
        let source = RecordProvenance::of(parent);
        let guid = source.actor_net_guid;
        if guid == 0
            || guid & 1 != 0
            || actor.time_ms != source.time_ms
            || actor.channel_index != source.channel_index
            || actor.packet_id != source.packet_id
        {
            return Err(Error::Actor);
        }
        let class = actor
            .class_path
            .as_ref()
            .filter(|s| s.starts_with("/Game/Characters/") && s.ends_with("_C"))
            .ok_or(Error::Actor)?;
        member(schema, parent, PARENT)?;
        member(schema, flag, FLAG)?;
        member(schema, id, ID)?;
        if flag.raw_bits.as_deref() != Some(&[1][..])
            || flag.bit_count != 1
            || flag.value_bool() != Some(true)
        {
            return Err(Error::Window);
        }
        let kind = match (parent.group_path.as_ref(), extra, class.as_ref()) {
            (SKELETAL, [], SEEKER) if self.seeker && !checkpoint => Kind::Seeker,
            (_, _, SEEKER) => return Err(Error::Unsupported),
            (SKELETAL, [], _) if class.ends_with("_PC_C") => Kind::Skeletal,
            (SKELETAL, [], _) => return Err(Error::Actor),
            (POINTS, _, _) if !self.points || checkpoint => return Err(Error::Unsupported),
            (POINTS, _, _) if class.ends_with("_PC_C") => return Err(Error::Actor),
            (POINTS, [child, array], _) => Kind::Points {
                point_net_guid: point(schema, child, array)?,
            },
            _ => return Err(Error::Declaration),
        };
        let object = source.object_net_guid.ok_or(Error::Component)?;
        if component(schema, guid, object)? != kind.component_name() {
            return Err(Error::Component);
        }
        let parent_net_guid = reference(parent)?;
        let parent_name = match component(schema, guid, parent_net_guid)? {
            "CollisionCylinder" => "CollisionCylinder",
            "TheScene" if matches!(kind, Kind::Points { .. }) => "TheScene",
            "Collision" if matches!(kind, Kind::Points { .. }) => "Collision",
            "SageWallCollision" if matches!(kind, Kind::Points { .. }) => "SageWallCollision",
            _ => return Err(Error::Component),
        };
        Ok(Registration {
            source,
            fields: ordinal..ordinal + fields.len() as u64,
            open_ordinal,
            actor_class: class.clone(),
            kind,
            parent_net_guid,
            parent_name,
            target_id: target_id(id)?,
            close: None,
        })
    }
}

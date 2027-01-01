#![forbid(unsafe_code)]

//! Validate the physical attachment group against the actor opened in
//! this packet, then resolve the component and its parent independently.
use super::{Error, Kind, Registration};
use crate::{RecordProvenance, counters::declared, identity::checked_guid, rpc};
use vrf_data::{BuildId, Scope, arrays::ArrayRoute};
use vrf_records::{ActorRecord, FieldRecord, PacketSchema};

const SKELETAL: &str = "/Script/InputTooling.AimToolingSkeletalTargetComponent";
const POINTS: &str = "/Script/InputTooling.AimToolingPointsTargetComponent";
const SEEKER: &str =
    "/Game/Characters/AggroBot/S0/Ability_Q/Pawn_Aggrobot_SeekerNade.Pawn_Aggrobot_SeekerNade_C";
pub(super) const POINT: &str = "PMAimToolingTargetPoint";
pub(super) const COMPONENTS: [&str; 3] = [
    "PMAimToolingTarget",
    "PMAimToolingPointsTarget",
    "AimToolingSkeletalTarget",
];
const ID_CRC: u32 = 2_097_128_563;
pub(super) const CHILD: u32 = 5;

pub(super) fn selected(row: &FieldRecord) -> bool {
    row.field_name.as_deref() == Some("TargetID")
        || row.compatible_checksum == Some(ID_CRC)
        || matches!(row.group_path.as_ref(), SKELETAL | POINTS)
}

fn component(schema: PacketSchema<'_>, actor: u32, id: u32) -> Result<&str, Error> {
    let (name, parent) = schema.guid(id).ok_or(Error::Component)?;
    if id == 0 || id % 2 != 0 || id == actor || parent != Some(actor) {
        return Err(Error::Component);
    }
    Ok(name)
}

fn reference(row: &FieldRecord) -> Result<u32, Error> {
    if !matches!(row.bit_count, 16 | 24) {
        return Err(Error::Window);
    }
    checked_guid(row).map_err(|_| Error::Window)
}

fn point(schema: PacketSchema<'_>, child: &FieldRecord, root: &FieldRecord) -> Result<Kind, Error> {
    if child.handle != CHILD
        || child.compatible_checksum.is_some()
        || child.field_name.as_deref() != Some("AttachChildren[0].AttachChildren")
        || schema.field(&child.group_path, CHILD) != Some(("AttachChildren", 204_961_225))
        || !declared(schema, root, 4, "AttachChildren", 810_359_350)
    {
        return Err(Error::Declaration);
    }
    let id = reference(child)?;
    let Some([2, 2, 12, n, raw @ .., 0, 0]) = root.raw_bits.as_deref() else {
        return Err(Error::Window);
    };
    if !root.value.is_none()
        || root.bit_count != child.bit_count + 48
        || u32::from(*n) != child.bit_count * 2
        || Some(raw) != child.raw_bits.as_deref()
    {
        return Err(Error::Window);
    }
    if component(schema, child.actor_net_guid, id)? != POINT {
        return Err(Error::Component);
    }
    Ok(Kind::Points { point_net_guid: id })
}

#[derive(Clone, Copy)]
pub(super) struct Layout {
    points: bool,
    seeker: bool,
}
impl Layout {
    pub fn new(branch: &str) -> Result<Self, Error> {
        let build = BuildId::for_branch(branch).ok_or(Error::Unsupported)?;
        let points = ArrayRoute::AttachChildren
            .expansion()
            .coverage
            .contains(build, Scope::Main);
        let seeker = matches!(
            build.version(),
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
        );
        Ok(Self { points, seeker })
    }
    fn classify(
        self,
        schema: PacketSchema<'_>,
        checkpoint: bool,
        class: &str,
        path: &str,
        extra: &[FieldRecord],
    ) -> Result<Kind, Error> {
        if class == SEEKER {
            return if self.seeker && !checkpoint && path == SKELETAL && extra.is_empty() {
                Ok(Kind::Seeker)
            } else {
                Err(Error::Unsupported)
            };
        }
        match (path, extra) {
            (SKELETAL, []) if class.ends_with("_PC_C") => Ok(Kind::Skeletal),
            (SKELETAL, []) => Err(Error::Actor),
            (POINTS, _) if !self.points || checkpoint => Err(Error::Unsupported),
            (POINTS, _) if class.ends_with("_PC_C") => Err(Error::Actor),
            (POINTS, [child, array]) => point(schema, child, array),
            _ => Err(Error::Declaration),
        }
    }
    pub fn decode(
        self,
        checkpoint: bool,
        schema: PacketSchema<'_>,
        open: (u64, &ActorRecord),
        fields: &[FieldRecord],
        start: u64,
    ) -> Result<Registration, Error> {
        let [parent, extra @ .., flag, id] = fields else {
            return Err(Error::Declaration);
        };
        let (open_ordinal, actor) = open;
        let source = RecordProvenance::of(parent);
        let pawn = source.actor_net_guid;
        if pawn == 0
            || pawn % 2 != 0
            || (actor.time_ms, actor.packet_id, actor.channel_index)
                != (source.time_ms, source.packet_id, source.channel_index)
        {
            return Err(Error::Actor);
        }
        let class = actor
            .class_path
            .as_ref()
            .filter(|p| p.starts_with("/Game/Characters/") && p.ends_with("_C"))
            .ok_or(Error::Actor)?;
        if !declared(schema, parent, 2, "AttachParent", 4_168_371_630)
            || !declared(schema, flag, 14, "bShouldBeAttached", 78_135_473)
            || !declared(schema, id, 19, "TargetID", ID_CRC)
        {
            return Err(Error::Declaration);
        }
        if flag.bit_count != 1
            || flag.raw_bits.as_deref() != Some(&[1])
            || flag.value_bool() != Some(true)
        {
            return Err(Error::Window);
        }
        let kind = self.classify(schema, checkpoint, class, &parent.group_path, extra)?;
        if component(
            schema,
            pawn,
            source.object_net_guid.ok_or(Error::Component)?,
        )? != kind.component_name()
        {
            return Err(Error::Component);
        }
        let parent_net_guid = reference(parent)?;
        let path = component(schema, pawn, parent_net_guid)?;
        let parent_name = match path {
            "CollisionCylinder" => "CollisionCylinder",
            _ if matches!(kind, Kind::Points { .. }) => {
                ["TheScene", "Collision", "SageWallCollision"]
                    .into_iter()
                    .find(|&p| p == path)
                    .ok_or(Error::Component)?
            }
            _ => return Err(Error::Component),
        };
        let target_id = rpc::raw_byte(id, 8)
            .filter(|&v| v != 255)
            .ok_or(Error::Window)?;
        Ok(Registration {
            source,
            fields: start..start + fields.len() as u64,
            open_ordinal,
            actor_class: class.clone(),
            kind,
            parent_net_guid,
            parent_name,
            target_id,
            close: None,
        })
    }
}

#![forbid(unsafe_code)]

//! A whole cache payload includes a bounded function selector and packed
//! length. Unnamed native map clicks start directly at the argument list.

use super::{GAME, TARGET_CACHE, Text, registered};
use crate::{
    Catalog, Scope,
    replicated::{
        self,
        delta::{self, Field, Layout, Value as MemberValue},
        value,
    },
};
use std::fmt::Write;
use vrf_base::{Cursor, json::verbatim};
use vrf_data::reflection::{
    Body, INSTANCE_METHODS, INSTANCE_PARAMETERS, InstanceMethod, InstanceParameter, InstanceSource,
    spelling,
};
use vrf_records::{ActorRecord, FieldRecord, FieldValue, NetFieldExportGroup, PacketSchema};

pub(super) fn read(
    catalog: Catalog,
    schema: PacketSchema<'_>,
    open: &ActorRecord,
    row: &FieldRecord,
    free: usize,
) -> Option<FieldValue> {
    if catalog.scope != Scope::Main || row.bit_count > 1024 {
        return None;
    }
    let path = row.group_path.as_ref();
    let base = path.split_once("_UAID_").map_or(path, |(s, _)| s);
    if path == "ChannelTimeState" {
        return channel_event(schema, open, row);
    }
    if path == TARGET_CACHE && row.handle == 2
        || path == "MapTargetingState"
            && replicated::window(row.raw_bits.as_deref()?, row.bit_count)
                .ok()?
                .read_uint(12)
                .ok()?
                == 2
    {
        return invalid_click(schema, open, row);
    }
    if matches!(
        base,
        "RewindMachine_FindTeleportLocationState"
            | "StartTeleportAndCheckDestination_TeleportStart"
    ) {
        return fail_state(schema, open, row);
    }
    let source = match base {
        "AttackerAnnouncer"
        | "DefenderAnnouncer"
        | "AmbientAudio_Breeze_Def_Pipe2_5"
        | "BP_Destructible_Snowman_B1"
        | "BP_Destructible_Snowman_B2"
        | "RespawningWallPlate2_7"
        | "MyButton_C"
        | "MapTargetingState"
        | TARGET_CACHE
        | "BendingState"
        | "ChooseTeleportSpot_StateComponent"
        | "Explosion Timer"
        | "BounceExplosionTimer" => base,
        _ => return None,
    };
    let mapped = path == TARGET_CACHE;
    let mut candidates = INSTANCE_METHODS
        .iter()
        .filter(|m| {
            if m.instance.name != source
                || (m.instance.source == InstanceSource::MapTargeting) != mapped
            {
                return false;
            }
            let mut instance = m.instance;

            if matches!(base, "AttackerAnnouncer" | "DefenderAnnouncer") {
                if instance.context != "/Game/GameModes/Bomb/BombGameState.BombGameState_C" {
                    return false;
                }
                instance.context = GAME;
            }
            registered(instance, schema, open, row)
                && schema.slot_count(m.receiver) == Some(m.slots)
                && schema.field(m.receiver, m.handle) == Some((m.name, m.compatible_checksum))
                && m.parameters
                    .is_none_or(|p| schema.slot_count(p.path) == Some(p.slots))
                && (!mapped
                    || (row.handle == m.handle
                        && schema.slot_count(path) == Some(m.slots)
                        && schema
                            .field(path, row.handle)
                            .is_none_or(|f| f == (m.name, m.compatible_checksum))))
        })
        .filter_map(|m| body(schema, row, m, mapped, free));
    let one = candidates.next()?;
    candidates.next().is_none().then_some(one)
}

fn body(
    schema: PacketSchema<'_>,
    row: &FieldRecord,
    m: &InstanceMethod,
    mapped: bool,
    free: usize,
) -> Option<FieldValue> {
    let mut r = replicated::window(row.raw_bits.as_deref()?, row.bit_count).ok()?;
    if !mapped
        && (r.read_uint(m.slots.max(2)).ok()? != m.handle
            || u64::from(replicated::packed(&mut r).ok()?) != r.remaining())
    {
        return None;
    }
    let mut args = Vec::new();
    if !r.at_end() {
        if r.read_bit().ok()? {
            return None;
        }
        let mut mask = 0;
        while let Some(h) = replicated::packed(&mut r).ok()?.checked_sub(1) {
            if h >= 64 || mask >= 1u64 << h || m.transmitted & (1u64 << h) == 0 {
                return None;
            }
            mask |= 1u64 << h;
            let bits = replicated::packed(&mut r).ok()?;
            let group = schema.group(m.parameters?.path)?;
            let spec = parameter(group, None, h)?;
            let val = argument(group, spec, r.sub_reader(bits.into()).ok()?)?;
            args.push((spec.name, group, val));
        }
        if !r.at_end()
            || mask != m.transmitted
            || m.body
                != if mask == 0 {
                    Body::Omitted
                } else {
                    Body::Parameters
                }
        {
            return None;
        }
    } else if m.body != Body::ZeroBits {
        return None;
    }
    Text::render(free, |out| {
        write!(out, r#"{{"method":{},"#, verbatim(m.name))?;
        if m.body == Body::Omitted {
            out.write_str(r#""omitted":true,"#)?;
        }
        out.write_str(r#""arguments":{"#)?;
        for (i, (name, group, val)) in args.iter().enumerate() {
            if i != 0 {
                out.write_char(',')?;
            }
            write!(out, "{}:", verbatim(name))?;
            out.member(group, val)?;
        }
        out.write_str("}}")
    })
}

fn parameter(
    group: &NetFieldExportGroup,
    parent: Option<u32>,
    h: u32,
) -> Option<&'static InstanceParameter> {
    let f = group.get_field(h)?;
    let mut candidates = INSTANCE_PARAMETERS.iter().filter(|p| {
        p.group == group.path
            && p.slots == group.len()
            && p.handle == h
            && p.parent == parent
            && p.compatible_checksum == f.compatible_checksum
            && spelling(&f.name, p.name, p.spelling_crc)
    });
    let one = candidates.next()?;
    candidates.next().is_none().then_some(one)
}

fn argument(
    group: &NetFieldExportGroup,
    spec: &InstanceParameter,
    r: Cursor<'_>,
) -> Option<MemberValue> {
    match spec.layout {
        Layout::Scalar(kind) => Some(MemberValue::Scalar(value::read(r, kind).ok()?)),
        Layout::Array(resize) => {
            let root = Field {
                handle: spec.handle,
                compatible_checksum: spec.compatible_checksum,
            };
            let delta = delta::read(r, root, resize, |parent, h| {
                if parent != root {
                    return None;
                }
                let member = parameter(group, Some(root.handle), h)?;
                if let Some(ty) = member.repeated_type() {
                    if group.repeated_array_element(root.handle, ty, None)?.handle != h {
                        return None;
                    }
                }
                Some((member.compatible_checksum, member.layout))
            })
            .ok()?;
            Some(MemberValue::Array(delta))
        }
        _ => None,
    }
}

fn fail_state(
    schema: PacketSchema<'_>,
    open: &ActorRecord,
    row: &FieldRecord,
) -> Option<FieldValue> {
    const CACHE: &str = "/Script/ShooterGame.EQSStateComponent_ClassNetCache";
    if schema.slot_count(CACHE)? != 5
        || schema.field(CACHE, 0)? != ("MulticastFailState", 2032300828)
        || !INSTANCE_METHODS.iter().any(|m| {
            m.receiver == CACHE && m.slots == 5 && registered(m.instance, schema, open, row)
        })
    {
        return None;
    }
    let mut r = replicated::window(row.raw_bits.as_deref()?, row.bit_count).ok()?;
    (r.read_uint(5).ok()? == 0 && replicated::packed(&mut r).ok()? == 0 && r.at_end())
        .then(|| FieldValue::Str(r#"{"method":"MulticastFailState","arguments":{}}"#.into()))
}

fn invalid_click(
    schema: PacketSchema<'_>,
    open: &ActorRecord,
    row: &FieldRecord,
) -> Option<FieldValue> {
    const CACHE: &str = "/Game/Characters/States/StateComponent_RangeLimited_MultiMapTargeting.StateComponent_RangeLimited_MultiMapTargeting_C_ClassNetCache";
    const PARAM: &str = "/Script/ShooterGame.MapTargetingStateComponent:MulticastInvalidMapClick";
    let mapped = row.group_path.as_ref() == TARGET_CACHE;
    if mapped && (schema.slot_count(TARGET_CACHE)? != 12 || schema.field(TARGET_CACHE, 2).is_some())
        || schema.slot_count(CACHE)? != 12
        || schema.field(CACHE, 2)? != ("MulticastInvalidMapClick", 1804959646)
        || schema.slot_count(PARAM)? != 2
        || schema.field(PARAM, 0)? != ("WorldLocation", 1895380861)
        || !INSTANCE_METHODS.iter().any(|m| {
            m.receiver == CACHE && m.slots == 12 && registered(m.instance, schema, open, row)
        })
    {
        return None;
    }
    let mut r = replicated::window(row.raw_bits.as_deref()?, row.bit_count).ok()?;
    if !mapped
        && (r.read_uint(12).ok()? != 2
            || u64::from(replicated::packed(&mut r).ok()?) != r.remaining())
    {
        return None;
    }
    if r.read_bit().ok()? {
        return None;
    }
    let arg = replicated::field(&mut r, 0).ok()?;
    let value::Value::Vector(v) = value::read(arg, value::Kind::Vector).ok()? else {
        return None;
    };
    if replicated::packed(&mut r).ok()? != 0 || !r.at_end() {
        return None;
    }
    Some(FieldValue::Str(format!(
        r#"{{"method":"MulticastInvalidMapClick","arguments":{{"WorldLocation":[{:?},{:?},{:?}]}}}}"#,
        v.x, v.y, v.z
    )))
}

// The three-slot timed state and timer caches share a two-bit selector.
// Report only the proven selector and empty argument list, without
// attributing a function name to the instance.
fn channel_event(
    schema: PacketSchema<'_>,
    open: &ActorRecord,
    row: &FieldRecord,
) -> Option<FieldValue> {
    const TIMED: &str = "/Script/ShooterGame.TimedStateComponent_ClassNetCache";
    const TIMER: &str = "/Script/ShooterGame.SyncedTimerComponent_ClassNetCache";
    let instance = super::Instance {
        name: "ChannelTimeState",
        source: InstanceSource::Component,
        context: "/Game/Characters/Gumshoe/S0/Ability_4/Ability_Gumshoe_4_TripWire.Ability_Gumshoe_4_TripWire_C",
    };
    if !registered(instance, schema, open, row)
        || schema.slot_count(instance.context)? != 61
        || ![
            (TIMED, "MulticastForceRespondToActorEvent", 1420153908),
            (TIMER, "MulticastStopTimer", 3257744030),
        ]
        .iter()
        .any(|&(path, name, crc)| {
            schema.slot_count(path) == Some(3) && schema.field(path, 2) == Some((name, crc))
        })
    {
        return None;
    }
    let mut r = replicated::window(row.raw_bits.as_deref()?, row.bit_count).ok()?;
    let handle = r.read_uint(3).ok()?;
    let bits = replicated::packed(&mut r).ok()?;
    (handle == 2 && bits == 0 && r.at_end()).then(|| {
        FieldValue::Str(format!(
            r#"{{"handle":{handle},"body_bit_count":{bits},"arguments":{{}}}}"#
        ))
    })
}

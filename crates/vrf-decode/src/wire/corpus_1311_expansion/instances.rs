#![forbid(unsafe_code)]

//! Placed actors and component properties without a source declaration.
//! Verify the registration and the supporting class independently.

mod calls;

use super::{
    GAME,
    text::{self, Text},
};
use crate::{
    Catalog, Scope,
    replicated::{
        delta::{self, Field, Layout},
        value,
    },
    wire::checks::component,
};
use vrf_data::{
    client::ROLE_FIELDS,
    reflection::{INSTANCE_BINDINGS, Instance, InstanceSource, spelling},
};
use vrf_records::{
    ActorRecord, FieldRecord, FieldValue, PacketSchema,
    UNRESOLVED_CLASS_NET_CACHE_PAYLOAD_FIELD_NAME as WHOLE,
};

const TARGET: &str = "/Script/ShooterGame.MapTargetingStateComponent";
const TARGET_CACHE: &str = "/Script/ShooterGame.MapTargetingStateComponent_ClassNetCache";
const MULTI: &str = "/Game/Characters/States/StateComponent_RangeLimited_MultiMapTargeting.StateComponent_RangeLimited_MultiMapTargeting_C";
const CASHEW: &str =
    "/Game/Characters/Cashew/S0/Ability_E/Ability_Cashew_E_Airstrike.Ability_Cashew_E_Airstrike_C";

pub(super) fn read(
    catalog: Catalog,
    schema: PacketSchema<'_>,
    open: &ActorRecord,
    row: &FieldRecord,
    free: usize,
) -> Option<FieldValue> {
    let path = row.group_path.as_ref();
    let h = row.handle;
    if matches!(path, "BP_Pot_2" | "BP_Pot_30" | "BP_Destructible_BASE7_0") {
        return breakable(catalog, schema, open, row);
    }
    match row.field_name.as_deref() {
        Some(WHOLE) if h == u32::MAX => return calls::read(catalog, schema, open, row, free),
        None if path == TARGET_CACHE => return calls::read(catalog, schema, open, row, free),
        Some(name) => return omitted(catalog, schema, open, row, name),
        None => {}
    }
    let raw = row.raw_bits.as_deref()?;
    if path == "/Script/ShooterGame.StealthComponent" {
        if h != 2
            || schema.slot_count(path)? != 5
            || component(schema, row)? != "StealthComponent"
            || open.class_path.as_deref()
                != Some(
                    "/Game/Characters/Nox/S0/Ability_E/GameObject_Nox_StealthingTrap_Flash_2.GameObject_Nox_StealthingTrap_Flash_2_C",
                )
            || schema
                .field(path, h)
                .is_some_and(|f| f != ("bStealthIsActive", 2156076087))
        {
            return None;
        }
        // A write can precede the native export. Both supported declarations
        // are flags. Keep the anonymous source and infer no property name.
        let support = "/Script/ShooterGame.SimpleVisualTimelineStealthComp";
        if schema.slot_count(support)? != 4
            || schema.field(support, h)? != ("bCanBeConcealed", 3316077419)
        {
            return None;
        }
        return text::scalar(&value::decode(raw, row.bit_count, value::Kind::Flag).ok()?);
    }
    let source = match (path, h) {
        (TARGET, 2)
            if schema.slot_count(path)? == 5
                && schema.field(path, 2).is_none()
                && open.class_path.as_deref() == Some(CASHEW) =>
        {
            TARGET
        }
        (name, 3 | 12)
            if name.starts_with("AmbientAudio_")
                || name.starts_with("BombDestination")
                || name.starts_with("Bomb_Site_Outline")
                || name.starts_with("MinimapSite")
                || name.starts_with("SoundBarrier") =>
        {
            name
        }
        (name, slot) if (14..=16).contains(&slot) && name.starts_with("AmbientAudio_Port_") => name,
        ("BP_Destructible_Snowman_B1" | "BP_Destructible_Snowman_B2", 1 | 3 | 12)
        | ("TimedDoorEvac_0", 3 | 12 | 16..=18)
        | ("Port_C_2" | "Foxtrot_C_1" | "GameObject_Port_Snowflakes_Spawner_2", 3 | 12)
        | ("DefaultSceneRoot", 4 | 7 | 8)
        | ("Collision SkeletalMesh Comp" | "Collision StaticMesh Comp", 1 | 2 | 4 | 14)
        | ("RespawningWallPlate2_7" | "RespawningWallPlate_2", 1 | 15)
        | ("BP_Journal_Tablet_C_6", 15)
        | ("BeforePostRoundTransitionSyncTimer", 3)
        | ("AbilityCooldownComp", 3..=5)
        | ("Drawbridge6", 21) => path,
        _ => return None,
    };
    let start = INSTANCE_BINDINGS.partition_point(|b| b.group.instance.name < source);
    let mut matches = INSTANCE_BINDINGS[start..]
        .iter()
        .take_while(|b| b.group.instance.name == source)
        .filter(|b| {
            if b.handle != h || schema.slot_count(b.group.support) != Some(b.group.slots) {
                return false;
            }
            let mut instance = b.group.instance;

            if path == TARGET && b.group.support == MULTI {
                instance.context = CASHEW;
            }
            registered(instance, schema, open, row)
        });
    let binding = matches.next()?;
    if matches.next().is_some() {
        return None;
    }
    let support = binding.group.support;
    let group = schema.group(support)?;
    let fact = binding.value;
    let (name, crc) = schema.field(support, h)?;
    if crc != fact.compatible_checksum || !spelling(name, fact.name, fact.spelling_crc) {
        return None;
    }
    if matches!(
        binding.group.instance.source,
        InstanceSource::Level | InstanceSource::Placed
    ) && !ROLE_FIELDS
        .iter()
        .all(|&(slot, n, c)| schema.field(support, slot) == Some((n, c)))
    {
        return None;
    }
    match fact.layout {
        Layout::Scalar(kind) => {
            let v = value::decode(raw, row.bit_count, kind).ok()?;
            match (crc, &v) {
                (4109980037, value::Value::Code(1)) | (1710918439, value::Value::Code(3)) => {}
                (4109980037 | 1710918439, _) => return None,
                _ => {}
            }
            text::scalar(&v)
        }
        Layout::Array(resize) => {
            let root = Field {
                handle: h,
                compatible_checksum: crc,
            };
            let delta = delta::decode(raw, row.bit_count, root, resize, |parent, handle| {
                if parent != root || handle != h + 1 {
                    return None;
                }
                let f = group.repeated_array_element(h, fact.child_type?, None)?;
                (f.handle == handle && f.compatible_checksum == fact.child_checksum?)
                    .then_some((f.compatible_checksum, Layout::Scalar(value::Kind::NetGuid)))
            })
            .ok()?;
            Text::render(free, |out| out.delta(group, &delta))
        }
        _ => None,
    }
}

fn registered(
    instance: Instance,
    schema: PacketSchema<'_>,
    open: &ActorRecord,
    row: &FieldRecord,
) -> bool {
    instance.registered(
        &row.group_path,
        row.actor_net_guid,
        row.object_net_guid,
        open.class_path.as_deref(),
        |id| schema.guid(id),
    )
}

fn omitted(
    catalog: Catalog,
    schema: PacketSchema<'_>,
    open: &ActorRecord,
    row: &FieldRecord,
    name: &str,
) -> Option<FieldValue> {
    if catalog.scope != Scope::Main
        || row.bit_count != 9
        || row.raw_bits.as_deref()? != [0, 0]
        || row.object_net_guid.is_some()
    {
        return None;
    }
    let path = row.group_path.as_ref();
    let crc = match (path, name, row.handle, schema.slot_count(path)?) {
        (
            "/Game/Interactable/RespawningDestructible.RespawningDestructible_C_ClassNetCache",
            "OnDie",
            0,
            2,
        ) if row.actor_net_guid & 1 != 0 && open.class_path.is_none() => 2178076575,
        (
            "/Game/Characters/_Core/BaseReplayController.BaseReplayController_C_ClassNetCache",
            "ClientOnWinningTeam",
            28,
            139,
        ) if path.strip_suffix("_ClassNetCache") == open.class_path.as_deref() => 3240549190,
        _ => return None,
    };
    (schema.field(path, row.handle)? == (name, crc)).then(|| {
        FieldValue::Str(format!(
            r#"{{"method":"{name}","omitted":true,"arguments":{{}}}}"#
        ))
    })
}

// These placements inherit the same three actor fields, but the two pot
// classes have distinct cache paths. The map name alone cannot pick one.
fn breakable(
    catalog: Catalog,
    schema: PacketSchema<'_>,
    open: &ActorRecord,
    row: &FieldRecord,
) -> Option<FieldValue> {
    let (name, context) = match row.group_path.as_ref() {
        "BP_Pot_2" => ("BP_Pot_2", "Duality_Art_A"),
        "BP_Pot_30" => ("BP_Pot_30", "Duality_Art_Mid"),
        "BP_Destructible_BASE7_0" => ("BP_Destructible_BASE7_0", "Canyon_BSite"),
        _ => return None,
    };
    let (support, cache) = if name == "BP_Destructible_BASE7_0" {
        (
            "/Game/VFX/Blueprint/BP_Destructible_BASE.BP_Destructible_BASE_C",
            "/Game/VFX/Blueprint/BP_Destructible_BASE.BP_Destructible_BASE_C_ClassNetCache",
        )
    } else {
        // Either pot class can supply the common fields. Check every
        // available class for conflicts before using the shared layout.
        const POTS: [(&str, &str); 2] = [
            (
                "/Game/VFX/Blueprint/BP_Pot_1.BP_Pot_1_C",
                "/Game/VFX/Blueprint/BP_Pot_1.BP_Pot_1_C_ClassNetCache",
            ),
            (
                "/Game/VFX/Blueprint/BP_Pot_3.BP_Pot_3_C",
                "/Game/VFX/Blueprint/BP_Pot_3.BP_Pot_3_C_ClassNetCache",
            ),
        ];
        let mut found = None;
        for (group, cache) in POTS {
            let Some(slots) = schema.slot_count(group) else {
                continue;
            };
            if slots != 15
                || [
                    (1, "bHidden", 4123802426),
                    (3, "216", 4109980037),
                    (12, "215", 1710918439),
                ]
                .iter()
                .any(|&(h, n, c)| schema.field(group, h).is_some_and(|f| f != (n, c)))
                || schema.slot_count(cache).is_some_and(|n| n != 1)
                || schema
                    .field(cache, 0)
                    .is_some_and(|f| f != ("Break", 814547396))
            {
                return None;
            }
            if ROLE_FIELDS
                .iter()
                .all(|&(h, n, c)| schema.field(group, h) == Some((n, c)))
                && match row.handle {
                    1 => schema.field(group, 1).is_some(),
                    u32::MAX => schema.field(cache, 0).is_some(),
                    _ => true,
                }
            {
                found = Some((group, cache));
            }
        }
        found?
    };
    let instance = Instance {
        name,
        context,
        source: InstanceSource::Level,
    };
    if !registered(instance, schema, open, row)
        || schema.slot_count(support)? != 15
        || !ROLE_FIELDS
            .iter()
            .all(|&(h, n, c)| schema.field(support, h) == Some((n, c)))
    {
        return None;
    }
    match (row.field_name.as_deref(), row.handle) {
        (None, 1) if schema.field(support, 1)? == ("bHidden", 4123802426) => {
            Some(FieldValue::Bool(super::super::code(row, 1)? != 0))
        }
        (None, 3) if super::super::code(row, 3)? == 1 => Some(FieldValue::I64(1)),
        (None, 12) if super::super::code(row, 3)? == 3 => Some(FieldValue::I64(3)),
        (Some(WHOLE), u32::MAX)
            if catalog.scope == Scope::Main
                && schema.slot_count(cache)? == 1
                && schema.field(cache, 0)? == ("Break", 814547396)
                && row.bit_count == 9
                && row.raw_bits.as_deref()? == [0, 0] =>
        {
            Some(FieldValue::Str(
                r#"{"method":"Break","arguments":{}}"#.into(),
            ))
        }
        _ => None,
    }
}

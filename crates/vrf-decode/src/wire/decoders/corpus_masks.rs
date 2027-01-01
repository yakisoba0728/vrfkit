#![forbid(unsafe_code)]

//! Additional field-table observations. These scopes belong to the completed
//! packet only. They do not change reflection, overlay or diagnostic admission.

mod arrays;

use crate::wire::{
    RiftTimer,
    capture::{BOMB, SWIFT},
    checks::component,
    enums, reflection, remaining_field_bytes, same_source,
};
use crate::{
    Catalog,
    replicated::value::{self, Value},
};
use vrf_data::{BuildMask, reflection::Bindings};
use vrf_records::{ActorRecord, FieldRecord, FieldValue, PacketSchema};

const READY: &str = "/Script/ShooterGame.ReadyingStateComponent";
const SURRENDER: &str = "/Game/Voting/Surrender/SurrenderVote.SurrenderVote_C";
const REMAKE: &str = "/Game/Voting/Remake/RemakeVoteNew.RemakeVoteNew_C";
const WINDOW: &str = "/Game/Interactable/WindowShield.WindowShield_C_ClassNetCache";
const TRAP: &str = "/Script/ShooterGame.TrapComponent";
const EQUIP: &str = "/Game/Characters/States/Contexts/EquipRequestTransitionContext.EquipRequestTransitionContext_C";
const SPLINE: &str = "/Script/ShooterGame.SplineMovementComponent";
const IRIS: &str =
    "/Game/Characters/Iris/S0/Ability_E/GameObject_Iris_E_Smoke.GameObject_Iris_E_Smoke_C";
const SARGE: &str = "/Game/Characters/Sarge/S0/Ability_MapTargetSmoke/GameObject_Sarge_4_Smoke_ProductionNEW.GameObject_Sarge_4_Smoke_ProductionNEW_C";
const TIMER: &str = "/Script/ShooterGame.SyncedTimerComponent";
const RIFT: &str =
    "/Game/Characters/Rift/Global/Comp_Rift_X_RiftTracker.Comp_Rift_X_RiftTracker_C_ClassNetCache";
const BARRIER: &str = "/Game/Blueprint/SoundBarrier.SoundBarrier_C";
const PLAYER: &str = "/Game/GameModes/_Development/Swiftplay_EndOfRoundCredits/Swiftplay_EoRCredits_PlayerState.Swiftplay_EoRCredits_PlayerState_C";
const GAME: &str = "/Game/GameModes/_Development/Swiftplay_EndOfRoundCredits/Swiftplay_EoRCredits_GameState.Swiftplay_EoRCredits_GameState_C";
const TARGET: &str = "/Script/ShooterGame.MapTargetingStateComponent_ClassNetCache";
const OBSERVER: &str = "/Game/GameModes/Common/BaseObserverPlayerState.BaseObserverPlayerState_C";

const REFRESH: u32 = 3019889415;
const TOTAL: u32 = 4007466311;
const DAMAGE_CAUSER: u32 = 723458155;
const INSTIGATOR: u32 = 1742375094;
const BASE_REGION: u32 = 1114084337;
const POINT_REGION: u32 = 603356211;
const BASE_LIFE: u32 = 3810534704;
const POINT_LIFE: u32 = 1586954979;
const VIEWERS: u32 = 1349268968;

macro_rules! mask {
    ($columns:literal) => {
        const { BuildMask::parse($columns).unwrap() }
    };
}

// In BUILDS order, just the additional scopes. A match still needs the
// physical receiver, declaration, enclosing RPC (if any) and exact payload.
fn candidate(catalog: Catalog, row: &FieldRecord) -> Option<u32> {
    if !row.value.is_none() || row.raw_bits.is_none() {
        return None;
    }
    let crc = row.compatible_checksum?;
    let mask = match (crc, row.group_path.as_ref()) {
        (2657460252, READY) => mask!("---------------B---BCCBC--BBC"),
        (299573704, SURRENDER) => mask!("C-B--B-BB-B--BB-----BBB---C-B"),
        (299573704, REMAKE) => mask!("-------------------BBBB------"),
        (3444119641 | 3282858577, WINDOW) => mask!("M------------------MM-MM---M-"),
        (419838340, TRAP) => mask!("-M-M---M--M--------MMMM---MM-"),
        (1595458491, EQUIP) => mask!("B-----B-B------B----BBBM--BBB"),
        (3720275287, EQUIP) => mask!("B-----B-B------B----BBB---MBB"),
        (1264531017, SPLINE) => mask!("M------------M-----MMMMM---M-"),
        (2250887200, IRIS) => mask!("--------------------------MMM"),
        (2250887200, SARGE) => mask!("--------------------------MM-"),
        (3801553272, TIMER) => mask!("--------------------------CCC"),
        (REFRESH | TOTAL, RIFT) => mask!("----M--------M-M---M-MM---MM-"),
        (3610393292, BARRIER) => mask!("-----------B-----------------"),
        (2260609057, PLAYER) | (1539086331, GAME) => mask!("B----------------------------"),
        (BASE_REGION, SWIFT) => mask!("-------------------MMMM---MMM"),
        (DAMAGE_CAUSER | INSTIGATOR | POINT_LIFE | POINT_REGION, SWIFT) => {
            mask!("-------------------MMMM---MM-")
        }
        (BASE_REGION, BOMB) => mask!("----M-M-------M--------M--M--"),
        (POINT_REGION, BOMB) => mask!("----M-MM------M--------M--M--"),
        (BASE_LIFE, BOMB) => mask!("-------------------M-MM----M-"),
        (3845285, TARGET) => mask!("--------------------MMM------"),
        (VIEWERS, OBSERVER) => mask!("---------------------C-------"),
        _ => return None,
    };
    catalog.admits(mask).then_some(crc)
}

/// Extend only empty columns after the other table projections have run.
/// Actor opens refer to this packet, never to a preceding checkpoint.
pub fn project(
    catalog: Catalog,
    schema: PacketSchema<'_>,
    actors: &[ActorRecord],
    fields: &mut [FieldRecord],
) {
    let Some(first) = fields
        .iter()
        .position(|row| candidate(catalog, row).is_some())
    else {
        return;
    };
    let mut remaining = remaining_field_bytes(fields).min(crate::MAX_TOTAL_PATH_BYTES);
    for i in first..fields.len() {
        let (before, rest) = fields.split_at_mut(i);
        let Some((row, after)) = rest.split_first_mut() else {
            break;
        };
        let Some(crc) = candidate(catalog, row) else {
            continue;
        };
        let value = match crc {
            REFRESH => {
                if let Some(second) = after.first_mut() {
                    timer(catalog, schema, row, second);
                }
                continue;
            }
            TOTAL => continue,
            BASE_LIFE | POINT_LIFE | VIEWERS => {
                arrays::project(catalog, schema, before, row, remaining)
            }
            _ => scalar(catalog, schema, actors, row, crc),
        };
        if let Some(value) = value {
            let Some(free) = remaining.checked_sub(value.as_str().map_or(0, str::len)) else {
                continue;
            };
            remaining = free;
            row.value = value;
        }
    }
}

// Reuse the declaration and payload readers without widening the catalog.
// The temporary death arguments are inherited from ShooterGameState. Both
// receivers use the same native parameter layout, including the icon shift.
fn binding(
    catalog: Catalog,
    schema: PacketSchema<'_>,
    row: &FieldRecord,
    crc: u32,
) -> Option<reflection::Binding> {
    let live = reflection::live(schema, row, schema.declaration(row)?, crc)?;
    let receiver = row.group_path.as_ref();
    let version = catalog.build.version();
    let shared = receiver == SWIFT && matches!(crc, BASE_REGION | POINT_REGION);
    let source = if shared { BOMB } else { receiver };
    let mut bindings = Bindings::Properties
        .by_receiver(crc, source)
        .copied()
        .filter_map(|mut b| {
            if shared {
                b.receiver = SWIFT;
            }
            if matches!(receiver, BOMB | SWIFT) {
                let base = if b.handle == 21 { 30 } else { 38 };
                let slots = base + u32::from(version >= "13.01") + u32::from(version >= "13.10");
                if b.argument?.slots != slots {
                    return None;
                }
            }
            // The original four-slot transition context has no leading slot.
            if receiver == EQUIP && version == "11.06" {
                b.handle = b.handle.checked_sub(1)?;
                b.slots = 4;
            }
            b.matches_live(live).then_some(b)
        });
    let b = bindings.next()?;
    bindings.next().is_none().then_some(b)
}

fn owner(schema: PacketSchema<'_>, actors: &[ActorRecord], row: &FieldRecord) -> Option<()> {
    let actor = row.actor_net_guid;
    let group = row.group_path.as_ref();
    match group {
        WINDOW | BARRIER => (actor & 1 == 1).then_some(()),
        _ if actor & 1 != 0 => None,
        READY => (component(schema, row)? == "ReadyingState").then_some(()),
        TRAP => (component(schema, row)? == "Trap").then_some(()),
        SPLINE => (component(schema, row)? == "SplineMovement").then_some(()),
        TARGET => (component(schema, row)? == "MapTargetingState").then_some(()),
        EQUIP | TIMER => {
            let id = row.object_net_guid?;
            if id & 1 != 0 || schema.guid(id).is_some() {
                return None;
            }
            if group == TIMER {
                let mut opens = actors.iter().filter(|a| {
                    a.event == "open"
                        && a.packet_id == row.packet_id
                        && a.channel_index == row.channel_index
                        && a.actor_net_guid == actor
                });
                if opens.next()?.class_path.as_deref()
                    != Some("/Game/Characters/Paprika/Paprika_PC.Paprika_PC_C")
                    || opens.next().is_some()
                {
                    return None;
                }
            }
            Some(())
        }
        _ => Some(()),
    }
}

fn scalar(
    catalog: Catalog,
    schema: PacketSchema<'_>,
    actors: &[ActorRecord],
    row: &FieldRecord,
    crc: u32,
) -> Option<FieldValue> {
    let b = binding(catalog, schema, row, crc)?;
    owner(schema, actors, row)?;
    let value = value::decode(row.raw_bits.as_deref()?, row.bit_count, b.kind()?).ok()?;
    Some(match value {
        // Swiftplay's byte at 59 is unrelated to the A-D equipment words.
        Value::Code(0) if b.receiver == PLAYER => FieldValue::I64(0),
        Value::Code(n) => {
            let sig = enums::signature(crc)?;
            if !sig.verifies(b.field_name()) || !sig.observed(n) {
                return None;
            }
            FieldValue::I64(n.into())
        }
        Value::Flag(flag) => FieldValue::Bool(flag),
        Value::NetGuid(id)
            if id != 0
                && id & 1 == 0
                && matches!(
                    (crc, row.bit_count),
                    (DAMAGE_CAUSER, 16 | 24) | (INSTIGATOR, 8 | 16)
                ) =>
        {
            FieldValue::I64(id.into())
        }
        // The ordinary positive timer is handled earlier. Preserve the
        // transmitted sentinel as a float, without inferring an expiry.
        Value::F32(t) if b.receiver == TIMER && t == f32::MIN => FieldValue::F64(t.into()),
        Value::F32(t) if b.receiver == GAME && t > 0. => FieldValue::F64(t.into()),
        _ => return None,
    })
}

fn timer(
    catalog: Catalog,
    schema: PacketSchema<'_>,
    first: &mut FieldRecord,
    second: &mut FieldRecord,
) -> Option<()> {
    if candidate(catalog, second)? != TOTAL
        || !same_source(first, second)
        || first.actor_net_guid & 1 != 0
        || component(schema, first)? != "Comp_Rift_X_RiftTracker"
    {
        return None;
    }
    let word = |row: &FieldRecord, crc| {
        binding(catalog, schema, row, crc)?;
        (row.bit_count == 64).then_some(())?;
        row.raw_bits.as_deref()?.try_into().ok()
    };
    let timer = RiftTimer::arguments(word(first, REFRESH)?, word(second, TOTAL)?).ok()?;
    first.value = FieldValue::F64(timer.recharge_end_time);
    second.value = FieldValue::F64(timer.recharge_seconds);
    Some(())
}

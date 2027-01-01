#![forbid(unsafe_code)]

//! Exact dispatch for scalar properties and zero-argument phase commands.
use super::{Field, Issue, SCREEN, Value, owner, targets};
use crate::{
    abilities::phases::loops::{self, BOT, CLOUD},
    counters::declared,
    rpc,
};
use vrf_decode::wire::health;
use vrf_records::{CLASS_NET_CACHE_SUFFIX, FieldRecord, PacketSchema};

const ACTIVATE: &str =
    "/Game/Characters/States/ActivatableActorComponent.ActivatableActorComponent_C";
const FUEL: &str = "/Game/Characters/Components/Comp_AbilityFuelSystem.Comp_AbilityFuelSystem_C";
const CONCUSSABLE: &str =
    "/Game/Characters/Components/Comp_Actor_Concussable.Comp_Actor_Concussable_C";

pub(super) fn smoke(path: &str) -> bool {
    matches!(
        path,
        "/Game/Characters/Iris/S0/Ability_E/GameObject_Iris_E_Smoke.GameObject_Iris_E_Smoke_C"
            | "/Game/Characters/Mage/S0/Ability_E/GameObject_Mage_E_WorldSmoke.GameObject_Mage_E_WorldSmoke_C"
            | "/Game/Characters/Sarge/S0/Ability_MapTargetSmoke/GameObject_Sarge_4_Smoke_ProductionNEW.GameObject_Sarge_4_Smoke_ProductionNEW_C"
            | "/Game/Characters/Smonk/S0/Ability_E/MapTargetSmoke/GameObject_Smonk_NewSmoke.GameObject_Smonk_NewSmoke_C"
            | "/Game/Characters/Smonk/S0/Ability_E/MapTargetSmoke/GameObject_Smonk_NewSmoke_PDS.GameObject_Smonk_NewSmoke_PDS_C"
            | "/Game/Characters/Wraith/S0/Ability_4/Zone_Wraith_4_Smoke.Zone_Wraith_4_Smoke_C"
    )
}
fn wire(path: &str, version: &str) -> bool {
    if version.starts_with("11.") || version.starts_with("12.") {
        matches!(
            path,
            "/Game/Characters/Gumshoe/S0/Ability_E/GameObject_Gumshoe_E_TripWire.GameObject_Gumshoe_E_TripWire_C"
                | "/Game/Characters/Gumshoe/S0/Ability_E/GameObject_Gumshoe_E_TripWire_SecondWire.GameObject_Gumshoe_E_TripWire_SecondWire_C"
        )
    } else {
        matches!(
            path,
            "/Game/Characters/Gumshoe/S0/Ability_4/GameObject_Gumshoe_4_TripWire.GameObject_Gumshoe_4_TripWire_C"
                | "/Game/Characters/Gumshoe/S0/Ability_4/GameObject_Gumshoe_4_TripWire_SecondWire.GameObject_Gumshoe_4_TripWire_SecondWire_C"
        )
    }
}
fn burrow_slot(version: &str) -> Result<u32, Issue> {
    match version {
        "11.06" | "11.08" | "11.09" | "11.10" => Ok(60),
        "12.00" => Ok(62),
        "12.08" | "12.09" | "13.01" | "13.02" | "13.04" | "13.05" | "13.10" | "13.11" => Ok(61),
        _ => Err(Issue::Unsupported),
    }
}
fn command(
    schema: PacketSchema<'_>,
    row: &FieldRecord,
    class: &str,
    field: Field,
) -> Result<Value, Issue> {
    let (handle, name, crc) = match (field, class) {
        (Field::BeginBuildingWall, SCREEN) => (0, "BeginBuildingWall", 3_345_657_838),
        (Field::MulticastBeginDissipate, loops::SLOW) => {
            (1, "MulticastBeginDissipate", 1_395_107_725)
        }
        (Field::DestroySmoke, CLOUD) => (0, "Multicast Destroy Smoke", 4_019_404_296),
        (Field::BeginFadeOut, _) => {
            let handle = match class {
                loops::PHOENIX
                | loops::SARGE
                | loops::DEADEYE
                | "/Game/Characters/Pandemic/S0/Ability_Q/Patch_Pandemic_AcidMolotov_NewMolotov.Patch_Pandemic_AcidMolotov_NewMolotov_C"
                | "/Game/Characters/Cable/S0/Ability_4/Patch_Cable_4_NetToss.Patch_Cable_4_NetToss_C"
                | "/Game/Characters/Cable/S0/Ability_4/Patch_NetToss.Patch_NetToss_C" => 0,
                loops::AGGROBOT
                | "/Game/Characters/Nox/S0/Ability_4/Patch_Nox_BarbedWire.Patch_Nox_BarbedWire_C" => {
                    1
                }
                _ => return Err(Issue::Receiver),
            };
            (handle, "BeginFadeOut", 547_761_716)
        }
        _ => return Err(Issue::Receiver),
    };
    if row.handle != handle
        || row.field_name.as_deref() != Some(name)
        || row.compatible_checksum.is_some()
        || row.group_path.strip_suffix(CLASS_NET_CACHE_SUFFIX) != Some(class)
        || schema.field(&row.group_path, handle) != Some((name, crc))
    {
        return Err(Issue::Declaration);
    }
    owner(schema, row, None)?;
    (row.bit_count == 0
        && row.raw_bits.as_deref().is_none_or(<[u8]>::is_empty)
        && row.value.is_none())
    .then_some(Value::Command)
    .ok_or(Issue::Window)
}

pub(super) fn read(
    schema: PacketSchema<'_>,
    row: &FieldRecord,
    class: &str,
    field: Field,
    version: &str,
) -> Result<Value, Issue> {
    use Field::*;
    let (group, slot, name, crc, component) = match field {
        BeginBuildingWall | DestroySmoke | BeginFadeOut | MulticastBeginDissipate => {
            return command(schema, row, class, field);
        }
        ConcussLevel => (
            CONCUSSABLE,
            4,
            "ConcussLevel",
            1_438_182_650,
            Some("Comp_Actor_Concussable"),
        ),
        IsActivated if class == SCREEN => (
            ACTIVATE,
            2,
            "IsActivated",
            1_939_830_999,
            Some("ActivatableActorComponent"),
        ),
        IsBurrowed if class == BOT => (
            BOT,
            burrow_slot(version)?,
            "IsBurrowed",
            2_671_071_791,
            None,
        ),
        IsArmed if class == BOT => (
            BOT,
            burrow_slot(version)? + 1,
            "IsArmed",
            3_166_326_863,
            None,
        ),
        CurrentFuel | IsFuelDraining => {
            if !matches!(
                class,
                "/Game/Characters/Sprinter/Sprinter_PC.Sprinter_PC_C"
                    | "/Game/Characters/Pandemic/Pandemic_PC.Pandemic_PC_C"
                    | "/Game/Characters/Guide/S0/Ability_4/Ability_Guide_4_Heal.Ability_Guide_4_Heal_C"
            ) {
                return Err(Issue::Receiver);
            }
            let component = Some("Comp_AbilityFuelSystem");
            if field == CurrentFuel {
                (FUEL, 2, "CurrentFuel", 2_364_527_316, component)
            } else {
                (FUEL, 3, "IsFuelDraining", 2_158_500_965, component)
            }
        }
        WallActivated if class == SCREEN => (class, 22, "WallActivated", 1_405_358_241, None),
        Deployed if wire(class, version) => (class, 17, "Deployed", 3_902_815_170, None),
        ProjectileStopped if class == targets::FULL_BEND && targets::paprika(version) => {
            (class, 60, "ProjectileStopped", 3_683_495_701, None)
        }
        ProjectileThrown if class == targets::FULL_BEND && targets::paprika(version) => {
            (class, 61, "ProjectileThrown", 1_709_054_407, None)
        }
        SmokeState if smoke(class) && matches!(version, "13.10" | "13.11" | "china-13.11") => {
            (class, 15, "200", 2_250_887_200, None)
        }
        _ => return Err(Issue::Receiver),
    };
    owner(schema, row, component)?;
    if row.group_path.as_ref() != group || !declared(schema, row, slot, name, crc) {
        return Err(Issue::Declaration);
    }
    match field {
        SmokeState => rpc::raw_byte(row, 3)
            .filter(|&code| code == 1)
            .map(Value::Code),
        CurrentFuel | ConcussLevel => rpc::double(row).map(Value::Scalar),
        _ => health::field_bool(row).ok().map(Value::Flag),
    }
    .ok_or(Issue::Window)
}

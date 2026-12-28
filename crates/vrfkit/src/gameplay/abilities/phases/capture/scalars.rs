//! Direct class and component declarations. A reused handle never
//! selects an anonymous state on its own.
use super::{BOT, CLOUD, Field, Issue, SCREEN, Value, owner, targets};
use crate::{
    FieldRecord, PacketSchema,
    gameplay::{abilities::phases::loops, counters::declared, review::rpc},
    wire::health,
};

const ACTIVATABLE: &str =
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

fn wire(class: &str, version: &str) -> bool {
    if version.starts_with("11.") || version.starts_with("12.") {
        matches!(
            class,
            "/Game/Characters/Gumshoe/S0/Ability_E/GameObject_Gumshoe_E_TripWire.GameObject_Gumshoe_E_TripWire_C"
                | "/Game/Characters/Gumshoe/S0/Ability_E/GameObject_Gumshoe_E_TripWire_SecondWire.GameObject_Gumshoe_E_TripWire_SecondWire_C"
        )
    } else {
        matches!(
            class,
            "/Game/Characters/Gumshoe/S0/Ability_4/GameObject_Gumshoe_4_TripWire.GameObject_Gumshoe_4_TripWire_C"
                | "/Game/Characters/Gumshoe/S0/Ability_4/GameObject_Gumshoe_4_TripWire_SecondWire.GameObject_Gumshoe_4_TripWire_SecondWire_C"
        )
    }
}

pub(in crate::gameplay::abilities::phases) fn burrow_slot(version: &str) -> Option<u32> {
    Some(match version {
        "11.06" | "11.08" | "11.09" | "11.10" => 60,
        "12.00" => 62,
        "12.08" | "12.09" | "13.01" | "13.02" | "13.04" | "13.05" | "13.10" | "13.11" => 61,
        _ => return None,
    })
}

fn command(
    s: PacketSchema<'_>,
    f: &FieldRecord,
    class: &str,
    field: Field,
) -> Result<Value, Issue> {
    let (h, name, crc) = match (field, class) {
        (Field::BeginBuildingWall, SCREEN) => (0, "BeginBuildingWall", 3345657838),
        (Field::MulticastBeginDissipate, loops::SLOW) => (1, "MulticastBeginDissipate", 1395107725),
        (Field::DestroySmoke, CLOUD) => (0, "Multicast Destroy Smoke", 4019404296),
        (Field::BeginFadeOut, path) => {
            let h = match path {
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
            (h, "BeginFadeOut", 547761716)
        }
        _ => return Err(Issue::Receiver),
    };
    if f.handle != h
        || f.field_name.as_deref() != Some(name)
        || f.compatible_checksum.is_some()
        || f.group_path.strip_suffix("_ClassNetCache") != Some(class)
        || s.field(&f.group_path, h) != Some((name, crc))
    {
        return Err(Issue::Declaration);
    }
    owner(s, f, None)?;
    (f.bit_count == 0 && f.raw_bits.as_deref().is_none_or(<[u8]>::is_empty) && f.value.is_none())
        .then_some(Value::Command)
        .ok_or(Issue::Window)
}

fn double(f: &FieldRecord) -> Option<f64> {
    let value = f64::from_le_bytes(f.raw_bits.as_deref()?.try_into().ok()?);
    (f.bit_count == 64
        && value.is_finite()
        && (f.value.is_none() || f.value_f64()?.to_bits() == value.to_bits()))
    .then_some(value)
}

pub(super) fn read(
    s: PacketSchema<'_>,
    f: &FieldRecord,
    class: &str,
    field: Field,
    version: &str,
) -> Result<Value, Issue> {
    let (path, h, name, crc, label) = match field {
        Field::BeginBuildingWall
        | Field::DestroySmoke
        | Field::BeginFadeOut
        | Field::MulticastBeginDissipate => return command(s, f, class, field),
        Field::ConcussLevel => (
            CONCUSSABLE,
            4,
            "ConcussLevel",
            1438182650,
            Some("Comp_Actor_Concussable"),
        ),
        Field::IsActivated if class == SCREEN => (
            ACTIVATABLE,
            2,
            "IsActivated",
            1939830999,
            Some("ActivatableActorComponent"),
        ),
        Field::IsBurrowed | Field::IsArmed if class == BOT => {
            let h = burrow_slot(version).ok_or(Issue::Unsupported)?;
            if field == Field::IsBurrowed {
                (BOT, h, "IsBurrowed", 2671071791, None)
            } else {
                (BOT, h + 1, "IsArmed", 3166326863, None)
            }
        }
        Field::CurrentFuel | Field::IsFuelDraining => {
            if !matches!(
                class,
                "/Game/Characters/Sprinter/Sprinter_PC.Sprinter_PC_C"
                    | "/Game/Characters/Pandemic/Pandemic_PC.Pandemic_PC_C"
                    | "/Game/Characters/Guide/S0/Ability_4/Ability_Guide_4_Heal.Ability_Guide_4_Heal_C"
            ) {
                return Err(Issue::Receiver);
            }
            if field == Field::CurrentFuel {
                (
                    FUEL,
                    2,
                    "CurrentFuel",
                    2364527316,
                    Some("Comp_AbilityFuelSystem"),
                )
            } else {
                (
                    FUEL,
                    3,
                    "IsFuelDraining",
                    2158500965,
                    Some("Comp_AbilityFuelSystem"),
                )
            }
        }
        Field::WallActivated if class == SCREEN => (SCREEN, 22, "WallActivated", 1405358241, None),
        Field::Deployed if wire(class, version) => (class, 17, "Deployed", 3902815170, None),
        Field::ProjectileStopped if class == targets::FULL_BEND && targets::paprika(version) => {
            (class, 60, "ProjectileStopped", 3683495701, None)
        }
        Field::ProjectileThrown if class == targets::FULL_BEND && targets::paprika(version) => {
            (class, 61, "ProjectileThrown", 1709054407, None)
        }
        Field::SmokeState
            if smoke(class) && matches!(version, "13.10" | "13.11" | "china-13.11") =>
        {
            (class, 15, "200", 2250887200, None)
        }
        _ => return Err(Issue::Receiver),
    };
    owner(s, f, label)?;
    if f.group_path.as_ref() != path || !declared(s, f, h, name, crc) {
        return Err(Issue::Declaration);
    }
    match field {
        Field::SmokeState => rpc::raw_byte(f, 3)
            .filter(|&v| v == 1)
            .map(Value::Code)
            .ok_or(Issue::Window),
        Field::CurrentFuel | Field::ConcussLevel => {
            double(f).map(Value::Scalar).ok_or(Issue::Window)
        }
        _ => health::field_bool(f)
            .map(Value::Flag)
            .map_err(|_| Issue::Window),
    }
}

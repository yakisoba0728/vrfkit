#![forbid(unsafe_code)]

//! Exact receiver and slot layouts. Several components share checksums.
use super::{AmmoPool, Receiver, Value};
use crate::{actors::Actors, counters::declared, groups::INFO};
use vrf_decode::{
    reflection::{Decoder, Scope},
    wire::health::{field_bool, field_int},
};
use vrf_records::{FieldRecord, PacketSchema};

const AMMO: &str = "/Script/ShooterGame.AmmoComponent";
const GUN: &str = "/Game/Characters/Components/Comp_Ability_GunAmmoResourceComponent.Comp_Ability_GunAmmoResourceComponent_C";
const EQUIPMENT: &str = "/Script/ShooterGame.EquipmentChargeComponent";
const SIGNATURE: &str = "/Script/ShooterGame.SignatureAbilityResourceComponent";
const READY: &str = "/Script/ShooterGame.ReadyingStateComponent";
const AUTO: &str = "/Script/ShooterGame.AutoEquipTransitionContext";

impl Receiver {
    pub const fn class_path(self) -> &'static str {
        match self {
            Self::OwnerExclusivePlayerInfo => INFO,
            Self::AmmoComponent(_) => AMMO,
            Self::GunAmmoResourceComponent => GUN,
            Self::EquipmentChargeComponent => EQUIPMENT,
            Self::SignatureAbilityResourceComponent => SIGNATURE,
            Self::ReadyingStateComponent => READY,
            Self::AutoEquipTransitionContext => AUTO,
        }
    }
}

pub(super) fn receiver(schema: PacketSchema<'_>, row: &FieldRecord) -> Option<Receiver> {
    use Receiver::*;
    Some(
        match (row.group_path.as_ref(), row.field_name.as_deref()?) {
            (
                INFO,
                "NumDeathStreak"
                | "bLoadoutFinalized"
                | "StartOfRoundMoneyCache"
                | "StartOfRoundLoadoutValueCache"
                | "EndOfRoundBeforeRewardsMoney",
            ) => OwnerExclusivePlayerInfo,
            (AMMO, "AuthResourceAmount") => {
                let pool = match row.object_net_guid.and_then(|id| schema.guid(id)) {
                    Some(("MagazineAmmo", _)) => Some(AmmoPool::Magazine),
                    Some(("ReserveAmmo", _)) => Some(AmmoPool::Reserve),
                    _ => None,
                };
                AmmoComponent(pool)
            }
            (
                GUN,
                "AuthResourceAmount"
                | "ChargesBoughtThisRound"
                | "TotalChargesAllowedToPurchaseThisRound",
            ) => GunAmmoResourceComponent,
            (
                EQUIPMENT,
                "AuthResourceAmount"
                | "ChargesBoughtThisRound"
                | "CurrentTemporaryCharges"
                | "TotalChargesAllowedToPurchaseThisRound"
                | "MaxCharges",
            ) => EquipmentChargeComponent,
            (
                SIGNATURE,
                "AuthResourceAmount"
                | "ChargesBoughtThisRound"
                | "CurrentTemporaryCharges"
                | "TotalChargesAllowedToPurchaseThisRound"
                | "AuthSignatureChargeAmount",
            ) => SignatureAbilityResourceComponent,
            (READY, "AuthEquipSpeed") => ReadyingStateComponent,
            (AUTO, "EquipSource") => AutoEquipTransitionContext,
            _ => return None,
        },
    )
}

pub(super) fn decode(
    actors: &Actors,
    decoder: Decoder,
    schema: PacketSchema<'_>,
    row: &FieldRecord,
    receiver: Receiver,
) -> Option<Value> {
    use Receiver::*;
    let class = actors.class_at(row)?;
    if receiver == OwnerExclusivePlayerInfo {
        if class != INFO || row.object_net_guid.is_some() {
            return None;
        }
    } else {
        // The auto-equip context can be an unregistered dynamic object.
        let id = row.object_net_guid?;
        if id == 0
            || id & 1 != 0
            || id == row.actor_net_guid
            || actors.get(id).is_some()
            || schema
                .guid(id)
                .is_some_and(|(_, outer)| outer != Some(row.actor_net_guid))
        {
            return None;
        }
    }
    if matches!(
        receiver,
        ReadyingStateComponent | AutoEquipTransitionContext
    ) {
        // The analytics binding checks the measured branch, component,
        // slot count, checksum and three- or four-bit window.
        let codes = decoder.analytics(schema, row, Scope::Main)?.ok()?;
        let [code] = codes.as_slice() else {
            return None;
        };
        let raw = u8::try_from(code.raw).ok()?;
        return match code.compatible_checksum {
            3_151_779_304 => Some(Value::AuthEquipSpeed(raw)),
            107_481_604 => Some(Value::EquipSource(raw)),
            _ => None,
        };
    }
    let shift = if decoder.build().version() <= "12.03" {
        3
    } else {
        0
    };
    let slots = match receiver {
        OwnerExclusivePlayerInfo => 53 + shift,
        AmmoComponent(_) => 6,
        EquipmentChargeComponent | GunAmmoResourceComponent => 9,
        SignatureAbilityResourceComponent => 11,
        _ => return None,
    };
    if schema.slot_count(&row.group_path) != Some(slots) {
        return None;
    }
    let name = row.field_name.as_deref()?;
    let check = |handle, crc| declared(schema, row, handle, name, crc);
    let int = || field_int(row).ok();
    Some(match name {
        "NumDeathStreak" if check(15 + shift, 1_425_653_254) => Value::NumDeathStreak(int()?),
        "bLoadoutFinalized" if check(35 + shift, 3_566_035_942) => {
            Value::LoadoutFinalized(field_bool(row).ok()?)
        }
        "StartOfRoundMoneyCache" if shift == 3 && check(19, 2_290_153_656) => {
            Value::StartOfRoundMoneyCache(int()?)
        }
        "StartOfRoundLoadoutValueCache" if shift == 3 && check(20, 3_549_149_446) => {
            Value::StartOfRoundLoadoutValueCache(int()?)
        }
        "EndOfRoundBeforeRewardsMoney" if check(34 + shift, 3_193_971_073) => {
            Value::EndOfRoundBeforeRewardsMoney(int()?)
        }
        "CurrentTemporaryCharges" if check(6, 3_985_094_246) => {
            Value::CurrentTemporaryCharges(int()?)
        }
        "ChargesBoughtThisRound" if check(5, 3_155_560_253) => {
            Value::ChargesBoughtThisRound(int()?)
        }
        "MaxCharges" if check(3, 1_692_235_569) => Value::MaxCharges(int()?),
        "TotalChargesAllowedToPurchaseThisRound" if check(7, 3_388_344_896) => {
            Value::TotalChargesAllowedToPurchaseThisRound(int()?)
        }
        "AuthSignatureChargeAmount" if check(9, 1_533_792_624) => {
            Value::AuthSignatureChargeAmount(int()?)
        }
        "AuthResourceAmount" if check(2, 4_065_072_363) => Value::AuthResourceAmount(int()?),
        _ => return None,
    })
}

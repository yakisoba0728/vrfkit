#![forbid(unsafe_code)]

//! Build-specific layouts. An invalid write masks the previous value,
//! including when the enclosing component or the live declaration disagrees.
use super::{Member, requests};
use crate::{Inventory, actors::Actors, classes::Asset, counters::declared, rpc};
use vrf_decode::wire::health;
use vrf_records::{FieldRecord, PacketSchema};

pub(super) use crate::custody::{GROUND, PROJECTILE as FLIGHT};
pub(super) const DECOY: &str =
    "/Game/Characters/Stealth/S0/Ability_4/Pawn_Stealth_4_Decoy_V2.Pawn_Stealth_4_Decoy_V2_C";
pub(super) const PASSIVE: &str = "/Game/Characters/Paprika/S0/Passive/Ability_Paprika_Passive_Telekinesis.Ability_Paprika_Passive_Telekinesis_C";
pub(super) const PURCHASE: &str = "/Script/ShooterGame.PurchasedItemComponent";
pub(super) const TEAM: &str = "/Script/ShooterGame.BombTeamComponent";
pub(super) const MONEY: &str = "/Script/ShooterGame.MoneyManagementComponent";

pub(super) fn gun(path: &str) -> Option<(&'static str, u8)> {
    match Asset::identify(path)? {
        Asset::Primary(name) => Some((name, 0)),
        Asset::Sidearm(name) => Some((name, 1)),
        _ => None,
    }
}

fn object(f: &FieldRecord) -> Option<u32> {
    f.object_net_guid
        .filter(|&id| id != 0 && id & 1 == 0 && id != f.actor_net_guid)
}
pub(super) fn owned(schema: PacketSchema<'_>, f: &FieldRecord, label: &str) -> bool {
    object(f).is_some_and(|id| schema.guid(id) == Some((label, Some(f.actor_net_guid))))
}
pub(super) fn component(
    actors: &Actors,
    schema: PacketSchema<'_>,
    f: &FieldRecord,
    label: &str,
) -> bool {
    object(f).is_some_and(|id| {
        actors.get(id).is_none()
            && schema.guid(id).is_none_or(|(name, parent)| {
                name == label && parent.is_none_or(|actor| actor == f.actor_net_guid)
            })
    })
}

fn restriction(version: &str) -> u32 {
    if version > "12.08" {
        55
    } else if version > "11.08" && version <= "11.11" {
        58
    } else {
        57
    }
}
fn placed(schema: PacketSchema<'_>, id: u32) -> Option<u32> {
    if id & 1 == 0 {
        return Some(id);
    }
    let (name, Some(level)) = schema.guid(id)? else {
        return None;
    };
    let ("PersistentLevel", Some(world)) = schema.guid(level)? else {
        return None;
    };
    let (map, Some(outer)) = schema.guid(world)? else {
        return None;
    };
    let (package, None) = schema.guid(outer)? else {
        return None;
    };
    (!name.is_empty()
        && !map.is_empty()
        && (level & world & outer & 1) != 0
        && package.starts_with("/Game/Maps/")
        && package.rsplit('/').next() == Some(map))
    .then_some(id)
}

#[derive(Clone, Copy)]
pub(super) struct Field(pub Member, pub u32, pub &'static str, pub u32);
impl Field {
    pub fn actor(path: &str, h: u32, version: &str) -> Option<Self> {
        use Member::*;
        let flight = 15 + u32::from(version > "11.10");
        let (member, name, crc) = match (path, h) {
            (FLIGHT, n) if n == flight => (FlightItem, "MyEquippable_0", 3_821_026_743),
            (FLIGHT, 14 | 15) | (GROUND, 17) => (Silent, "bIsSilentDrop", 3_219_112_714),
            (GROUND, 15) => (GroundItem, "MyEquippable", 1_963_593_980),
            (GROUND, 16) => (LastOwner, "LastOwner", 1_947_103_186),
            (PASSIVE, 58) => (Creator, "CreatedByCharacter", 2_035_145_197),
            (PASSIVE, 59) => (UsableTarget, "UsableTarget", 3_870_250_942),
            (PASSIVE, 61) => (Pulled, "PulledEquippable", 3_530_381_729),
            (_, 11) if path == PASSIVE || gun(path).is_some() => (Owner, "Owner", 1_022_089_157),
            (_, 13) if path == PASSIVE || gun(path).is_some() => {
                (Instigator, "Instigator", 220_456_479)
            }
            (_, 4) if gun(path).is_some() => (Attachment, "AttachParent", 3_846_863_854),
            (_, 14) if gun(path).is_some() => (Persistent, "bInPersistentData", 4_104_327_948),
            (_, n) if n == restriction(version) && gun(path).is_some() => {
                (Restriction, "PreventPickupCharacter", 1_492_247_966)
            }
            _ => return None,
        };
        Some(Self(member, h, name, crc))
    }
    pub fn inventory(h: u32, version: &str) -> Option<Self> {
        let hand = 21 + u32::from(version >= "13.09");
        let legacy = 28 + u32::from(version > "12.03") + u32::from(version >= "13.09");
        Some(match h {
            2 | 3 => Self(
                Member::ItemSlot((h - 2) as u8),
                h,
                "ItemSlots",
                Inventory::slot_checksum((h - 2) as usize)?,
            ),
            _ if h == hand => Self(Member::Hand, h, "NewCurrentEquippable", 3_387_035_138),
            _ if h == legacy => Self(Member::LegacyHand, h, "CurrentEquippable", 1_729_235_497),
            _ => return None,
        })
    }
    pub fn purchase(h: u32) -> Option<Self> {
        use Member::*;
        let (member, name, crc) = match h {
            2 => (Purchaseable, "Purchaseable", 1_335_589_074),
            3 => (Session, "bIsCurrentSessionPurchase", 813_917_227),
            4 => (Buyer, "PurchasingPlayerState", 1_171_100_612),
            5 => (
                TransactionSource,
                "PurchasableTransactionSource",
                2_048_697_847,
            ),
            _ => return None,
        };
        Some(Self(member, h, name, crc))
    }
    pub fn value(self, schema: PacketSchema<'_>, f: &FieldRecord) -> Option<u32> {
        use Member::*;
        if !declared(schema, f, self.1, self.2, self.3) {
            return None;
        }
        match self.0 {
            Silent | Persistent | Session => health::field_bool(f).ok().map(u32::from),
            TransactionSource => rpc::raw_byte(f, 5).map(u32::from),
            Team => rpc::raw_byte(f, 8).filter(|&n| n < 2).map(u32::from),
            UsableTarget => placed(schema, health::field_guid(f).ok()?),
            Purchaseable => health::field_guid(f)
                .ok()
                .filter(|&v| requests::asset(schema, v)),
            _ => health::field_guid(f).ok().filter(|&v| v & 1 == 0),
        }
    }
}

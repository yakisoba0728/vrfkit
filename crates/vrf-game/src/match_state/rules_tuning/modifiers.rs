#![forbid(unsafe_code)]

//! A replicated setting, a per-player edit and a notification are separate
//! pieces of evidence. In particular an omitted NewValue is not false.

use super::{Array, Packet, Refusal, Value};
use crate::groups;
use vrf_data::Scope;
use vrf_decode::{
    FTextTree, Route, Value as Wire,
    replicated::delta::{self, Delta, Field, Layout, Resize},
    wire::{
        corpus_1311_expansion,
        health::{field_bool, field_guid},
        reflection::{ArgumentSource, Kind, MemberValue, ModifierChange, Value as Scalar},
    },
};
use vrf_records::{CLASS_NET_CACHE_SUFFIX, FieldRecord, FieldValue};

const PREFIX: &str = "/Game/GameModes/Modifiers/";
const MANAGER: &str = "/Game/GameModes/Bomb/BombModifierManager.BombModifierManager_C";
const CHANGED: &str = "ClientNotifyValueChanged";
const TRIGGERED: &str = "ClientNotifyTriggered";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Flag {
    IgnoreShoppingRestrictions,
    InfiniteAbilities,
    InfiniteAmmo,
    InfiniteMoney,
    InfiniteReserve,
    MatchTimerPaused,
    StoreEnabled,
}

impl Flag {
    pub(super) fn from_crc(crc: u32) -> Option<Self> {
        Some(match crc {
            1_500_162_287 => Self::IgnoreShoppingRestrictions,
            3_590_220_532 => Self::InfiniteAbilities,
            3_676_205_479 => Self::InfiniteAmmo,
            3_556_173_634 => Self::InfiniteMoney,
            4_288_421_792 => Self::InfiniteReserve,
            3_295_680_208 => Self::MatchTimerPaused,
            2_088_896_265 => Self::StoreEnabled,
            _ => return None,
        })
    }

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::IgnoreShoppingRestrictions => "bIsIgnoreShoppingRestrictionsEnabled",
            Self::InfiniteAbilities => "bIsInfiniteAbilitiesEnabled",
            Self::InfiniteAmmo => "bIsInfiniteAmmoEnabled",
            Self::InfiniteMoney => "bIsInfiniteMoneyEnabled",
            Self::InfiniteReserve => "bIsInfiniteReserveEnabled",
            Self::MatchTimerPaused => "bIsMatchTimerPaused",
            Self::StoreEnabled => "bIsStoreEnabled",
        }
    }

    pub(super) fn read(self, packet: &Packet<'_>, row: &FieldRecord) -> Result<Value, Refusal> {
        let path = row.group_path.as_ref();
        packet.actor(row, path)?;
        let value = if path == groups::SKIRMISH_STATE {
            let schema = packet.rows.schema;
            if packet.decoder.build().version() != "13.11"
                || schema.slot_count(path) != Some(130)
                || !matches!(
                    (self, row.handle),
                    (Self::StoreEnabled, 65)
                        | (Self::InfiniteReserve, 68)
                        | (Self::InfiniteMoney, 69)
                )
            {
                return Err(Refusal::Scope);
            }
            if row.field_name.as_deref() != Some(self.name()) || schema.declaration(row).is_none() {
                return Err(Refusal::Declaration);
            }
            field_bool(row).map_err(|_| Refusal::Payload)?
        } else {
            let Scalar::Flag(value) = packet.scalar(row)?.value else {
                return Err(Refusal::Payload);
            };
            value
        };
        Ok(Value::Flag { flag: self, value })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Modifier {
    CharacterChange,
    EndGamePhase,
    GhostInput,
    IgnoreShoppingRestrictions,
    InfiniteAbilities,
    InfiniteAmmo,
    InfiniteMoney,
    InfiniteReserve,
    MegamapPingsInWorld,
    ToggleMatchTimer,
}

fn receiver(packet: &Packet<'_>, row: &FieldRecord, class: &str) -> Result<Modifier, Refusal> {
    let (name, leaf) = class
        .strip_prefix(PREFIX)
        .and_then(|p| p.split_once('.'))
        .ok_or(Refusal::Receiver)?;
    if leaf.strip_suffix("_C") != Some(name) || packet.actors.class_at(row) != Some(MANAGER) {
        return Err(Refusal::Receiver);
    }
    packet.component(row, name)?;
    Ok(match name {
        "CharacterChangeModifier" => Modifier::CharacterChange,
        "EndGamePhaseModifier" => Modifier::EndGamePhase,
        "GhostInputModifier" => Modifier::GhostInput,
        "IgnoreShoppingRestrictionsModifier" => Modifier::IgnoreShoppingRestrictions,
        "InfiniteAbilitiesModifier" => Modifier::InfiniteAbilities,
        "InfiniteAmmoModifier" => Modifier::InfiniteAmmo,
        "InfiniteMoneyModifier" => Modifier::InfiniteMoney,
        "InfiniteReserveModifier" => Modifier::InfiniteReserve,
        "MegamapPingsInWorldModifier" => Modifier::MegamapPingsInWorld,
        "ToggleMatchTimerModifier" => Modifier::ToggleMatchTimer,
        _ => return Err(Refusal::Receiver),
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Enablement {
    /// A transmitted null reference is Some(0). Omitted members are None.
    pub player_net_guid: Option<u32>,
    pub enabled: Option<bool>,
}

pub(super) fn players(packet: &Packet<'_>, row: &FieldRecord) -> Result<Value, Refusal> {
    if packet.scope != Scope::Checkpoint {
        return Err(Refusal::Scope);
    }
    let modifier = receiver(packet, row, &row.group_path)?;
    let delta = if modifier == Modifier::GhostInput && packet.decoder.build().version() == "13.11" {
        ghost_players(packet, row)?
    } else {
        packet.array(row)?.delta
    };
    let mut edits = Vec::with_capacity(delta.edits.len());
    for edit in delta.edits {
        let mut entry = Enablement {
            player_net_guid: None,
            enabled: None,
        };
        for member in edit.members {
            match (member.field.compatible_checksum, member.value) {
                (3_393_589_025 | 3_577_277_474, MemberValue::Scalar(Scalar::NetGuid(id)))
                    if id & 1 == 0 =>
                {
                    entry.player_net_guid = Some(id)
                }
                (1_867_398_436 | 2_965_557_812, MemberValue::Scalar(Scalar::Flag(value))) => {
                    entry.enabled = Some(value)
                }
                _ => return Err(Refusal::Payload),
            }
        }
        edits.push((edit.index, entry));
    }
    Ok(Value::EnabledForPlayerList {
        modifier,
        players: Array {
            capacity: delta.capacity,
            edits,
        },
    })
}

// The extra global 13.11 GhostInput receiver uses the literal member
// spelling. Do not extend the old generated-name mask to this build.
fn ghost_players(packet: &Packet<'_>, row: &FieldRecord) -> Result<Delta, Refusal> {
    let schema = packet.rows.schema;
    let group = row.group_path.as_ref();
    if row.handle != 2
        || schema.slot_count(group) != Some(7)
        || schema.field(group, 3) != Some(("Player", 3_577_277_474))
        || schema.field(group, 4) != Some(("bIsEnabled", 2_965_557_812))
    {
        return Err(Refusal::Declaration);
    }
    if !row.value.is_none() {
        return Err(Refusal::Payload);
    }
    delta::decode(
        row.raw_bits.as_deref().ok_or(Refusal::Payload)?,
        row.bit_count,
        Field {
            handle: 2,
            compatible_checksum: super::ENABLED,
        },
        Resize::RequireEdits,
        |_, handle| match handle {
            3 => Some((3_577_277_474, Layout::Scalar(Kind::NetGuid))),
            4 => Some((2_965_557_812, Layout::Scalar(Kind::Flag))),
            _ => None,
        },
    )
    .map_err(|_| Refusal::Payload)
}

#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum Change {
    Boolean(Option<bool>),
    Choice(Box<FTextTree>),
    Triggered,
}

#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Notification {
    pub modifier: Modifier,
    pub calling_player_net_guid: u32,
    pub argument_source: ArgumentSource,
    pub change: Change,
}

/// An individually validated argument where no complete RPC was captured.
/// Adjacent rows alone cannot prove a call boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Argument {
    CallingPlayer(u32),
    NewValue(bool),
}

pub(super) fn notification(
    packet: &Packet<'_>,
    index: usize,
) -> Option<(&'static str, Result<Value, Refusal>)> {
    let row = &packet.rows.fields[index];
    if row.handle != 0 || !row.group_path.starts_with(PREFIX) {
        return None;
    }
    let class = row.group_path.strip_suffix(CLASS_NET_CACHE_SUFFIX)?;
    let name = match row.field_name.as_deref()?.split('.').next()? {
        CHANGED => CHANGED,
        TRIGGERED => TRIGGERED,
        _ => return None,
    };
    let wire = packet.rows.wire_at(index);
    if wire.is_some_and(|item| item.fields.start != index) {
        return None;
    }
    let result = receiver(packet, row, class).and_then(|modifier| {
        if packet.scope != Scope::Main {
            return Err(Refusal::Scope);
        }
        let Some(item) = wire else {
            if modifier == Modifier::GhostInput && packet.decoder.build().version() == "13.11" {
                return ghost_argument(packet, row, modifier);
            }
            return Err(Refusal::Wire);
        };
        let Ok(Wire::DeclaredRpc(call)) = &item.value else {
            return Err(Refusal::Wire);
        };
        let method = call.method;
        if item.route != Route::DeclaredRpc
            || method.receiver != row.group_path.as_ref()
            || method.name != name
            || method.handle != row.handle
            || packet.rows.schema.field(method.receiver, method.handle)
                != Some((name, method.compatible_checksum))
            || !packet.decoder.catalog(packet.scope).admits(method.coverage)
        {
            return Err(Refusal::Declaration);
        }
        let (calling_player_net_guid, change) = match call.modifier_change() {
            Some(ModifierChange::Boolean {
                calling_player,
                new_value,
            }) => (calling_player, Change::Boolean(new_value)),
            Some(ModifierChange::Choice {
                calling_player,
                selected_display_name,
            }) => (
                calling_player,
                Change::Choice(Box::new(selected_display_name.clone())),
            ),
            None if name == TRIGGERED => {
                let Some(Scalar::NetGuid(id)) = call.scalar(0) else {
                    return Err(Refusal::Payload);
                };
                (*id, Change::Triggered)
            }
            _ => return Err(Refusal::Payload),
        };
        Ok(Value::Notification(Notification {
            modifier,
            calling_player_net_guid,
            argument_source: call.argument_source,
            change,
        }))
    });
    Some((name, result))
}

// The extended 13.11 reflection reader validates these two arguments,
// but its declaration is not a complete-call route on this build.
fn ghost_argument(
    packet: &Packet<'_>,
    row: &FieldRecord,
    modifier: Modifier,
) -> Result<Value, Refusal> {
    let mut projected = row.clone();
    projected.value = FieldValue::None;
    corpus_1311_expansion::Projector::new(packet.decoder.build(), packet.scope).packet(
        packet.rows.schema,
        &[],
        std::slice::from_mut(&mut projected),
    );
    let argument = match row.compatible_checksum {
        Some(1_044_773_357) => {
            let id = field_guid(row).map_err(|_| Refusal::Payload)?;
            if projected.value_i64() != Some(id.into()) {
                return Err(Refusal::Declaration);
            }
            Argument::CallingPlayer(id)
        }
        Some(2_686_166_430) => {
            let flag = field_bool(row).map_err(|_| Refusal::Payload)?;
            if projected.value_bool() != Some(flag) {
                return Err(Refusal::Declaration);
            }
            Argument::NewValue(flag)
        }
        _ => return Err(Refusal::Declaration),
    };
    Ok(Value::ModifierArgument { modifier, argument })
}

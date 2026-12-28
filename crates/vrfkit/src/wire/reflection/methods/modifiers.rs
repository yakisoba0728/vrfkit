//! A measured exception to uniquely named parameter groups. Two inherited
//! Boolean signatures agree. The choice signature has a distinct FText.
//! Never infer a declaring parent from class-name similarities or row order.

use super::{Decoder, Error, Method, MethodCall, ParameterGroup, Value};
use crate::{FieldRecord, PacketSchema};
use vrf_decode::FTextTree;
use vrf_schema::property_checksum;

const INPUT: &str = "/Game/GameModes/Modifiers/BaseBoolInputModifier.BaseBoolInputModifier_C:ClientNotifyValueChanged";
const BOOLEAN: &str =
    "/Game/GameModes/Modifiers/BaseBoolModifier.BaseBoolModifier_C:ClientNotifyValueChanged";
const CHOICE: &str =
    "/Game/GameModes/Modifiers/BaseChoicesModifier.BaseChoicesModifier_C:ClientNotifyValueChanged";
pub(super) const GHOST: &str =
    "/Game/GameModes/Modifiers/GhostInputModifier.GhostInputModifier_C_ClassNetCache";
pub(super) const CHANGE: &str =
    "/Game/GameModes/Modifiers/CharacterChangeModifier.CharacterChangeModifier_C_ClassNetCache";
const PLAYER: (&str, u32) = ("CallingPlayer", 1_044_773_357);
const FLAG: (&str, u32) = ("NewValue", 2_686_166_430);
const TEXT: (&str, u32) = ("SelectedDisplayName", 1_039_992_496);

const _: () = {
    assert!(matches!(
        property_checksum(PLAYER.0, "AAresPlayerStateBase*", 0),
        Some(1_044_773_357)
    ));
    assert!(matches!(
        property_checksum(FLAG.0, "bool", 0),
        Some(2_686_166_430)
    ));
    assert!(matches!(
        property_checksum(TEXT.0, "FText", 0),
        Some(1_039_992_496)
    ));
};

/// How the argument names in a checked call were established.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ArgumentSource {
    /// The original row labels and declarations were sufficient.
    Named,
    /// The original rows carry handle placeholders. Another Boolean
    /// declaration, when present here, agrees with the group's full layout.
    /// The wire does not distinguish the two possible declaring classes.
    Handles { agreeing: Option<ParameterGroup> },
}

/// A modifier's transmitted value. An omitted flag is distinct from false.
/// The caller is a stream-local player-state reference.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ModifierChange<'a> {
    Boolean {
        calling_player: u32,
        new_value: Option<bool>,
    },
    Choice {
        calling_player: u32,
        selected_display_name: &'a FTextTree,
    },
}

impl MethodCall {
    /// Read a ClientNotifyValueChanged argument pair across both layouts.
    #[must_use]
    pub fn modifier_change(&self) -> Option<ModifierChange<'_>> {
        if self.method.name != "ClientNotifyValueChanged" {
            return None;
        }
        let Value::NetGuid(calling_player) = *self.scalar(0)? else {
            return None;
        };
        Some(match self.scalar(1) {
            None => ModifierChange::Boolean {
                calling_player,
                new_value: None,
            },
            Some(Value::Flag(v)) => ModifierChange::Boolean {
                calling_player,
                new_value: Some(*v),
            },
            Some(Value::Text(t)) => ModifierChange::Choice {
                calling_player,
                selected_display_name: t,
            },
            _ => return None,
        })
    }
}

fn present(s: PacketSchema<'_>, path: &str, second: (&str, u32)) -> bool {
    s.slot_count(path) == Some(3)
        && s.field(path, 0) == Some(PLAYER)
        && s.field(path, 1) == Some(second)
        && s.field(path, 2).is_none()
}

pub(super) fn handle_only(d: Decoder, receiver: &str) -> bool {
    matches!(receiver, GHOST | CHANGE) && Some(d) == Decoder::for_version("13.01")
}

pub(super) fn source(
    d: Decoder,
    s: PacketSchema<'_>,
    first: &FieldRecord,
    method: &Method,
    group: ParameterGroup,
    supplied: Option<&str>,
) -> Result<ArgumentSource, Error> {
    if !handle_only(d, method.receiver) {
        return (supplied == Some(group.path))
            .then_some(ArgumentSource::Named)
            .ok_or(Error::Declaration);
    }
    let object = first.object_net_guid.ok_or(Error::Declaration)?;
    let choice = method.receiver == CHANGE;
    let component = if choice {
        "CharacterChangeModifier"
    } else {
        "GhostInputModifier"
    };
    if supplied.is_some()
        || group.path != if choice { CHOICE } else { INPUT }
        || (object | first.actor_net_guid) & 1 != 0
        || s.guid(object) != Some((component, Some(first.actor_net_guid)))
        || !present(s, INPUT, FLAG)
        || !present(s, BOOLEAN, FLAG)
        || ((choice || s.slot_count(CHOICE).is_some()) && !present(s, CHOICE, TEXT))
        || s.0.groups().iter().any(|g| {
            g.path.ends_with(":ClientNotifyValueChanged")
                && !matches!(g.path.as_str(), INPUT | BOOLEAN | CHOICE)
        })
    {
        return Err(Error::Declaration);
    }
    Ok(ArgumentSource::Handles {
        agreeing: (!choice).then_some(ParameterGroup {
            path: BOOLEAN,
            slots: 3,
        }),
    })
}

pub(super) fn placeholder(row: &FieldRecord, handle: u32) -> bool {
    row.compatible_checksum.is_none()
        && row.value.is_none()
        && matches!(
            (handle, row.field_name.as_deref()),
            (0, Some("ClientNotifyValueChanged._h0")) | (1, Some("ClientNotifyValueChanged._h1"))
        )
}

pub(super) fn accepts(name: &str, width: u32, value: &Value) -> bool {
    match (name, width, value) {
        ("CallingPlayer", 8, Value::NetGuid(n)) => *n != 0 && n & 1 == 0,
        ("NewValue", 1, Value::Flag(_)) => true,
        ("SelectedDisplayName", 689 | 713, Value::Text(t)) => {
            matches!(t.as_ref(), FTextTree::StringTable {flags:0,table,key}
                if table.number==0 && !table.name.is_empty() && !key.is_empty()
                && !table.name.contains('\0') && !key.contains('\0'))
        }
        _ => false,
    }
}

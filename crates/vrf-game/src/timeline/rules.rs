#![forbid(unsafe_code)]

//! Keep numeric settings, sparse indices and individual refusals. The
//! standalone reader also retains private tag, class and localized text.

use crate::rules_tuning::{
    self as rules, Argument, Array, Enablement, Flag, Modifier, Position, Refusal,
};
use vrf_decode::wire::AbilityTuningValues;

/// A setting or call at its original main-stream position.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct RuleObservation {
    pub position: Position,
    /// Declaration from the static decoder catalog.
    pub field: &'static str,
    pub value: Result<RuleValue, Refusal>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum RuleChange {
    Boolean(Option<bool>),
    /// A choice was observed. Its display text is private.
    Choice,
    Triggered,
}

#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum RuleValue {
    AbilityTunings(Array<AbilityTuningValues>),
    RuntimeRadius(f32),
    GameRuleBoolValues(Array<u8>),
    GameFeatureToggleValues(Array<u8>),
    GameFeatureFloatConfig {
        index: u32,
        value: f32,
    },
    Flag {
        flag: Flag,
        value: bool,
    },
    EnabledForPlayerList {
        modifier: Modifier,
        players: Array<Enablement>,
    },
    Notification {
        modifier: Modifier,
        calling_player_net_guid: u32,
        change: RuleChange,
    },
    ModifierArgument {
        modifier: Modifier,
        argument: Argument,
    },
}

impl From<rules::Value> for RuleValue {
    fn from(value: rules::Value) -> Self {
        use rules::Value::*;
        match value {
            AbilityTunings(array) => Self::AbilityTunings(Array {
                capacity: array.capacity,
                edits: array
                    .edits
                    .into_iter()
                    .map(|(index, tuning)| (index, tuning.values))
                    .collect(),
            }),
            RuntimeRadius(v) => Self::RuntimeRadius(v),
            GameRuleBoolValues(array) => Self::GameRuleBoolValues(array),
            GameFeatureToggleValues(array) => Self::GameFeatureToggleValues(array),
            GameFeatureFloatConfig { index, value } => {
                Self::GameFeatureFloatConfig { index, value }
            }
            Flag { flag, value } => Self::Flag { flag, value },
            EnabledForPlayerList { modifier, players } => {
                Self::EnabledForPlayerList { modifier, players }
            }
            Notification(call) => Self::Notification {
                modifier: call.modifier,
                calling_player_net_guid: call.calling_player_net_guid,
                change: match call.change {
                    rules::Change::Boolean(value) => RuleChange::Boolean(value),
                    rules::Change::Choice(_) => RuleChange::Choice,
                    rules::Change::Triggered => RuleChange::Triggered,
                },
            },
            ModifierArgument { modifier, argument } => {
                Self::ModifierArgument { modifier, argument }
            }
        }
    }
}

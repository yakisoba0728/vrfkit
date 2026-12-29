//! Typed views of explicit writes. None means a missing member in this
//! edit. A transmitted zero, including a null reference, remains present.

use super::{ArrayUpdate, Delta, Edit, Field, MemberValue, Name, Value};
use vrf_decode::FVector;

/// Measured arrays with one 3D point per written element.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Path {
    Current,
    Rewind,
    Initial,
    Trajectory,
    PlayerTrajectory,
    PatchLocations,
    WorldLocation,
}

/// A non-finite patch has an index and no usable coordinate. The exact
/// source range is still available as an opaque member in the delta.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Point {
    pub index: u32,
    pub coordinates: Option<FVector>,
}

/// A supplied float, vector or object parameter. The tag is an index in
/// the current stream. Resolve it with the packet's gameplay tag table.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EffectWrite<T> {
    pub index: u32,
    pub tag_index: Option<u32>,
    pub value: Option<T>,
}

/// Position and reference in an explicit death-alarm edit.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpottedCharacter {
    pub index: u32,
    pub character: Option<u32>,
    pub position: Option<FVector>,
}

/// Game rule storage uses bytes, including the array named GameRuleBoolValues.
/// No rule names or truth values are inferred from the array indices.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Rule {
    GameRule(u8),
    Feature(u8),
    VoteClass(u32),
    BombRewardStack(i32),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SlowTime {
    pub index: u32,
    pub goal: Option<f32>,
    pub remaining: Option<f32>,
    pub speed: Option<f32>,
    pub requestor: Option<u32>,
}

/// A legacy slot modifier component reference or an inline edit.
/// An omitted compatibility code is independent of an explicit zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlotModifierWrite {
    pub index: u32,
    pub component: Option<u32>,
    pub target_slot: Option<u8>,
    pub added_compatibility: Option<u8>,
}

/// Raw RoundInfos entries. Start values can be placeholder zeroes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoundBalance {
    pub index: u32,
    pub round: Option<i32>,
    pub start_money: Option<i32>,
    pub start_loadout: Option<i32>,
    pub end_money: Option<i32>,
    pub end_loadout: Option<i32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LevelStatus<'a> {
    pub index: u32,
    pub package: Option<&'a Name>,
    pub lod_index: Option<i32>,
    pub loaded: Option<bool>,
    pub visible: Option<bool>,
    pub block_on_load: Option<bool>,
    pub block_on_unload: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ProjectilePoint {
    pub index: u32,
    pub timestamp: Option<f32>,
    pub location: Option<FVector>,
    pub velocity: Option<FVector>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Levitation {
    pub index: u32,
    pub player: Option<u32>,
    pub start: Option<FVector>,
    pub floor: Option<FVector>,
}

fn scalar(edit: &Edit, crc: u32) -> Option<&Value> {
    edit.members.iter().find_map(|m| match &m.value {
        MemberValue::Scalar(v) if m.field.compatible_checksum == crc => Some(v),
        _ => None,
    })
}

fn nested(edit: &Edit, crc: u32) -> Option<&Delta> {
    edit.members.iter().find_map(|m| match &m.value {
        MemberValue::Array(d) if m.field.compatible_checksum == crc => Some(d),
        _ => None,
    })
}

macro_rules! member {
    ($edit:expr, $crc:literal, $variant:ident) => {
        match scalar($edit, $crc) {
            Some(Value::$variant(v)) => Some(*v),
            _ => None,
        }
    };
}

mod casts;
pub use casts::{AffectedTarget, CastEffect, CastWrite};
mod rounds;
pub use rounds::{RoundWrite, TeamWrite};

impl ArrayUpdate {
    pub fn effect_floats(&self) -> Option<impl ExactSizeIterator<Item = EffectWrite<f32>> + '_> {
        (self.binding.compatible_checksum == 1776347100).then(|| {
            self.delta.edits.iter().map(|e| EffectWrite {
                index: e.index,
                tag_index: member!(e, 2145146086, Packed),
                value: member!(e, 3654548506, F32),
            })
        })
    }

    pub fn effect_vectors(
        &self,
    ) -> Option<impl ExactSizeIterator<Item = EffectWrite<FVector>> + '_> {
        (self.binding.compatible_checksum == 303434240).then(|| {
            self.delta.edits.iter().map(|e| EffectWrite {
                index: e.index,
                tag_index: member!(e, 359220249, Packed),
                value: member!(e, 364538706, Vector),
            })
        })
    }

    pub fn effect_objects(&self) -> Option<impl ExactSizeIterator<Item = EffectWrite<u32>> + '_> {
        (self.binding.compatible_checksum == 2603685570).then(|| {
            self.delta.edits.iter().map(|e| EffectWrite {
                index: e.index,
                tag_index: member!(e, 1012937640, Packed),
                value: member!(e, 2873024973, NetGuid),
            })
        })
    }

    pub fn spotted_characters(
        &self,
    ) -> Option<impl ExactSizeIterator<Item = SpottedCharacter> + '_> {
        (self.binding.compatible_checksum == 3592556648).then(|| {
            self.delta.edits.iter().map(|e| SpottedCharacter {
                index: e.index,
                character: member!(e, 2283422916, NetGuid),
                position: member!(e, 18986202, Vector),
            })
        })
    }

    /// All immediate scalar writes in wire order, including object references.
    /// Each tuple carries the element index, declaration and decoded value.
    pub fn scalar_writes(&self) -> impl Iterator<Item = (u32, Field, &Value)> {
        self.delta.edits.iter().flat_map(|edit| {
            edit.members.iter().filter_map(move |m| match &m.value {
                MemberValue::Scalar(v) => Some((edit.index, m.field, v)),
                _ => None,
            })
        })
    }

    /// Explicit first-level references. Nulls remain zero. This does not
    /// assert that a referenced actor has opened or is still live.
    pub fn references(&self) -> impl Iterator<Item = (u32, Field, u32)> + '_ {
        self.scalar_writes()
            .filter_map(|(index, field, v)| match v {
                Value::NetGuid(n) => Some((index, field, *n)),
                _ => None,
            })
    }

    #[must_use]
    pub fn path(&self) -> Option<Path> {
        Some(match self.binding.compatible_checksum {
            1988749543 => Path::Current,
            2339181609 => Path::Rewind,
            4144369403 => Path::Initial,
            895303746 => Path::Trajectory,
            2929458498 => Path::PlayerTrajectory,
            3532098156 => Path::PatchLocations,
            2052180909 => Path::WorldLocation,
            _ => return None,
        })
    }

    pub fn points(&self) -> Option<impl ExactSizeIterator<Item = Point> + '_> {
        self.path()?;
        Some(self.delta.edits.iter().map(|edit| Point {
            index: edit.index,
            coordinates: match edit.members.first().map(|m| &m.value) {
                Some(MemberValue::Scalar(Value::Vector(v))) => Some(*v),
                _ => None,
            },
        }))
    }

    pub fn match_rules(&self) -> Option<impl Iterator<Item = (u32, Rule)> + '_> {
        let crc = self.binding.compatible_checksum;
        if !matches!(crc, 2281685007 | 1274837508 | 4227353041 | 1282071439) {
            return None;
        }
        Some(self.scalar_writes().filter_map(move |(index, _, value)| {
            let rule = match (crc, value) {
                (2281685007, Value::Code(n)) => Rule::GameRule(*n),
                (1274837508, Value::Code(n)) => Rule::Feature(*n),
                (4227353041, Value::NetGuid(n)) => Rule::VoteClass(*n),
                (1282071439, Value::I32(n)) => Rule::BombRewardStack(*n),
                _ => return None,
            };
            Some((index, rule))
        }))
    }

    /// Component references through 12.03, then inline FSlotModifier fields.
    pub fn slot_modifiers(&self) -> Option<impl ExactSizeIterator<Item = SlotModifierWrite> + '_> {
        (self.binding.compatible_checksum == 94312920).then(|| {
            self.delta.edits.iter().map(|e| SlotModifierWrite {
                index: e.index,
                component: member!(e, 92768346, NetGuid),
                target_slot: member!(e, 117149320, Code),
                added_compatibility: member!(e, 615017706, Code),
            })
        })
    }

    pub fn slow_time(&self) -> Option<impl ExactSizeIterator<Item = SlowTime> + '_> {
        (self.binding.compatible_checksum == 3189510968).then(|| {
            self.delta.edits.iter().map(|e| SlowTime {
                index: e.index,
                goal: member!(e, 3168352887, F32),
                remaining: member!(e, 1517627611, F32),
                speed: member!(e, 479789190, F32),
                requestor: member!(e, 2571548191, NetGuid),
            })
        })
    }

    pub fn round_balances(&self) -> Option<impl ExactSizeIterator<Item = RoundBalance> + '_> {
        (self.binding.compatible_checksum == 2783881932).then(|| {
            self.delta.edits.iter().map(|e| RoundBalance {
                index: e.index,
                round: member!(e, 3206196468, I32),
                start_money: member!(e, 2663644575, I32),
                start_loadout: member!(e, 645144304, I32),
                end_money: member!(e, 37311277, I32),
                end_loadout: member!(e, 1601533977, I32),
            })
        })
    }

    pub fn level_statuses(&self) -> Option<impl ExactSizeIterator<Item = LevelStatus<'_>>> {
        (self.binding.compatible_checksum == 3290863829).then(|| {
            self.delta.edits.iter().map(|e| LevelStatus {
                index: e.index,
                package: match scalar(e, 2765405952) {
                    Some(Value::Name(n)) => Some(n),
                    _ => None,
                },
                lod_index: member!(e, 1275334329, I32),
                loaded: member!(e, 1191662026, Flag),
                visible: member!(e, 1083477668, Flag),
                block_on_load: member!(e, 2750693661, Flag),
                block_on_unload: member!(e, 611696420, Flag),
            })
        })
    }

    pub fn projectile_path(&self) -> Option<impl ExactSizeIterator<Item = ProjectilePoint> + '_> {
        (self.binding.compatible_checksum == 2930105559).then(|| {
            self.delta.edits.iter().map(|e| ProjectilePoint {
                index: e.index,
                timestamp: member!(e, 428236735, F32),
                location: member!(e, 3297288707, Vector),
                velocity: member!(e, 3164680651, Vector),
            })
        })
    }

    pub fn levitations(&self) -> Option<impl ExactSizeIterator<Item = Levitation> + '_> {
        (self.binding.compatible_checksum == 2706379034).then(|| {
            self.delta.edits.iter().map(|e| Levitation {
                index: e.index,
                player: member!(e, 1627709180, NetGuid),
                start: member!(e, 1653133176, Vector),
                floor: member!(e, 824292044, Vector),
            })
        })
    }
}

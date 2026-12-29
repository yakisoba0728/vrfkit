//! Projections of one verified scalar at a time. An omitted companion
//! carries no update. These views retain signed numbers and null references.

use super::{ScalarUpdate, Value};

/// One BaseTeamState field. These are the raw counters of the source actor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TeamScoreWrite {
    Wins(i32),
    Points(i32),
}

/// Game-state loss streak and recipient are separate properties.
/// A zero team reference explicitly clears the link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LossStreakWrite {
    Count(i32),
    Team(u32),
}

/// A transmitted ability link. A nonzero value may refer to an actor or
/// component that has yet to open. No active lifetime is implied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum AbilityReference {
    RedirectPullProjectile(u32),
    RedirectFlashProjectile(u32),
    PulledEquippable(u32),
    SpawnedBlast(u32),
    ProxyManager(u32),
    TrailManager(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    Blue,
    Green,
    Red,
    Alpha,
}

/// The player-state channel groups use bytes. The breakable actor groups
/// carry floats, with no clamping or implied conversion between spaces.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ChannelValue {
    Byte(u8),
    Float(f32),
}

/// A single channel. Keep the first handle with the receiver and stream
/// to avoid merging distinct groups that reuse the same four member names.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ColorWrite {
    pub first_handle: u32,
    pub channel: Channel,
    pub value: ChannelValue,
}

impl ScalarUpdate {
    /// Static configuration index and value. The index is neither the
    /// wire handle nor a slot in the adjacent dynamic toggle arrays.
    #[must_use]
    pub fn feature_float(&self) -> Option<(u32, f32)> {
        let Value::F32(value) = self.value else {
            return None;
        };
        let index = 30;
        let crc = vrf_schema::indexed_property_checksum(
            "GameFeatureFloatConfigValues",
            "float",
            0,
            index,
        )?;
        (self.binding.compatible_checksum == crc).then_some((index, value))
    }

    #[must_use]
    pub fn team_score(&self) -> Option<TeamScoreWrite> {
        let Value::I32(value) = self.value else {
            return None;
        };
        match self.binding.compatible_checksum {
            1645329855 => Some(TeamScoreWrite::Wins(value)),
            438473869 => Some(TeamScoreWrite::Points(value)),
            _ => None,
        }
    }

    #[must_use]
    pub fn loss_streak(&self) -> Option<LossStreakWrite> {
        match (self.binding.compatible_checksum, &self.value) {
            (1863385026, Value::I32(n)) => Some(LossStreakWrite::Count(*n)),
            (22256526, Value::NetGuid(team)) => Some(LossStreakWrite::Team(*team)),
            _ => None,
        }
    }

    #[must_use]
    pub fn ability_reference(&self) -> Option<AbilityReference> {
        let Value::NetGuid(id) = self.value else {
            return None;
        };
        Some(match self.binding.compatible_checksum {
            1148466504 => match self.binding.receiver {
                "/Game/Characters/Paprika/S0/Ability_E/Ability_Paprika_E_RedirectPull.Ability_Paprika_E_RedirectPull_C" => {
                    AbilityReference::RedirectPullProjectile(id)
                }
                "/Game/Characters/Paprika/S0/Ability_Q/Ability_Paprika_Q_RedirectFlash.Ability_Paprika_Q_RedirectFlash_C" => {
                    AbilityReference::RedirectFlashProjectile(id)
                }
                _ => return None,
            },
            3530381729 => AbilityReference::PulledEquippable(id),
            1702104533 => AbilityReference::SpawnedBlast(id),
            570240597 => AbilityReference::ProxyManager(id),
            1902105441 => AbilityReference::TrailManager(id),
            _ => return None,
        })
    }

    /// BGRA on the measured player states and RGBA on breakable actors.
    /// No unnamed surrounding setting is identified by this ordering.
    #[must_use]
    pub fn color_channel(&self) -> Option<ColorWrite> {
        let b = self.binding;
        let (channel, bgra, rgba) = match b.name {
            "B" => (Channel::Blue, 0, 2),
            "G" => (Channel::Green, 1, 1),
            "R" => (Channel::Red, 2, 0),
            "A" => (Channel::Alpha, 3, 3),
            _ => return None,
        };
        let (offset, value) = match (b.receiver, &self.value) {
            (
                "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C"
                | "/Game/GameModes/_Development/Swiftplay_EndOfRoundCredits/Swiftplay_EoRCredits_PlayerState.Swiftplay_EoRCredits_PlayerState_C",
                Value::Code(n),
            ) => (bgra, ChannelValue::Byte(*n)),
            (
                "/Game/Environment/Breakables/Rockman/BP_Breakable_Simple_Rockman.BP_Breakable_Simple_Rockman_C"
                | "/Game/Environment/Rook/VFX/Breakables/BP_Breakable_Simple_Saltman_Helmet.BP_Breakable_Simple_Saltman_Helmet_C",
                Value::F32(n),
            ) => (rgba, ChannelValue::Float(*n)),
            _ => return None,
        };
        Some(ColorWrite {
            first_handle: b.handle.checked_sub(offset)?,
            channel,
            value,
        })
    }
}

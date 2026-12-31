#![forbid(unsafe_code)]

//! Borrowed views over individual writes. Only the transmitted indices
//! appear here. An array resize is an empty iterator on a recognized type.

use super::{ArrayUpdate, Delta, Edit, Field, MemberValue, Name, ScalarUpdate, Value};
use crate::FVector;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TeamScoreWrite {
    Wins(i32),
    Points(i32),
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LossStreakWrite {
    Count(i32),
    Team(u32),
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum AbilityReference {
    RedirectPullProjectile(u32),
    RedirectFlashProjectile(u32),
    PulledEquippable(u32),
    SpawnedBlast(u32),
    ProxyManager(u32),
    TrailManager(u32),
    Subequippable(u32),
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Channel {
    Blue,
    Green,
    Red,
    Alpha,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ChannelValue {
    Byte(u8),
    Float(f32),
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColorWrite {
    pub first_handle: u32,
    pub channel: Channel,
    pub value: ChannelValue,
}

impl ScalarUpdate {
    pub fn team_score(&self) -> Option<TeamScoreWrite> {
        let Value::I32(n) = self.value else {
            return None;
        };
        match self.binding.compatible_checksum {
            1645329855 => Some(TeamScoreWrite::Wins(n)),
            438473869 => Some(TeamScoreWrite::Points(n)),
            _ => None,
        }
    }
    pub fn loss_streak(&self) -> Option<LossStreakWrite> {
        match (self.binding.compatible_checksum, &self.value) {
            (1863385026, Value::I32(n)) => Some(LossStreakWrite::Count(*n)),
            (22256526, Value::NetGuid(id)) => Some(LossStreakWrite::Team(*id)),
            _ => None,
        }
    }
    pub fn feature_float(&self) -> Option<(u32, f32)> {
        let Value::F32(n) = self.value else {
            return None;
        };
        const INDEX: u32 = 30;
        let crc =
            vrf_data::indexed_property_checksum("GameFeatureFloatConfigValues", "float", 0, INDEX)?;
        (self.binding.compatible_checksum == crc).then_some((INDEX, n))
    }
    pub fn ability_reference(&self) -> Option<AbilityReference> {
        let Value::NetGuid(id) = self.value else {
            return None;
        };
        use AbilityReference as A;
        Some(
            match (self.binding.compatible_checksum, self.binding.receiver) {
                (
                    1148466504,
                    "/Game/Characters/Paprika/S0/Ability_E/Ability_Paprika_E_RedirectPull.Ability_Paprika_E_RedirectPull_C",
                ) => A::RedirectPullProjectile(id),
                (
                    1148466504,
                    "/Game/Characters/Paprika/S0/Ability_Q/Ability_Paprika_Q_RedirectFlash.Ability_Paprika_Q_RedirectFlash_C",
                ) => A::RedirectFlashProjectile(id),
                (3530381729, _) => A::PulledEquippable(id),
                (1702104533, _) => A::SpawnedBlast(id),
                (570240597, _) => A::ProxyManager(id),
                (1902105441, _) => A::TrailManager(id),
                (3069725431, "/Script/ShooterGame.AbilitySubequippableComponent") => {
                    A::Subequippable(id)
                }
                _ => return None,
            },
        )
    }
    pub fn color_channel(&self) -> Option<ColorWrite> {
        let (order, value) = match (self.binding.receiver, &self.value) {
            (
                "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C"
                | "/Game/GameModes/_Development/Swiftplay_EndOfRoundCredits/Swiftplay_EoRCredits_PlayerState.Swiftplay_EoRCredits_PlayerState_C",
                Value::Code(v),
            ) => ("BGRA", ChannelValue::Byte(*v)),
            (
                "/Game/Environment/Breakables/Rockman/BP_Breakable_Simple_Rockman.BP_Breakable_Simple_Rockman_C"
                | "/Game/Environment/Rook/VFX/Breakables/BP_Breakable_Simple_Saltman_Helmet.BP_Breakable_Simple_Saltman_Helmet_C",
                Value::F32(v),
            ) => ("RGBA", ChannelValue::Float(*v)),
            _ => return None,
        };
        let channel = match self.binding.name {
            "R" => Channel::Red,
            "G" => Channel::Green,
            "B" => Channel::Blue,
            "A" => Channel::Alpha,
            _ => return None,
        };
        let offset = order.find(self.binding.name)? as u32;
        Some(ColorWrite {
            first_handle: self.binding.handle.checked_sub(offset)?,
            channel,
            value,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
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
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point {
    pub index: u32,
    pub coordinates: Option<FVector>,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EffectWrite<T> {
    pub index: u32,
    pub tag_index: Option<u32>,
    pub value: Option<T>,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpottedCharacter {
    pub index: u32,
    pub character: Option<u32>,
    pub position: Option<FVector>,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum Rule {
    GameRule(u8),
    Feature(u8),
    VoteClass(u32),
    BombRewardStack(i32),
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SlowTime {
    pub index: u32,
    pub goal: Option<f32>,
    pub remaining: Option<f32>,
    pub speed: Option<f32>,
    pub requestor: Option<u32>,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SlotModifierWrite {
    pub index: u32,
    pub component: Option<u32>,
    pub target_slot: Option<u8>,
    pub added_compatibility: Option<u8>,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RoundBalance {
    pub index: u32,
    pub round: Option<i32>,
    pub start_money: Option<i32>,
    pub start_loadout: Option<i32>,
    pub end_money: Option<i32>,
    pub end_loadout: Option<i32>,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LevelStatus<'a> {
    pub index: u32,
    pub package: Option<&'a Name>,
    pub lod_index: Option<i32>,
    pub loaded: Option<bool>,
    pub visible: Option<bool>,
    pub block_on_load: Option<bool>,
    pub block_on_unload: Option<bool>,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProjectilePoint {
    pub index: u32,
    pub timestamp: Option<f32>,
    pub location: Option<FVector>,
    pub velocity: Option<FVector>,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Levitation {
    pub index: u32,
    pub player: Option<u32>,
    pub start: Option<FVector>,
    pub floor: Option<FVector>,
}

macro_rules! accessors {
    ($($method:ident:$variant:ident=>$ty:ty),+$(,)?)=>{
        $(pub(super) fn $method(&self,crc:u32)->Option<$ty>{
            if let Value::$variant(v)=self.scalar_crc(crc)?{Some(*v)}else{None}
        })+
    }
}

impl Edit {
    pub(super) fn scalar_crc(&self, crc: u32) -> Option<&Value> {
        self.members.iter().find_map(|m| match &m.value {
            MemberValue::Scalar(v) if m.field.compatible_checksum == crc => Some(v),
            _ => None,
        })
    }
    pub(super) fn nested_crc(&self, crc: u32) -> Option<&Delta> {
        self.members.iter().find_map(|m| match &m.value {
            MemberValue::Array(v) if m.field.compatible_checksum == crc => Some(v),
            _ => None,
        })
    }
    pub(super) fn name_crc(&self, crc: u32) -> Option<&Name> {
        let Value::Name(n) = self.scalar_crc(crc)? else {
            return None;
        };
        Some(n)
    }
    accessors! {
        int_crc:I32=>i32, float_crc:F32=>f32, flag_crc:Flag=>bool, guid_crc:NetGuid=>u32,
        packed_crc:Packed=>u32, vector_crc:Vector=>FVector, code_crc:Code=>u8,
    }
}

impl ArrayUpdate {
    pub(super) fn edits(&self, crc: u32) -> Option<std::slice::Iter<'_, Edit>> {
        (self.binding.compatible_checksum == crc).then(|| self.delta.edits.iter())
    }

    pub fn scalar_writes(&self) -> impl Iterator<Item = (u32, Field, &Value)> {
        self.delta.edits.iter().flat_map(|e| {
            e.members.iter().filter_map(move |m| {
                let MemberValue::Scalar(value) = &m.value else {
                    return None;
                };
                Some((e.index, m.field, value))
            })
        })
    }

    pub fn references(&self) -> impl Iterator<Item = (u32, Field, u32)> + '_ {
        self.scalar_writes().filter_map(|(i, f, v)| match v {
            Value::NetGuid(id) => Some((i, f, *id)),
            _ => None,
        })
    }

    pub fn effect_floats(&self) -> Option<impl ExactSizeIterator<Item = EffectWrite<f32>> + '_> {
        Some(self.edits(1776347100)?.map(|e| EffectWrite {
            index: e.index,
            tag_index: e.packed_crc(2145146086),
            value: e.float_crc(3654548506),
        }))
    }
    pub fn effect_vectors(
        &self,
    ) -> Option<impl ExactSizeIterator<Item = EffectWrite<FVector>> + '_> {
        Some(self.edits(303434240)?.map(|e| EffectWrite {
            index: e.index,
            tag_index: e.packed_crc(359220249),
            value: e.vector_crc(364538706),
        }))
    }
    pub fn effect_objects(&self) -> Option<impl ExactSizeIterator<Item = EffectWrite<u32>> + '_> {
        Some(self.edits(2603685570)?.map(|e| EffectWrite {
            index: e.index,
            tag_index: e.packed_crc(1012937640),
            value: e.guid_crc(2873024973),
        }))
    }
    pub fn spotted_characters(
        &self,
    ) -> Option<impl ExactSizeIterator<Item = SpottedCharacter> + '_> {
        Some(self.edits(3592556648)?.map(|e| SpottedCharacter {
            index: e.index,
            character: e.guid_crc(2283422916),
            position: e.vector_crc(18986202),
        }))
    }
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
        Some(self.delta.edits.iter().map(|e| {
            let coordinates = match e.members.first().map(|m| &m.value) {
                Some(MemberValue::Scalar(Value::Vector(v))) => Some(*v),
                _ => None,
            };
            Point {
                index: e.index,
                coordinates,
            }
        }))
    }
    pub fn match_rules(&self) -> Option<impl Iterator<Item = (u32, Rule)> + '_> {
        let crc = self.binding.compatible_checksum;
        if !matches!(crc, 2281685007 | 1274837508 | 4227353041 | 1282071439) {
            return None;
        }
        Some(self.scalar_writes().filter_map(move |(i, _, v)| {
            Some((
                i,
                match (crc, v) {
                    (2281685007, Value::Code(n)) => Rule::GameRule(*n),
                    (1274837508, Value::Code(n)) => Rule::Feature(*n),
                    (4227353041, Value::NetGuid(id)) => Rule::VoteClass(*id),
                    (1282071439, Value::I32(n)) => Rule::BombRewardStack(*n),
                    _ => return None,
                },
            ))
        }))
    }
    fn reference_edits(
        &self,
        root: u32,
        member: u32,
    ) -> Option<impl ExactSizeIterator<Item = (u32, Option<u32>)> + '_> {
        Some(
            self.edits(root)?
                .map(move |e| (e.index, e.guid_crc(member))),
        )
    }

    /// Sparse roster edits. An explicitly cleared reference is Some(0).
    pub fn team_player_states(
        &self,
    ) -> Option<impl ExactSizeIterator<Item = (u32, Option<u32>)> + '_> {
        self.reference_edits(980191012, 3871860030)
    }

    /// Authorized playspace class references, indexed by array position.
    pub fn auth_playspaces(
        &self,
    ) -> Option<impl ExactSizeIterator<Item = (u32, Option<u32>)> + '_> {
        self.reference_edits(3019321445, 2423962200)
    }

    /// Team numbers, indexed by array position. The method parameter and
    /// checkpoint property have distinct parent and member checksums.
    pub fn teams_on_match_point(
        &self,
    ) -> Option<impl ExactSizeIterator<Item = (u32, Option<i32>)> + '_> {
        let member = match self.binding.compatible_checksum {
            3749552011 => 3383395063,
            2574452279 => 872622565,
            _ => return None,
        };
        Some(
            self.delta
                .edits
                .iter()
                .map(move |e| (e.index, e.int_crc(member))),
        )
    }
    pub fn slot_modifiers(&self) -> Option<impl ExactSizeIterator<Item = SlotModifierWrite> + '_> {
        Some(self.edits(94312920)?.map(|e| SlotModifierWrite {
            index: e.index,
            component: e.guid_crc(92768346),
            target_slot: e.code_crc(117149320),
            added_compatibility: e.code_crc(615017706),
        }))
    }
    pub fn slow_time(&self) -> Option<impl ExactSizeIterator<Item = SlowTime> + '_> {
        Some(self.edits(3189510968)?.map(|e| SlowTime {
            index: e.index,
            goal: e.float_crc(3168352887),
            remaining: e.float_crc(1517627611),
            speed: e.float_crc(479789190),
            requestor: e.guid_crc(2571548191),
        }))
    }
    pub fn round_balances(&self) -> Option<impl ExactSizeIterator<Item = RoundBalance> + '_> {
        Some(self.edits(2783881932)?.map(|e| RoundBalance {
            index: e.index,
            round: e.int_crc(3206196468),
            start_money: e.int_crc(2663644575),
            start_loadout: e.int_crc(645144304),
            end_money: e.int_crc(37311277),
            end_loadout: e.int_crc(1601533977),
        }))
    }
    pub fn level_statuses(&self) -> Option<impl ExactSizeIterator<Item = LevelStatus<'_>>> {
        Some(self.edits(3290863829)?.map(|e| LevelStatus {
            index: e.index,
            package: e.name_crc(2765405952),
            lod_index: e.int_crc(1275334329),
            loaded: e.flag_crc(1191662026),
            visible: e.flag_crc(1083477668),
            block_on_load: e.flag_crc(2750693661),
            block_on_unload: e.flag_crc(611696420),
        }))
    }
    pub fn projectile_path(&self) -> Option<impl ExactSizeIterator<Item = ProjectilePoint> + '_> {
        Some(self.edits(2930105559)?.map(|e| ProjectilePoint {
            index: e.index,
            timestamp: e.float_crc(428236735),
            location: e.vector_crc(3297288707),
            velocity: e.vector_crc(3164680651),
        }))
    }
    pub fn levitations(&self) -> Option<impl ExactSizeIterator<Item = Levitation> + '_> {
        Some(self.edits(2706379034)?.map(|e| Levitation {
            index: e.index,
            player: e.guid_crc(1627709180),
            start: e.vector_crc(1653133176),
            floor: e.vector_crc(824292044),
        }))
    }
}

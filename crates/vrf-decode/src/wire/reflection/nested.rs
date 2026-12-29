#![forbid(unsafe_code)]

//! Sparse edits at each level retain their own array index. An omitted
//! child list, a clear, and a resize remain distinguishable via its delta.

use super::{ArrayUpdate, Delta, Name, Point, Value};
use crate::{FTextTree, FVector};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CastWrite<'a> {
    pub index: u32,
    pub player_supplied: bool,
    pub slot: Option<u8>,
    pub round: Option<i32>,
    pub phase: Option<u8>,
    pub time: Option<f32>,
    pub location: Option<FVector>,
    pub destroyed_count: Option<i32>,
    pub location_changes: Option<&'a Delta>,
    pub effect_changes: Option<&'a Delta>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CastEffect<'a> {
    pub index: u32,
    pub statistic: Option<u8>,
    pub localized: Option<&'a FTextTree>,
    pub value: Option<f32>,
    pub time: Option<f32>,
    pub target_changes: Option<&'a Delta>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AffectedTarget {
    pub index: u32,
    pub player: Option<u32>,
    pub value: Option<f32>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RoundWrite<'a> {
    pub index: u32,
    pub winning_team: Option<&'a Name>,
    pub winning_team_role: Option<u8>,
    pub winning_team_mode: Option<u8>,
    pub round_result: Option<u8>,
    pub team_changes: Option<&'a Delta>,
    pub eliminated_changes: Option<&'a Delta>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TeamWrite<'a> {
    pub index: u32,
    pub name: Option<&'a Name>,
    pub number: Option<i32>,
    pub role: Option<u8>,
    pub outcome: Option<u8>,
}

impl ArrayUpdate {
    pub fn casts(&self) -> Option<impl ExactSizeIterator<Item = CastWrite<'_>>> {
        Some(self.edits(576266545)?.map(|e| CastWrite {
            index: e.index,
            player_supplied: matches!(e.scalar_crc(1654862958), Some(Value::Redacted)),
            slot: e.code_crc(4228208913),
            round: e.int_crc(2136933654),
            phase: e.code_crc(2267879547),
            time: e.float_crc(3411988874),
            location: e.vector_crc(2086392256),
            destroyed_count: e.int_crc(3570241064),
            location_changes: e.nested_crc(4177120669),
            effect_changes: e.nested_crc(4212215710),
        }))
    }
    pub fn round_results(&self) -> Option<impl ExactSizeIterator<Item = RoundWrite<'_>>> {
        Some(self.edits(1690573007)?.map(|e| RoundWrite {
            index: e.index,
            winning_team: e.name_crc(1483079871),
            winning_team_role: e.code_crc(1956960439),
            winning_team_mode: e.code_crc(3386225255),
            round_result: e.code_crc(933158172),
            team_changes: e.nested_crc(2407415955),
            eliminated_changes: e.nested_crc(2026293610),
        }))
    }
}

impl<'a> CastWrite<'a> {
    pub fn locations(self) -> Option<impl ExactSizeIterator<Item = Point> + 'a> {
        Some(self.location_changes?.edits.iter().map(|e| Point {
            index: e.index,
            coordinates: e.vector_crc(157437919),
        }))
    }

    pub fn effects(self) -> Option<impl ExactSizeIterator<Item = CastEffect<'a>>> {
        Some(self.effect_changes?.edits.iter().map(|e| {
            let localized = if let Some(Value::Text(v)) = e.scalar_crc(1501442154) {
                Some(v.as_ref())
            } else {
                None
            };
            CastEffect {
                index: e.index,
                statistic: e.code_crc(1046360960).or_else(|| e.code_crc(2902927578)),
                localized,
                value: e.float_crc(1381242086),
                time: e.float_crc(3277153980),
                target_changes: e.nested_crc(1657992962),
            }
        }))
    }
}

impl<'a> CastEffect<'a> {
    pub fn targets(self) -> Option<impl ExactSizeIterator<Item = AffectedTarget> + 'a> {
        Some(self.target_changes?.edits.iter().map(|e| AffectedTarget {
            index: e.index,
            player: e.guid_crc(1155505403),
            value: e.float_crc(1449763166),
        }))
    }

    pub fn statistic_key(self) -> Option<(u8, &'a str, &'a str)> {
        let FTextTree::StringTable {
            flags: 0,
            table,
            key,
        } = self.localized?
        else {
            return None;
        };
        let valid = |s: &str| s.is_ascii() && !s.is_empty() && !s.contains('\0');
        if table.number != 0 || !valid(&table.name) || !valid(key) {
            return None;
        }
        Some((self.statistic?, &table.name, key))
    }
}

impl<'a> RoundWrite<'a> {
    pub fn teams(self) -> Option<impl ExactSizeIterator<Item = TeamWrite<'a>>> {
        Some(self.team_changes?.edits.iter().map(|e| TeamWrite {
            index: e.index,
            name: e.name_crc(1611505282),
            number: e.int_crc(2649477442),
            role: e.code_crc(2303278884),
            outcome: e.code_crc(188413519),
        }))
    }
    pub fn eliminated_teams(self) -> Option<impl Iterator<Item = (u32, u32)> + 'a> {
        Some(
            self.eliminated_changes?
                .edits
                .iter()
                .filter_map(|e| e.guid_crc(2200299280).map(|id| (e.index, id))),
        )
    }
}

//! Preserve the four independent array windows of AbilityCastsThisRound.
//! A statistic key only describes a code supplied in the same effect edit.

use super::{ArrayUpdate, Edit, MemberValue, Point, Value, scalar};
use crate::wire::reflection::Delta;
use vrf_decode::{FTextTree, FVector};

/// One written cast slot. The subject is validated and discarded. Separate
/// deltas preserve the difference between omission, clear and resize.
#[derive(Debug, Clone, Copy, PartialEq)]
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

/// Statistic and target changes for a single effect index. Both h14
/// declarations use seven bits. A localized string is independent of h14.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CastEffect<'a> {
    pub index: u32,
    pub statistic: Option<u8>,
    pub localized: Option<&'a FTextTree>,
    pub value: Option<f32>,
    pub time: Option<f32>,
    pub target_changes: Option<&'a Delta>,
}

/// Per-target Value is separate from the enclosing effect's Value.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AffectedTarget {
    pub index: u32,
    pub player: Option<u32>,
    pub value: Option<f32>,
}

fn nested(edit: &Edit, crc: u32) -> Option<&Delta> {
    edit.members.iter().find_map(|m| match &m.value {
        MemberValue::Array(d) if m.field.compatible_checksum == crc => Some(d),
        _ => None,
    })
}

impl ArrayUpdate {
    /// Only the supplied cast slots, in source order. No roster lookup,
    /// event-time inference, accumulation or cross-packet join is performed.
    pub fn casts(&self) -> Option<impl ExactSizeIterator<Item = CastWrite<'_>>> {
        (self.binding.compatible_checksum == 576266545).then(|| {
            self.delta.edits.iter().map(|e| CastWrite {
                index: e.index,
                player_supplied: matches!(scalar(e, 1654862958), Some(Value::Redacted)),
                slot: member!(e, 4228208913, Code),
                round: member!(e, 2136933654, I32),
                phase: member!(e, 2267879547, Code),
                time: member!(e, 3411988874, F32),
                location: member!(e, 2086392256, Vector),
                destroyed_count: member!(e, 3570241064, I32),
                location_changes: nested(e, 4177120669),
                effect_changes: nested(e, 4212215710),
            })
        })
    }
}

impl<'a> CastWrite<'a> {
    pub fn locations(self) -> Option<impl ExactSizeIterator<Item = Point> + 'a> {
        Some(self.location_changes?.edits.iter().map(|e| Point {
            index: e.index,
            coordinates: member!(e, 157437919, Vector),
        }))
    }

    pub fn effects(self) -> Option<impl ExactSizeIterator<Item = CastEffect<'a>>> {
        Some(self.effect_changes?.edits.iter().map(|e| CastEffect {
            index: e.index,
            statistic: member!(e, 1046360960, Code).or_else(|| member!(e, 2902927578, Code)),
            localized: match scalar(e, 1501442154) {
                Some(Value::Text(text)) => Some(text.as_ref()),
                _ => None,
            },
            value: member!(e, 1381242086, F32),
            time: member!(e, 3277153980, F32),
            target_changes: nested(e, 1657992962),
        }))
    }
}

impl<'a> CastEffect<'a> {
    pub fn targets(self) -> Option<impl ExactSizeIterator<Item = AffectedTarget> + 'a> {
        Some(self.target_changes?.edits.iter().map(|e| AffectedTarget {
            index: e.index,
            player: member!(e, 1155505403, NetGuid),
            value: member!(e, 1449763166, F32),
        }))
    }

    /// Simultaneously supplied code, table and key for an unnumbered,
    /// unflagged string-table history. This records the pairing on the
    /// wire. Callers can independently check it against a statistic registry.
    #[must_use]
    pub fn statistic_key(self) -> Option<(u8, &'a str, &'a str)> {
        let FTextTree::StringTable {
            flags: 0,
            table,
            key,
        } = self.localized?
        else {
            return None;
        };
        if table.number != 0
            || [&table.name, key]
                .iter()
                .any(|s| s.is_empty() || !s.is_ascii() || s.contains('\0'))
        {
            return None;
        }
        Some((self.statistic?, &table.name, key))
    }
}

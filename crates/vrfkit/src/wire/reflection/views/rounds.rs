//! Per-index RoundResults observations, including partial team edits.

use super::{ArrayUpdate, Delta, Name, Value, nested, scalar};

/// The transmitted array index identifies the round slot. A team entry
/// or an eliminated component alone does not identify the winner.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RoundWrite<'a> {
    pub index: u32,
    pub winning_team: Option<&'a Name>,
    pub winning_team_role: Option<u8>,
    pub winning_team_mode: Option<u8>,
    pub round_result: Option<u8>,
    pub team_changes: Option<&'a Delta>,
    pub eliminated_changes: Option<&'a Delta>,
}

/// An explicit TeamResults update on the expanded layout. The element
/// index and the TeamNumber field are separate pieces of evidence.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TeamWrite<'a> {
    pub index: u32,
    pub name: Option<&'a Name>,
    pub number: Option<i32>,
    pub role: Option<u8>,
    pub outcome: Option<u8>,
}

impl ArrayUpdate {
    /// Inspect sparse edits without requiring a complete round.
    /// Before the expanded layout both mode and team changes are absent.
    pub fn round_results(&self) -> Option<impl ExactSizeIterator<Item = RoundWrite<'_>>> {
        (self.binding.compatible_checksum == 1690573007).then(|| {
            self.delta.edits.iter().map(|e| RoundWrite {
                index: e.index,
                winning_team: match scalar(e, 1483079871) {
                    Some(Value::Name(n)) => Some(n),
                    _ => None,
                },
                winning_team_role: member!(e, 1956960439, Code),
                winning_team_mode: member!(e, 3386225255, Code),
                round_result: member!(e, 933158172, Code),
                team_changes: nested(e, 2407415955),
                eliminated_changes: nested(e, 2026293610),
            })
        })
    }
}

impl<'a> RoundWrite<'a> {
    /// Numeric role and outcome from the same team edit, in source order.
    pub fn teams(self) -> Option<impl ExactSizeIterator<Item = TeamWrite<'a>>> {
        Some(self.team_changes?.edits.iter().map(|e| TeamWrite {
            index: e.index,
            name: match scalar(e, 1611505282) {
                Some(Value::Name(n)) => Some(n),
                _ => None,
            },
            number: member!(e, 2649477442, I32),
            role: member!(e, 2303278884, Code),
            outcome: member!(e, 188413519, Code),
        }))
    }

    /// Explicit (element index, component reference) pairs in this stream.
    pub fn eliminated_teams(self) -> Option<impl Iterator<Item = (u32, u32)> + 'a> {
        Some(
            self.eliminated_changes?
                .edits
                .iter()
                .filter_map(|e| Some((e.index, member!(e, 2200299280, NetGuid)?))),
        )
    }
}

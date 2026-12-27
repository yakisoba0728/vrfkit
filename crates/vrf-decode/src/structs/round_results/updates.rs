//! Complete round updates with the two EliminatedTeams handles distinguished.

use super::{AresRoundOutcome, AresTeamRole, BitReader, RoundResult, TeamRoundResult, read_fname};
use crate::replicated::{Error, expect, fixed, member, packed};
use crate::wire;

/// The two member layouts can both have parent handle 81.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RoundResultLayout {
    parent: u8,
    expanded: bool,
    lists: bool,
}

/// A complete entry at its transmitted round index.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct RoundResultUpdate {
    pub result: RoundResult,
    /// Omission is distinct from a list. A listed side may be the winner.
    pub eliminated_teams: Option<Vec<EliminatedTeam>>,
}

impl RoundResultUpdate {
    /// Number of terminal field windows, excluding array containers.
    #[must_use]
    pub fn leaf_count(&self) -> usize {
        3 + usize::from(self.result.winning_team_mode.is_some())
            + 4 * self.result.team_results.as_ref().map_or(0, Vec::len)
            + self.eliminated_teams.as_ref().map_or(0, Vec::len)
    }
}

/// One game-state team component reference in transmitted order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct EliminatedTeam {
    pub index: u32,
    pub component_net_guid: u32,
}

impl RoundResultLayout {
    #[must_use]
    pub fn for_branch(branch: &str) -> Option<Self> {
        let version = wire::measured_version(branch)?;
        let (parent, expanded) = match version {
            "11.06" => (88, false),
            "11.07" | "11.08" | "11.09" | "11.10" | "11.11" | "12.00" | "12.01" | "12.02"
            | "12.03" | "12.04" | "12.05" => (89, false),
            "12.06" | "12.07" | "12.08" | "13.00" | "13.01" => (92, false),
            "12.09" | "12.10" | "12.11" => (95, false),
            "13.02" => (80, false),
            "13.04" | "13.05" | "13.06" | "13.08" => (81, false),
            "13.09" | "13.10" | "13.11" | "china-13.11" => (81, true),
            _ => return None,
        };
        Some(Self {
            parent,
            expanded,
            lists: !matches!(version, "12.10" | "12.11" | "13.00"),
        })
    }

    /// Zero-based handle of RoundResults.
    #[must_use]
    pub const fn parent(self) -> u32 {
        self.parent as u32
    }

    /// Whether WinningTeamMode and TeamResults participate in the update.
    #[must_use]
    pub const fn expanded(self) -> bool {
        self.expanded
    }

    /// Decode complete entries within an ordered, possibly sparse update.
    /// The caller checks the live declarations and resolves each component
    /// against the game state in the same stream.
    pub fn decode(self, raw: &[u8], bits: u32) -> Result<Vec<RoundResultUpdate>, Error> {
        let mut r = wire::window(raw, bits, Error::Window)?;
        let capacity = packed(&mut r)?;
        if !(1..=128).contains(&capacity) {
            return Err(Error::Layout);
        }
        let mut updates = Vec::new();
        let mut previous = 0;
        loop {
            let index = packed(&mut r)?;
            if index == 0 {
                break;
            }
            if index <= previous || index > capacity {
                return Err(Error::Layout);
            }
            previous = index;
            updates.push(self.entry(&mut r, index - 1)?);
            expect(&mut r, 0)?;
        }
        (r.at_end() && !updates.is_empty())
            .then_some(updates)
            .ok_or(Error::Window)
    }

    fn entry(self, r: &mut BitReader<'_>, round_number: u32) -> Result<RoundResultUpdate, Error> {
        let h = self.parent;
        let mut result = RoundResult {
            round_number,
            ..RoundResult::default()
        };
        if self.expanded {
            result.winning_team_mode = Some(code(r, h + 1)?);
        }
        let winner = h + 1 + u8::from(self.expanded);
        result.winning_team = Some(team_name(r, winner)?);
        result.winning_team_role = Some(role(r, winner + 1)?);
        if self.expanded {
            let nested = member(r, h + 4)?;
            result.team_results = Some(wire::small_array_reader(
                nested,
                2..=2,
                Error::Layout,
                Error::Window,
                |r, seen, _| {
                    let team_name = Some(team_name(r, h + 5)?);
                    fixed(r, h + 6, 32)?;
                    let team_number = Some(r.read_i32()?);
                    let team_role = Some(role(r, h + 7)?);
                    let team_outcome = Some(code(r, h + 8)?);
                    expect(r, 0)?;
                    Ok(TeamRoundResult {
                        index: seen.len() as u32,
                        team_name,
                        team_number,
                        team_role,
                        team_outcome,
                    })
                },
            )?);
        }
        let outcome = h + if self.expanded { 10 } else { 3 };
        let mut field = member(r, outcome)?;
        if field.bits_remaining() != 4 {
            return Err(Error::Layout);
        }
        result.round_result =
            Some(AresRoundOutcome::from_code(field.read_bits(4)? as u8).ok_or(Error::Value)?);
        let eliminated_teams = if r.clone().read_u8()? == 0 {
            None
        } else if self.lists {
            Some(eliminated(member(r, outcome + 1)?, outcome + 2)?)
        } else {
            return Err(Error::Scope);
        };
        Ok(RoundResultUpdate {
            result,
            eliminated_teams,
        })
    }
}

fn code(r: &mut BitReader<'_>, handle: u8) -> Result<u8, Error> {
    fixed(r, handle, 3)?;
    Ok(r.read_bits(3)? as u8)
}

fn role(r: &mut BitReader<'_>, handle: u8) -> Result<AresTeamRole, Error> {
    let mut field = member(r, handle)?;
    if field.bits_remaining() != 3 {
        return Err(Error::Layout);
    }
    AresTeamRole::from_code(field.read_bits(3)? as u8).ok_or(Error::Value)
}

fn team_name(r: &mut BitReader<'_>, handle: u8) -> Result<String, Error> {
    let mut field = member(r, handle)?;
    let bits = field.bits_remaining();
    if !matches!(bits, 97 | 105) {
        return Err(Error::Layout);
    }
    let name = read_fname::<crate::DecodeError>(&mut field, 5, true).map_err(|_| Error::Value)?;
    (field.at_end() && matches!((name.as_str(), bits), ("Red", 97) | ("Blue", 105)))
        .then_some(name)
        .ok_or(Error::Value)
}

fn eliminated(r: BitReader<'_>, handle: u8) -> Result<Vec<EliminatedTeam>, Error> {
    if !matches!(r.bits_remaining(), 56 | 64 | 112) {
        return Err(Error::Layout);
    }
    wire::small_array_reader(
        r,
        1..=2,
        Error::Layout,
        Error::Window,
        |r, seen: &[EliminatedTeam], _| {
            let body = member(r, handle)?;
            if !matches!(body.bits_remaining(), 8 | 16) {
                return Err(Error::Layout);
            }
            let component_net_guid = wire::exact_packed(body, Error::Window)?;
            expect(r, 0)?;
            if component_net_guid == 0
                || component_net_guid & 1 != 0
                || seen
                    .iter()
                    .any(|e| e.component_net_guid == component_net_guid)
            {
                return Err(Error::Value);
            }
            Ok(EliminatedTeam {
                index: seen.len() as u32,
                component_net_guid,
            })
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use vrf_testkit::{BitWrite, BitWriter};

    fn name(w: &mut BitWriter, slot: u32, value: &str) {
        w.int_packed(slot + 1)
            .int_packed(73 + value.len() as u32 * 8)
            .bit(false)
            .u32(value.len() as u32 + 1)
            .bytes(value.as_bytes())
            .u8(0)
            .i32(0);
    }

    fn entry(expanded: bool, teams: &[u32]) -> BitWriter {
        result(81, expanded, teams, 2)
    }

    fn result(parent: u32, expanded: bool, teams: &[u32], code: u64) -> BitWriter {
        let mut w = BitWriter::new();
        w.int_packed(9).int_packed(8);
        if expanded {
            w.int_packed(83).int_packed(3).bits(1, 3);
        }
        let winner = parent + 1 + u32::from(expanded);
        name(&mut w, winner, "Blue");
        w.int_packed(winner + 2).int_packed(3).bits(1, 3);
        if expanded {
            let mut nested = BitWriter::new();
            nested.int_packed(2);
            for (value, index) in [("Blue", 1), ("Red", 2)] {
                nested.int_packed(index);
                name(&mut nested, 86, value);
                nested
                    .int_packed(88)
                    .int_packed(32)
                    .i32(index as i32)
                    .int_packed(89)
                    .int_packed(3)
                    .bits(index.into(), 3)
                    .int_packed(90)
                    .int_packed(3)
                    .bits(index.into(), 3)
                    .int_packed(0);
            }
            nested.int_packed(0);
            w.int_packed(86)
                .int_packed(nested.bit_len())
                .extend_bits(&nested);
        }
        let outcome = parent + if expanded { 10 } else { 3 };
        w.int_packed(outcome + 1).int_packed(4).bits(code, 4);
        if !teams.is_empty() {
            let mut list = BitWriter::new();
            list.int_packed(teams.len() as u32);
            for (i, &id) in teams.iter().enumerate() {
                list.int_packed(i as u32 + 1)
                    .int_packed(outcome + 3)
                    .int_packed(if id < 128 { 8 } else { 16 })
                    .int_packed(id)
                    .int_packed(0);
            }
            list.int_packed(0);
            w.int_packed(outcome + 2)
                .int_packed(list.bit_len())
                .extend_bits(&list);
        }
        w.int_packed(0).int_packed(0);
        w
    }

    fn layout(expanded: bool) -> RoundResultLayout {
        let tag = if expanded { "13.09" } else { "13.08" };
        RoundResultLayout::for_branch(&format!("++Ares-Core+release-{tag}")).unwrap()
    }

    #[test]
    fn same_parent_handle_changes_layout_and_preserves_order_or_omission() {
        for expanded in [false, true] {
            for ids in [&[][..], &[12], &[302], &[302, 304], &[304, 302]] {
                let (raw, bits) = entry(expanded, ids).finish();
                let rows = layout(expanded).decode(&raw, bits).unwrap();
                assert_eq!(rows.len(), 1);
                let row = &rows[0];
                assert_eq!(row.result.round_number, 7);
                assert_eq!(row.result.winning_team.as_deref(), Some("Blue"));
                assert_eq!(row.result.round_result, Some(AresRoundOutcome::Detonate));
                assert_eq!(row.result.winning_team_mode, expanded.then_some(1));
                assert_eq!(
                    row.result.team_results.as_ref().map(Vec::len),
                    expanded.then_some(2)
                );
                assert_eq!(row.leaf_count(), if expanded { 12 } else { 3 } + ids.len());
                let expected = (!ids.is_empty()).then(|| {
                    ids.iter()
                        .enumerate()
                        .map(|(i, &id)| EliminatedTeam {
                            index: i as u32,
                            component_net_guid: id,
                        })
                        .collect()
                });
                assert_eq!(row.eliminated_teams, expected);
                assert!(layout(!expanded).decode(&raw, bits).is_err());
            }
        }
        assert!(RoundResultLayout::for_branch("13.08").is_none());
    }

    #[test]
    fn wire_outcomes_preserve_sentinels_and_special_modes() {
        for expanded in [false, true] {
            for code in [
                AresRoundOutcome::Cheat,
                AresRoundOutcome::RoundOutcomeCount,
                AresRoundOutcome::Invalid,
            ] {
                let (raw, bits) = result(81, expanded, &[], code as u64).finish();
                let rows = layout(expanded).decode(&raw, bits).unwrap();
                assert_eq!(rows[0].result.round_result, Some(code));
            }
        }
    }

    #[test]
    fn short_recordings_only_support_omitted_eliminated_teams() {
        for (version, parent) in [("12.10", 95), ("12.11", 95), ("13.00", 92)] {
            let branch = format!("++Ares-Core+release-{version}");
            let layout = RoundResultLayout::for_branch(&branch).unwrap();
            let (raw, bits) = result(parent, false, &[], 2).finish();
            assert_eq!(layout.decode(&raw, bits).unwrap()[0].result.round_number, 7);
            for ids in [&[12][..], &[302], &[302, 304]] {
                let (raw, bits) = result(parent, false, ids, 2).finish();
                assert_eq!(layout.decode(&raw, bits), Err(Error::Scope));
            }
        }
    }

    #[test]
    fn rejects_truncated_repeated_out_of_order_and_noncanonical_lists() {
        let layout = layout(false);
        for ids in [
            &[0][..],
            &[7],
            &[302, 302],
            &[12, 14],
            &[12, 302],
            &[302, 14],
            &[302, 304, 306],
        ] {
            let (raw, bits) = entry(false, ids).finish();
            assert!(layout.decode(&raw, bits).is_err());
        }
        let w = entry(false, &[302, 304]);
        for end in 0..w.len() {
            let (raw, bits) = w[..end].to_vec().finish();
            assert!(layout.decode(&raw, bits).is_err());
        }
        let list = w.len() - 128;
        for delta in [0, 8, 16, 24, 48, 56, 64, 72, 96, 104] {
            let mut bad = w.clone();
            bad[list + delta] ^= true;
            let (raw, bits) = bad.finish();
            assert!(layout.decode(&raw, bits).is_err());
        }
    }
}

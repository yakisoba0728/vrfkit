//! Loss count and recipient are separate sparse game-state properties.
//! Team reference zero is an explicit clear. A missing team is unknown.
use crate::{
    ReplayRecords,
    gameplay::{
        Team,
        actors::Actors,
        counters::{self, Position, Write},
    },
    groups::BOMB_GAME_STATE,
    wire::health,
};
use std::collections::BTreeMap;

const STREAK: &str = "CurrentLossStreak";
const TEAM: &str = "LossStreakTeam";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Recipient {
    pub position: Position,
    pub component: u32,
    pub team: Option<Team>,
}

/// State after the last selected write in a packet. Each member retains
/// the last observed position and a separate current-packet presence bit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Observation {
    pub last: Position,
    pub streak: Option<Write>,
    pub recipient: Option<Recipient>,
    pub streak_present: bool,
    pub team_present: bool,
}

#[derive(Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct History {
    pub observations: Vec<Observation>,
    pub refused: Vec<u64>,
}

impl History {
    pub fn for_game(&self, state: u32) -> impl Iterator<Item = &Observation> {
        self.observations
            .iter()
            .filter(move |o| o.last.source.actor_net_guid == state)
    }

    pub fn counts(&self) -> impl Iterator<Item = Write> + '_ {
        self.observations
            .iter()
            .filter(|o| o.streak_present)
            .filter_map(|o| o.streak)
    }

    pub fn recipients(&self) -> impl Iterator<Item = Recipient> + '_ {
        self.observations
            .iter()
            .filter(|o| o.team_present)
            .filter_map(|o| o.recipient)
    }
}

fn slot(version: &str) -> u32 {
    match version.strip_prefix("china-").unwrap_or(version) {
        "11.06" => 151,
        v if v <= "12.05" => 153,
        "12.06" | "12.07" | "12.08" | "13.00" | "13.01" => 156,
        "12.09" | "12.10" | "12.11" => 159,
        "13.02" => 144,
        "13.04" => 145,
        "13.05" | "13.06" => 149,
        "13.08" => 130,
        _ => 137,
    }
}

#[derive(Default)]
pub(in crate::gameplay) struct Builder {
    history: History,
    latest: BTreeMap<u32, usize>,
}

impl Builder {
    pub fn observe(
        &mut self,
        actors: &Actors,
        batch: ReplayRecords<'_>,
        first: u64,
        version: &str,
    ) {
        let slot = slot(version);
        for (i, row) in batch.fields.iter().enumerate() {
            let name = row.field_name.as_deref();
            if !(row.handle == slot
                || row.handle == slot + 1
                || matches!(name, Some(STREAK | TEAM)))
                || vrf_decode::canonical_group(&row.group_path) != BOMB_GAME_STATE
            {
                continue;
            }
            let at = Position::new(row, first + i as u64);
            let state = row.actor_net_guid;
            let data = self.history.observations.as_mut_slice();
            let previous = self.latest.get(&state).map(|&index| data[index]);
            let same = previous.is_some_and(|p| p.last.source.packet_id == row.packet_id);
            let mut next = Observation {
                last: at,
                streak: previous.and_then(|p| p.streak),
                recipient: previous.and_then(|p| p.recipient),
                streak_present: same && previous.is_some_and(|p| p.streak_present),
                team_present: same && previous.is_some_and(|p| p.team_present),
            };
            let decoded = (|| {
                if row.object_net_guid.is_some()
                    || actors.class_at(row)? != row.group_path.as_ref()
                    || previous.is_some_and(|p| {
                        !p.last.precedes(at) || (same && p.last.source.time_ms != row.time_ms)
                    })
                {
                    return None;
                }
                if counters::declared(batch.schema, row, slot, STREAK, 1863385026)
                    && !next.streak_present
                {
                    next.streak = Some(Write {
                        position: at,
                        value: health::field_int(row).ok()?,
                    });
                    next.streak_present = true;
                } else if counters::declared(batch.schema, row, slot + 1, TEAM, 22256526)
                    && !next.team_present
                {
                    let component = health::field_guid(row).ok()?;
                    let team = if component == 0 {
                        None
                    } else {
                        Some(Team::from_component(batch.schema, state, component)?)
                    };
                    next.recipient = Some(Recipient {
                        position: at,
                        component,
                        team,
                    });
                    next.team_present = true;
                } else {
                    return None;
                }
                Some(next)
            })();
            if let Some(update) = decoded {
                if same {
                    data[self.latest[&state]] = update;
                } else {
                    self.latest.insert(state, data.len());
                    self.history.observations.push(update);
                }
            } else {
                self.latest.remove(&state);
                self.history.refused.push(at.field_row_ordinal);
            }
        }
    }

    pub fn finish(self) -> History {
        self.history
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        FieldRecord, FieldValue,
        gameplay::tests::{declaration, group, open, packet},
    };
    use vrf_schema::{NetGuidCache, NetworkGuid};

    fn field(packet: u32, team: bool, n: u32) -> FieldRecord {
        let mut f = declaration(packet, 2, n);
        f.time_ms = 100 + packet;
        f.group_path = BOMB_GAME_STATE.into();
        if team {
            f.field_name = Some(TEAM.into());
            f.handle = 138;
            f.compatible_checksum = Some(22256526);
        } else {
            f.field_name = Some(STREAK.into());
            f.handle = 137;
            f.compatible_checksum = Some(1863385026);
            f.raw_bits = Some(n.to_le_bytes().to_vec().into());
            f.bit_count = 32;
        }
        f
    }

    fn read(fields: &[FieldRecord], outer: u32) -> History {
        let mut actors = Actors::default();
        actors.observe(&open(2, BOMB_GAME_STATE), |_| true);
        let mut cache = NetGuidCache::new();
        group(
            &mut cache,
            1,
            BOMB_GAME_STATE,
            &[(137, STREAK, 1863385026), (138, TEAM, 22256526)],
        );
        cache
            .set_net_guid_path(42, "RedTeam", Some(NetworkGuid(outer)))
            .unwrap();
        let mut builder = Builder::default();
        builder.observe(&actors, packet(&cache, &[], fields), 0, "china-13.11");
        builder.finish()
    }

    #[test]
    fn separate_sparse_count_and_team_preserve_an_explicit_clear() {
        let h = read(
            &[
                field(1, false, 2),
                field(1, true, 42),
                field(2, true, 0),
                field(3, false, 0),
            ],
            2,
        );
        assert!(h.refused.is_empty());
        let [both, clear, count] = h.observations.as_slice() else {
            panic!()
        };
        assert_eq!(both.recipient.unwrap().team, Some(Team::Red));
        assert!(both.streak_present && both.team_present);
        assert!(!clear.streak_present && clear.team_present);
        assert_eq!(clear.streak.unwrap().value, 2);
        assert_eq!(count.recipient.unwrap().position.field_row_ordinal, 2);
        assert_eq!(count.recipient.unwrap().team, None);
        assert_eq!(h.counts().map(|w| w.value).collect::<Vec<_>>(), [2, 0]);
        assert_eq!(
            h.recipients().map(|r| r.component).collect::<Vec<_>>(),
            [42, 0]
        );
    }

    #[test]
    fn wrong_outer_duplicate_and_mismatched_scalar_fail_closed() {
        assert_eq!(read(&[field(1, true, 42)], 4).refused, [0]);
        assert_eq!(
            read(&[field(1, true, 42), field(1, true, 42)], 2).refused,
            [1]
        );
        let mut invalid = field(1, false, 2);
        invalid.value = FieldValue::I64(3);
        let h = read(&[invalid, field(2, true, 42)], 2);
        assert_eq!(h.refused, [0]);
        assert!(h.observations[0].streak.is_none());
    }
    #[test]
    fn measured_layouts_are_nonmonotonic() {
        for (v, h) in [
            ("11.06", 151),
            ("12.05", 153),
            ("12.08", 156),
            ("12.10", 159),
            ("13.00", 156),
            ("13.02", 144),
            ("13.04", 145),
            ("13.06", 149),
            ("13.08", 130),
            ("china-13.11", 137),
        ] {
            assert_eq!(slot(v), h);
        }
    }
}

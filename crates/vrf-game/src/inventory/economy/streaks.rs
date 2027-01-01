#![forbid(unsafe_code)]

//! Sparse loss streak writes gathered by the review projection. An explicit
//! null recipient clears the team without erasing the prior count.
use crate::{
    Team,
    actors::Actors,
    counters::{Position, Write, declared},
    groups::STATE,
};
use std::collections::BTreeMap;
use vrf_decode::wire::health;
use vrf_engine::ReplayRecords;
use vrf_records::{FieldRecord, PacketSchema};

const STREAK: &str = "CurrentLossStreak";
const TEAM: &str = "LossStreakTeam";
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Recipient {
    pub position: Position,
    pub component: u32,
    pub team: Option<Team>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Observation {
    pub last: Position,
    pub streak: Option<Write>,
    pub recipient: Option<Recipient>,
    pub streak_present: bool,
    pub team_present: bool,
}

#[derive(Default, Debug, PartialEq, Eq)]
pub struct History {
    pub observations: Vec<Observation>,
    pub refused: Vec<u64>,
}
impl History {
    pub fn for_game(&self, state: u32) -> impl Iterator<Item = &Observation> {
        self.observations
            .iter()
            .filter(move |row| row.last.source.actor_net_guid == state)
    }
    pub fn counts(&self) -> impl Iterator<Item = Write> + '_ {
        self.observations
            .iter()
            .filter(|row| row.streak_present)
            .filter_map(|row| row.streak)
    }
    pub fn recipients(&self) -> impl Iterator<Item = Recipient> + '_ {
        self.observations
            .iter()
            .filter(|row| row.team_present)
            .filter_map(|row| row.recipient)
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
pub(crate) struct Builder {
    history: History,
    latest: BTreeMap<u32, usize>,
}
impl Builder {
    pub fn observe(&mut self, actors: &Actors, rows: ReplayRecords<'_>, first: u64, version: &str) {
        let base = slot(version);
        for (i, row) in rows.fields.iter().enumerate() {
            if !(base..=base + 1).contains(&row.handle)
                && !matches!(row.field_name.as_deref(), Some(STREAK | TEAM))
            {
                continue;
            }
            if vrf_decode::canonical_group(&row.group_path) != STATE {
                continue;
            }
            let position = Position::new(row, first + i as u64);
            let state = row.actor_net_guid;
            let previous = self
                .latest
                .get(&state)
                .map(|&index| self.history.observations[index]);
            let same = previous.is_some_and(|p| p.last.source.packet_id == row.packet_id);
            let current = Observation {
                last: position,
                streak: previous.and_then(|p| p.streak),
                recipient: previous.and_then(|p| p.recipient),
                streak_present: same && previous.is_some_and(|p| p.streak_present),
                team_present: same && previous.is_some_and(|p| p.team_present),
            };
            let ordered = previous.is_none_or(|p| {
                p.last.precedes(position) && (!same || p.last.source.time_ms == row.time_ms)
            });
            let next = (ordered
                && row.object_net_guid.is_none()
                && actors.class_at(row) == Some(&row.group_path))
            .then(|| current.update(rows.schema, base, row))
            .flatten();
            match next {
                Some(result) if same => self.history.observations[self.latest[&state]] = result,
                Some(result) => {
                    self.latest.insert(state, self.history.observations.len());
                    self.history.observations.push(result);
                }
                None => {
                    self.latest.remove(&state);
                    self.history.refused.push(position.field_row_ordinal);
                }
            }
        }
    }
    pub fn finish(self) -> History {
        self.history
    }
}

impl Observation {
    fn update(mut self, schema: PacketSchema<'_>, base: u32, row: &FieldRecord) -> Option<Self> {
        let position = self.last;
        if !self.streak_present && declared(schema, row, base, STREAK, 1_863_385_026) {
            self.streak = Some(Write {
                position,
                value: health::field_int(row).ok()?,
            });
            self.streak_present = true;
        } else if !self.team_present && declared(schema, row, base + 1, TEAM, 22_256_526) {
            let component = health::field_guid(row).ok()?;
            let team = if component == 0 {
                None
            } else {
                Some(Team::from_component(schema, row.actor_net_guid, component)?)
            };
            self.recipient = Some(Recipient {
                position,
                component,
                team,
            });
            self.team_present = true;
        } else {
            return None;
        }
        Some(self)
    }
}

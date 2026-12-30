#![forbid(unsafe_code)]

//! The roster is finalized across the whole stream. In contrast, an item
//! class must also have been visible when an observation used it.

use crate::{Counters, ViewError, add, model::Player};
use std::{collections::BTreeMap, sync::Arc};
use vrf_game::{
    BodyClaim, Roster, Team,
    classes::{self, Agent, Asset},
    health, scores,
};
use vrf_records::{ActorRecord, FieldRecord, FxHashMap, FxHashSet};

#[derive(Clone, Copy)]
struct Stamp {
    ms: u32,
    packet: u32,
}

impl Stamp {
    fn reached(self, ms: u32, packet: u32) -> bool {
        self.ms <= ms && self.packet <= packet
    }
}

struct Lifetime {
    path: Arc<str>,
    asset: Option<Asset>,
    open: Stamp,
    wake: Stamp,
    sleep: Option<Stamp>,
    close: Option<Stamp>,
    channel: u32,
}

impl Lifetime {
    fn start(row: &ActorRecord, stamp: Stamp) -> Option<Self> {
        let path = row.class_path.as_ref()?;
        if row.event != "open" {
            return None;
        }
        let asset = Asset::identify(path);
        if asset.is_none() && classes::lookup(path).is_none() {
            return None;
        }
        Some(Self {
            path: path.clone(),
            asset,
            open: stamp,
            wake: stamp,
            sleep: None,
            close: None,
            channel: row.channel_index,
        })
    }

    fn advance(&mut self, row: &ActorRecord, at: Stamp) -> bool {
        if self.close.is_some()
            || !self.sleep.unwrap_or(self.wake).reached(at.ms, at.packet)
            || row
                .class_path
                .as_ref()
                .is_some_and(|path| path != &self.path)
        {
            return false;
        }
        match row.event {
            "open" if self.sleep.is_some() && row.class_path.is_some() => {
                self.wake = at;
                self.sleep = None;
                self.channel = row.channel_index;
            }
            "dormant" if row.channel_index == self.channel && self.sleep.is_none() => {
                self.sleep = Some(at);
            }
            "close" if row.channel_index == self.channel => self.close = Some(at),
            _ => return false,
        }
        true
    }

    // A field in a closing packet can precede the close. A sampled pose,
    // however, needs a lifetime strictly open at the observation.
    fn admits_field(&self, row: &FieldRecord) -> bool {
        let at = Stamp {
            ms: row.time_ms,
            packet: row.packet_id,
        };
        row.channel_index == self.channel
            && self.wake.reached(at.ms, at.packet)
            && self.sleep.is_none_or(|s| at.reached(s.ms, s.packet))
            && self.close.is_none_or(|s| at.reached(s.ms, s.packet))
    }

    fn visible(&self, t: u32, packet: Option<u32>) -> bool {
        self.open.ms <= t
            && packet.is_none_or(|p| self.open.packet <= p)
            && self
                .close
                .is_none_or(|end| t <= end.ms && packet.map_or(t < end.ms, |p| p < end.packet))
    }
}

#[derive(Default)]
pub(crate) struct Classes {
    known: FxHashMap<u32, Lifetime>,
    rejected: FxHashSet<u32>,
}

impl Classes {
    pub fn observe(&mut self, rows: &[ActorRecord]) {
        for row in rows {
            let id = row.actor_net_guid;
            if id == 0 || id & 1 != 0 || self.rejected.contains(&id) {
                continue;
            }
            let at = Stamp {
                ms: row.time_ms,
                packet: row.packet_id,
            };
            if let Some(old) = self.known.get_mut(&id) {
                if old.advance(row, at) {
                    continue;
                }
                self.known.remove(&id);
            } else if let Some(actor) = Lifetime::start(row, at) {
                self.known.insert(id, actor);
                continue;
            }
            // An incompatible reuse must invalidate all earlier references.
            self.rejected.insert(id);
        }
    }

    pub fn path(&self, id: u32, t: u32, packet: Option<u32>) -> Option<&str> {
        let life = self.known.get(&id)?;
        life.visible(t, packet).then_some(&life.path)
    }

    pub fn asset(&self, id: u32, t: u32) -> Option<Asset> {
        let life = self.known.get(&id)?;
        life.visible(t, None).then_some(life.asset?)
    }

    pub fn firearm(&self, id: u32) -> Option<&str> {
        let life = self.known.get(&id)?;
        life.asset?.firearm()?;
        Some(&life.path)
    }

    pub fn on_channel(&self, row: &FieldRecord) -> bool {
        self.known
            .get(&row.actor_net_guid)
            .is_some_and(|life| life.admits_field(row))
    }

    pub fn armor(&self, id: u32, t: u32, packet: Option<u32>) -> Option<&'static str> {
        let life = self.known.get(&id)?;
        let Asset::Armor(name) = life.asset? else {
            return None;
        };
        life.visible(t, packet).then_some(name)
    }

    fn agent(&self, body: u32) -> Option<Agent> {
        match self.known.get(&body)?.asset? {
            Asset::Body(agent) => Some(agent),
            _ => None,
        }
    }
}

#[derive(Default)]
pub(crate) struct Players {
    pub rows: Vec<Player>,
    pub bodies: BTreeMap<u32, u32>,
    states: BTreeMap<u32, u32>,
}

impl Players {
    #[cfg(test)]
    pub fn fixture() -> Self {
        Self {
            rows: [1, 2]
                .map(|id| Player {
                    id,
                    label: format!("Player {id}"),
                    team: None,
                    agent: None,
                })
                .into(),
            bodies: BTreeMap::from([(2, 1), (4, 1), (6, 2)]),
            states: BTreeMap::from([(10, 1), (12, 2)]),
        }
    }

    pub fn resolve(
        roster: &Roster,
        score: &scores::History,
        classes: &Classes,
        diag: &mut Counters,
    ) -> Result<Self, ViewError> {
        add(diag, "ambiguousPawns", roster.conflicts().count() as u64);
        let mut players = Self::default();
        for source in roster.players() {
            let id = 1 + players.rows.len() as u32;
            let state = source.player_state_net_guid;
            players.states.insert(state, id);
            let mut agent = None;
            let mut conflict = false;
            for &body in &source.character_net_guids {
                if matches!(
                    roster.body(body),
                    BodyClaim::Earlier(_) | BodyClaim::LastNonzero(_)
                ) {
                    players.bodies.insert(body, id);
                    if let Some(a) = classes.agent(body) {
                        conflict |= agent.replace(a).is_some_and(|old| old != a);
                    }
                }
            }
            if conflict || agent.is_none() {
                add(diag, "unknownAgent", 1);
                agent = None;
            }
            let reported = source.team();
            let side = score.sides.get(&state).map(|s| s.team);
            let team = if reported.zip(side).is_some_and(|(a, b)| a != b)
                || (reported.is_none() && !source.team_reports.is_empty())
            {
                add(diag, "conflictingTeam", 1);
                None
            } else {
                reported.or(side).map(Team::as_str)
            };
            players.rows.push(Player {
                id,
                team,
                agent: agent.map(Agent::codename),
                label: format!("Player {id}"),
            });
        }
        if players.rows.is_empty() {
            Err(ViewError::Roster)
        } else {
            Ok(players)
        }
    }

    pub fn state(&self, state: u32) -> Option<u32> {
        self.states.get(&state).copied()
    }

    pub fn body(&self, body: u32) -> Option<u32> {
        self.bodies.get(&body).copied()
    }

    pub fn pair(&self, state: u32, body: u32) -> Option<u32> {
        self.state(state).filter(|&id| self.body(body) == Some(id))
    }

    pub fn bound(&self, body: health::Body) -> Option<u32> {
        self.pair(body.player_state_net_guid, body.character_net_guid)
    }
}

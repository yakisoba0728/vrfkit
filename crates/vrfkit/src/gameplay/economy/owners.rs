//! A controller must identify one info actor and one subject-bearing
//! PlayerState at each observation. A later clear cannot repair an
//! unlinked observation or transfer its balance to the next player.

use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};

use super::{Coverage, PlayerRoundInfo, Roster, Snapshot};

type Point = (u32, u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Side {
    Info,
    Player,
}

#[derive(Default)]
pub(super) struct Updates {
    owners: BTreeMap<(Point, Side, u32), Option<u32>>,
    rows: Vec<Delta>,
}

pub(super) struct Delta {
    pub point: Point,
    pub ordinal: u64,
    pub actor: u32,
    pub info: PlayerRoundInfo,
}

impl Updates {
    pub fn owner(&mut self, point: Point, side: Side, actor: u32, owner: u32) {
        self.owners
            .entry((point, side, actor))
            .and_modify(|prior| {
                if *prior != Some(owner) {
                    *prior = None;
                }
            })
            .or_insert(Some(owner));
    }

    pub fn push(&mut self, delta: Delta) {
        self.rows.push(delta);
    }

    pub fn finish(mut self, roster: &Roster, counts: &mut Coverage) -> Vec<Snapshot> {
        counts.ambiguous_owner_updates =
            self.owners.values().filter(|v| v.is_none()).count() as u64;
        let mut owners = self.owners.into_iter().peekable();
        let mut info = Links::default();
        let mut players = Links::default();
        let mut snapshots = BTreeMap::new();
        self.rows.sort_unstable_by_key(|r| (r.point, r.ordinal));
        for row in self.rows {
            while let Some(((_, side, actor), controller)) =
                owners.next_if(|((point, _, _), _)| *point <= row.point)
            {
                match side {
                    Side::Info => &mut info,
                    Side::Player => &mut players,
                }
                .update(actor, controller);
            }
            let player = info
                .controllers
                .get(&row.actor)
                .filter(|&&controller| info.only(controller) == Some(row.actor))
                .and_then(|&controller| players.only(controller))
                .filter(|&actor| {
                    actor != row.actor && roster.state(actor).is_some_and(|p| p.subject.is_some())
                });
            match snapshots.entry((row.actor, row.info.index)) {
                Entry::Vacant(v) => {
                    v.insert(Snapshot::new(row, player));
                }
                Entry::Occupied(mut v) => v.get_mut().merge(row, player),
            }
        }
        snapshots.into_values().collect()
    }
}

#[derive(Default)]
struct Links {
    controllers: BTreeMap<u32, u32>,
    actors: BTreeMap<u32, BTreeSet<u32>>,
}

impl Links {
    fn update(&mut self, actor: u32, controller: Option<u32>) {
        if let Some(old) = self.controllers.remove(&actor) {
            if let Some(actors) = self.actors.get_mut(&old) {
                actors.remove(&actor);
            }
        }
        if let Some(controller) = controller.filter(|&c| c != 0) {
            self.controllers.insert(actor, controller);
            self.actors.entry(controller).or_default().insert(actor);
        }
    }

    fn only(&self, controller: u32) -> Option<u32> {
        let actors = self.actors.get(&controller)?;
        actors.first().copied().filter(|_| actors.len() == 1)
    }
}

impl Snapshot {
    pub(super) fn new(delta: Delta, player: Option<u32>) -> Self {
        Self {
            owner_info_net_guid: delta.actor,
            first_parent_row_ordinal: delta.ordinal,
            last_parent_row_ordinal: delta.ordinal,
            player_state_net_guid: player,
            round: None,
            info: delta.info,
            start_money: None,
            total_money_granted: None,
            end_money_before_rewards: None,
            money_low: None,
            last_money: None,
        }
    }

    fn merge(&mut self, delta: Delta, player: Option<u32>) {
        self.last_parent_row_ordinal = delta.ordinal;
        if self.player_state_net_guid != player {
            self.player_state_net_guid = None;
        }
        let old = &mut self.info;
        let next = delta.info;
        old.round_number = next.round_number.or(old.round_number);
        old.start_of_round_money = next.start_of_round_money.or(old.start_of_round_money);
        old.start_of_round_loadout_value = next
            .start_of_round_loadout_value
            .or(old.start_of_round_loadout_value);
        old.end_of_round_money = next.end_of_round_money.or(old.end_of_round_money);
        old.end_of_round_loadout_value = next
            .end_of_round_loadout_value
            .or(old.end_of_round_loadout_value);
    }
}

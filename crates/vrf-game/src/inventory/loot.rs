#![forbid(unsafe_code)]

//! Main-stream pickup calls, weapon releases and item storage markers.
//!
//! A pickup can precede another launch of the same item. Only [Transfer]s
//! have a corroborating inventory receipt. Storage markers also cover
//! abilities and equipment and do not themselves imply a weapon save.
//! All GUIDs are replay-local. [Builder] can share a walk with other sinks.

pub(crate) mod evidence;
use crate::{MatchError, RoundPhase, SpikeCustody, classes::Asset, economy, items, projection};
pub use crate::{
    items::{Position, Relation, Replacement, Route},
    review::Error,
};
use evidence::Evidence;
use std::{collections::BTreeMap, sync::Arc};
use vrf_engine::{ReplayEvent, ReplaySummary};

const STORE: &str = "MulticastOnItemMovedToPersistentData";
const PICKUP: &str = "MulticastItemPickedUp.Item";

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Pickup {
    pub position: Position,
    pub round_number: Option<u32>,
    pub phase: Option<RoundPhase>,
    pub player_state_net_guid: Option<u32>,
    pub item_net_guid: u32,
    pub class_path: Option<Arc<str>>,
    pub asset: Option<Asset>,
    /// The optional bCurrentWasDropped argument. Absence is distinct from false.
    pub current_was_dropped: Option<bool>,
    pub transfer: Option<Transfer>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Transfer {
    pub route: Route,
    pub sender_player_state_net_guid: u32,
    pub release: Position,
    pub relation: Option<Relation>,
    pub previous_item: Option<u32>,
    pub previous_weapon: Option<&'static str>,
    pub replacement: Replacement,
    pub confirmed_ms: u32,
    /// The same item stayed in this holder's slot until this storage marker.
    pub saved_at: Option<Position>,
}

impl Pickup {
    pub fn time_ms(&self) -> u32 {
        self.position.source.time_ms
    }
    pub fn picker_actor_net_guid(&self) -> u32 {
        self.position.source.actor_net_guid
    }

    /// Compare confirmed swaps using a caller's patch-specific prices or
    /// ranking. Missing prior slot evidence never means a free weapon.
    pub fn is_upgrade_by(&self, rank: impl Fn(&str) -> Option<u32>) -> Option<bool> {
        let transfer = self.transfer?;
        if matches!(
            transfer.replacement,
            Replacement::Unconfirmed | Replacement::None
        ) {
            return None;
        }
        Some(rank(self.asset?.firearm()?)? > rank(transfer.previous_weapon?)?)
    }

    /// An enemy weapon received after buy close with at most the supplied
    /// starting credits. Uses the player's StartOfRoundMoney balance in a
    /// unique economy snapshot from this replay. This is an individual
    /// budget heuristic, independent of team strategy and carried gear.
    pub fn is_eco_steal(&self, economy: &economy::History, max_credits: u32) -> Option<bool> {
        if self.transfer?.relation? != Relation::Enemy {
            return Some(false);
        }
        match self.phase? {
            RoundPhase::BuyPhaseEnd | RoundPhase::UnnamedPostRound => {}
            RoundPhase::Unknown(_) => return None,
            _ => return Some(false),
        }
        let player = self.player_state_net_guid?;
        let round = self.round_number?;
        let snapshot = projection::one(economy.snapshots().iter().filter(|s| {
            s.player_state_net_guid == Some(player)
                && s.round.is_some_and(|r| r.round_number == round)
        }))?;
        let balance = snapshot.start_money?;
        if balance.reset.is_some() || balance.source.time_ms > self.time_ms() {
            return None;
        }
        Some(u32::try_from(balance.value).ok()? <= max_credits)
    }

    /// A post-round pickup with subsequent storage evidence. A truncated
    /// replay or missing storage evidence cannot disprove a save.
    pub fn is_post_round_save(&self) -> Option<bool> {
        match self.phase? {
            RoundPhase::UnnamedPostRound => self.transfer?.saved_at.map(|_| true),
            RoundPhase::Unknown(_) => None,
            _ => Some(false),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Drop {
    pub position: Position,
    pub round_number: Option<u32>,
    pub item_net_guid: u32,
    pub weapon: &'static str,
    pub player_state_net_guid: u32,
    pub actor_net_guid: u32,
    pub target: items::Kind,
    pub ground: Option<Position>,
    pub received_at: Option<Position>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Storage {
    pub position: Position,
    /// Round containing the marker (often the next round's reset).
    pub round_number: Option<u32>,
    pub class_path: Arc<str>,
    pub asset: Option<Asset>,
    pub previous_player_state_net_guid: Option<u32>,
    pub returned_at: Option<Position>,
}

#[derive(Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct History {
    pub pickups: Vec<Pickup>,
    pub drops: Vec<Drop>,
    pub storage: Vec<Storage>,
    /// Includes loose and proxy intervals even without a pickup RPC.
    pub spike: SpikeCustody,
    pub match_error: Option<MatchError>,
    /// First field ordinals of rejected pickup and storage calls.
    pub refused: Vec<u64>,
}

#[derive(Default)]
pub struct Builder {
    evidence: Evidence,
    storage: Vec<Position>,
    candidates: Vec<u64>,
    refused: Vec<u64>,
}

history!(evidence::ROUTES);

impl Builder {
    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        let base = self.evidence.observe(event)?;
        if let (ReplayEvent::Records(rows), Some(first)) = (event, base) {
            for (i, row) in rows.fields.iter().enumerate() {
                let ordinal = first + i as u64;
                match row.field_name.as_deref() {
                    Some(PICKUP) => self.candidates.push(ordinal),
                    Some(STORE) => {
                        if self.evidence.marker(rows.schema, row, STORE) {
                            self.storage.push(Position::new(row, ordinal));
                        } else {
                            self.refused.push(ordinal);
                        }
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }

    pub fn finish(self, replay: &ReplaySummary) -> Result<History, Error> {
        let (context, game, items) = self.evidence.finish(replay)?;
        let rounds = game.as_ref().ok().map(|g| &g.rounds);
        let number = |time| rounds?.at(time)?.round_number();
        let actors = context.actors();
        let mut history = History {
            refused: self.refused,
            ..History::default()
        };
        let transfers = items
            .receipts
            .iter()
            .map(|r| (r.pickup.first.row(), r))
            .collect::<BTreeMap<_, _>>();
        let weapons = items
            .items
            .iter()
            .map(|i| (i.generation, i))
            .collect::<BTreeMap<_, _>>();
        let stored = items
            .storage
            .iter()
            .map(|s| (s.marker.row(), s))
            .collect::<BTreeMap<_, _>>();
        let saves = items
            .storage
            .iter()
            .filter(|s| {
                self.storage
                    .binary_search_by_key(&s.marker.row(), |p| p.field_row_ordinal)
                    .is_ok()
            })
            .map(|s| ((s.item, s.previous.slot.contents.row()), s))
            .collect::<BTreeMap<_, _>>();
        for p in &items.pickups {
            let Some(id) = p.first.value else { continue };
            let position = p.first.position;
            let class_path = actors
                .get(id)
                .filter(|a| a.active(position.source))
                .map(|a| a.class.clone());
            let transfer = transfers.get(&p.first.row()).and_then(|r| {
                let drop = items.releases.get(r.release)?;
                let previous_weapon = r
                    .previous_item
                    .and_then(|old| Asset::identify(&actors.get(old)?.class)?.firearm());
                let saved_at = saves
                    .get(&(r.item, r.holder.slot.contents.row()))
                    .filter(|s| {
                        s.previous.player == r.holder.player
                            && s.departure.is_some()
                            && position.precedes(s.marker.position)
                    })
                    .map(|s| s.marker.position);
                Some(Transfer {
                    route: r.route,
                    sender_player_state_net_guid: drop.sender.player,
                    release: drop.owner.position,
                    relation: r.relation,
                    previous_item: r.previous_item,
                    previous_weapon,
                    replacement: r.replacement,
                    confirmed_ms: r.confirmed_ms(),
                    saved_at,
                })
            });
            history.pickups.push(Pickup {
                position,
                round_number: number(p.first.time_ms()),
                phase: rounds
                    .and_then(|t| t.phase_before(p.first.row()))
                    .map(|p| p.phase),
                player_state_net_guid: p.player,
                item_net_guid: id,
                asset: class_path.as_deref().and_then(Asset::identify),
                class_path,
                current_was_dropped: p.dropped,
                transfer,
            });
        }
        history
            .refused
            .extend(self.candidates.into_iter().filter(|row| {
                history
                    .pickups
                    .binary_search_by_key(row, |p| p.position.field_row_ordinal)
                    .is_err()
            }));
        for position in self.storage {
            let Some(actor) = actors.get(position.source.actor_net_guid) else {
                history.refused.push(position.field_row_ordinal);
                continue;
            };
            let record = stored.get(&position.field_row_ordinal);
            history.storage.push(Storage {
                position,
                round_number: number(position.source.time_ms),
                class_path: actor.class.clone(),
                asset: Asset::identify(&actor.class),
                previous_player_state_net_guid: record.map(|s| s.previous.player),
                returned_at: record.and_then(|s| s.end).map(|w| w.position),
            });
        }
        let received = items
            .receipts
            .iter()
            .map(|r| (r.release, r.pickup.first.position))
            .collect::<BTreeMap<_, _>>();
        for (index, drop) in items.releases.iter().enumerate() {
            let Some(item) = weapons.get(&drop.item) else {
                continue;
            };
            let start = item
                .edges
                .partition_point(|e| e.position.row() < drop.owner.row());
            let ground = item.edges[start..]
                .iter()
                .take_while(|e| e.verified() && e.after != items::Kind::Body)
                .find(|e| e.after == items::Kind::Ground)
                .map(|e| e.position.position);
            history.drops.push(Drop {
                position: drop.owner.position,
                round_number: number(drop.owner.time_ms()),
                item_net_guid: drop.item.guid,
                weapon: item.weapon,
                player_state_net_guid: drop.sender.player,
                actor_net_guid: drop.sender.body,
                target: drop.target,
                ground,
                received_at: received.get(&index).copied(),
            });
        }
        history.refused.sort_unstable();
        match game {
            Ok(game) => history.spike = game.custody,
            Err(error) => history.match_error = Some(error),
        }
        Ok(history)
    }
}

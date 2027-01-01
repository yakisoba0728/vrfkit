#![forbid(unsafe_code)]

use super::{CrosshairHistory, CrosshairSettings, CrosshairUpdate, wire::Block};
use crate::{Subject, counters, projection, records::same_source, roster::read_account};
use std::sync::Arc;
use vrf_engine::{RecordOrder, ReplayEvent, ReplayRecords, ReplaySummary};
use vrf_records::{FieldRecord, FxHashMap, NetGuid, PacketSchema};

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("incomplete or out-of-order main stream for crosshair observations")]
    Incomplete,
    #[error("non-finite replay frame time")]
    Clock,
}

#[derive(Default)]
struct Player {
    class: Arc<str>,
    channel: u32,
    dormant: bool,
    subject: Option<Subject>,
    slot: Option<usize>,
    settings: CrosshairSettings,
    unmatched: u32,
    partial: bool,
}

impl Player {
    fn merge(&mut self, schema: PacketSchema<'_>, fields: &[FieldRecord]) -> Option<Block> {
        let group = schema.group(&self.class)?;
        for row in fields {
            if counters::declared(schema, row, 23, "Subject", 739_601_100) {
                self.subject = read_account(row);
            }
        }

        let block = Block::locate(group)?;
        let mut changed = false;
        for row in fields {
            let Some(leaf) = block.leaf(row.handle) else {
                continue;
            };
            self.unmatched = self.unmatched.max(block.unmatched);
            if leaf.apply(&mut self.settings, row, group).is_some() {
                changed = true;
            } else {
                self.partial = true;
            }
        }
        changed.then_some(block)
    }
}

/// A one-pass main-stream observer. Offer each borrowed event once, including
/// metadata. Checkpoints have independent state and are ignored. The observer
/// can also be given directly to [vrf_engine::ReplayReader::project].
#[derive(Default)]
pub struct CrosshairObserver {
    branch: Option<String>,
    order: RecordOrder,
    players: FxHashMap<u32, Player>,
    next_slot: usize,
    updates: Vec<CrosshairUpdate>,
    error: Option<Error>,
}

impl CrosshairObserver {
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns just the new snapshots. They are provisional until [Self::finish].
    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<&[CrosshairUpdate], Error> {
        let start = self.updates.len();
        sticky!(self, {
            projection::enter(&mut self.branch, event, Error::Incomplete)?;
            if let ReplayEvent::Records(rows) = event {
                self.order.record(*rows).ok_or(Error::Incomplete)?;
                self.packet(*rows);
            }
            Ok(())
        })?;
        Ok(&self.updates[start..])
    }

    fn packet(&mut self, rows: ReplayRecords<'_>) {
        // A closing actor can still send a final write in this packet. An
        // intervening reopen cancels retirement and only dormancy preserves
        // the previous profile, even when the channel changes.
        let mut retiring = FxHashMap::default();
        for actor in rows.actors {
            let guid = actor.actor_net_guid;
            if actor.event != "open" {
                if self
                    .players
                    .get(&guid)
                    .is_some_and(|p| p.channel == actor.channel_index)
                {
                    retiring.insert(guid, actor.event == "dormant");
                }
                continue;
            }
            if !NetGuid(guid).is_dynamic() {
                continue;
            }
            let resume = retiring.remove(&guid);
            let Some(class) = actor.class_path.as_ref().filter(|s| counters::player(s)) else {
                self.players.remove(&guid);
                continue;
            };
            let player = self.players.entry(guid).or_default();
            if !resume.unwrap_or(player.dormant) || &player.class != class {
                *player = Player {
                    class: class.clone(),
                    ..Player::default()
                };
            }
            player.dormant = false;
            player.channel = actor.channel_index;
        }

        // RepLayout handles increase within one sparse write. A repeated or
        // decreasing handle starts a new write, even in the same packet.
        for fields in rows.fields.chunk_by(|a, b| {
            same_source(a, b)
                && a.handle < b.handle
                && a.group_path == b.group_path
                && a.time_ms == b.time_ms
        }) {
            let row = &fields[0];
            if row.object_net_guid.is_some() || !counters::player(&row.group_path) {
                continue;
            }
            let Some(player) = self.players.get_mut(&row.actor_net_guid) else {
                continue;
            };
            if player.dormant
                || player.channel != row.channel_index
                || player.class != row.group_path
            {
                continue;
            }
            let Some(block) = player.merge(rows.schema, fields) else {
                continue;
            };
            let slot = *player.slot.get_or_insert_with(|| {
                let index = self.next_slot;
                self.next_slot += 1;
                index
            });
            self.updates.push(CrosshairUpdate {
                time_ms: row.time_ms,
                packet_index: row.packet_id,
                player_state_net_guid: row.actor_net_guid,
                player_slot: slot,
                subject: player.subject.clone(),
                settings: player.settings.clone(),
                unmatched_leaf_count: player.unmatched,
                is_partial: player.partial || player.unmatched != 0,
                wire_layout: block.layout,
            });
        }

        for (guid, dormant) in retiring {
            if dormant {
                if let Some(player) = self.players.get_mut(&guid) {
                    player.dormant = true;
                }
            } else {
                self.players.remove(&guid);
            }
        }
    }

    /// Verify coverage and keep the final snapshot even for disconnected players.
    pub fn finish(self, replay: &ReplaySummary) -> Result<CrosshairHistory, Error> {
        projection::check_clock(self.error, replay, Error::Clock)?;
        if self.branch.as_deref() != Some(projection::branch(replay))
            || !self
                .order
                .covers(replay.field_rows, replay.actor_rows, replay.packets)
        {
            return Err(Error::Incomplete);
        }
        let mut history = CrosshairHistory {
            updates: self.updates,
            ..CrosshairHistory::default()
        };
        for update in history.updates.iter().rev() {
            history
                .final_settings
                .entry(update.player_state_net_guid)
                .or_insert_with(|| update.settings.clone());
        }
        Ok(history)
    }
}

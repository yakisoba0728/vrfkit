#![forbid(unsafe_code)]

//! Opt-in main-stream diagnostics for replicated random state.
//!
//! Initial and current writes have independent baselines for each receiver
//! and actor open, including wakes from dormancy. Only the comparison survives
//! in the history. These observations do not identify draws or shot outcomes.
//!
//! [read] and [Builder] retain packet receipt times and physical write order.
//! [Counts] separates refused and unmatched rows from validated comparisons.

pub use crate::counters::Position;
use crate::{counters::declared, projection};
use vrf_decode::{Routes, wire::health::field_int};
use vrf_engine::{RecordOrder, ReplayEvent, ReplayRecords, ReplaySummary};
use vrf_records::{FieldRecord, FxHashMap, PacketSchema};

const GROUP: &str = "/Script/ShooterGame.NetworkedRandomNumberGeneratorComponent";

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("incomplete or unordered random-state stream")]
    Incomplete,
    #[error("non-finite replay frame time")]
    Clock,
    #[error("unmeasured random-state layout")]
    Unsupported,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Field {
    Initial,
    Current,
}

impl Field {
    fn decode(self, schema: PacketSchema<'_>, row: &FieldRecord) -> Option<i32> {
        let (handle, name, crc) = match self {
            Self::Initial => (2, "AuthInitialRandomSeed", 1_366_626_417),
            Self::Current => (3, "AuthCurrentRandomSeed", 373_610_236),
        };
        if schema.slot_count(GROUP) != Some(5) || !declared(schema, row, handle, name, crc) {
            return None;
        }
        field_int(row).ok()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Change {
    /// First write of this field on the receiver in this actor open.
    First,
    Repeated,
    Changed,
    /// No comparison is possible across an invalid write.
    AfterRefusal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Write {
    /// Includes packet receipt time, channel, actor and receiver object.
    pub position: Position,
    /// Zero-based actor row of this open in the main stream.
    pub actor_open_ordinal: u64,
    pub field: Field,
    pub change: Change,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Counts {
    pub first: u64,
    pub repeated: u64,
    pub changed: u64,
    pub after_refusal: u64,
    /// Missing open, wrong channel, or missing receiver.
    pub unmatched: u64,
    /// Invalid declaration, raw value or scalar projection.
    pub refused: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct History {
    pub initial: Counts,
    pub current: Counts,
    /// Validated writes in physical field order.
    pub writes: Vec<Write>,
}

// The previous words are private to a live generation and never enter a
// public value, a diagnostic or a Debug implementation.
struct Open {
    ordinal: u64,
    channel: u32,
    time_ms: u32,
    previous: FxHashMap<(u32, Field), Option<i32>>,
}

#[derive(Default)]
pub struct Builder {
    branch: Option<String>,
    order: RecordOrder,
    actors: FxHashMap<u32, Open>,
    channels: FxHashMap<u32, u32>,
    history: History,
    error: Option<Error>,
}

history!(Routes::NONE);

impl Builder {
    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        sticky!(self, {
            if let Some(branch) = projection::enter(&mut self.branch, event, Error::Incomplete)? {
                vrf_data::BuildId::for_branch(branch).ok_or(Error::Unsupported)?;
            }
            if let ReplayEvent::Records(rows) = event {
                self.packet(*rows)?;
            }
            Ok(())
        })
    }

    fn packet(&mut self, rows: ReplayRecords<'_>) -> Result<(), Error> {
        let first_actor = self.order.actors;
        let base = self.order.record(rows).ok_or(Error::Incomplete)?;
        for (i, a) in rows.actors.iter().enumerate() {
            if a.event == "open" {
                self.actors.insert(
                    a.actor_net_guid,
                    Open {
                        ordinal: first_actor + i as u64,
                        channel: a.channel_index,
                        time_ms: a.time_ms,
                        previous: FxHashMap::default(),
                    },
                );
            }
        }
        for (i, row) in rows.fields.iter().enumerate() {
            if row.group_path.as_ref() != GROUP {
                continue;
            }
            let (field, counts) = match row.handle {
                2 => (Field::Initial, &mut self.history.initial),
                3 => (Field::Current, &mut self.history.current),
                _ => continue,
            };
            let Some(open) = self.actors.get_mut(&row.actor_net_guid).filter(|open| {
                row.actor_net_guid != 0
                    && open.channel == row.channel_index
                    && open.time_ms <= row.time_ms
            }) else {
                counts.unmatched += 1;
                continue;
            };
            // Stable subobjects can have a static outer. A registered
            // dynamic object must belong to this actor.
            let Some(id) = row.object_net_guid.filter(|&id| {
                id > 1
                    && id != row.actor_net_guid
                    && (id & 1 != 0
                        || rows
                            .schema
                            .guid(id)
                            .is_none_or(|(_, outer)| outer == Some(row.actor_net_guid)))
            }) else {
                counts.unmatched += 1;
                continue;
            };
            let word = field.decode(rows.schema, row);
            let prior = open.previous.insert((id, field), word);
            let Some(word) = word else {
                counts.refused += 1;
                continue;
            };
            let change = match prior {
                None => {
                    counts.first += 1;
                    Change::First
                }
                Some(None) => {
                    counts.after_refusal += 1;
                    Change::AfterRefusal
                }
                Some(Some(old)) if old == word => {
                    counts.repeated += 1;
                    Change::Repeated
                }
                Some(_) => {
                    counts.changed += 1;
                    Change::Changed
                }
            };
            self.history.writes.push(Write {
                position: Position::new(row, base + i as u64),
                actor_open_ordinal: open.ordinal,
                field,
                change,
            });
        }
        // A closing bunch can still contain fields. Only the final channel
        // binding survives, even when a channel is reused in this packet.
        for (i, a) in rows.actors.iter().enumerate() {
            let channel = a.channel_index;
            let actor = a.actor_net_guid;
            let retired = if a.event == "open" {
                self.channels.insert(channel, actor)
            } else if self.channels.get(&channel) == Some(&actor) {
                self.channels.remove(&channel)
            } else {
                None
            };
            if let Some(old) = retired {
                if self.actors.get(&old).is_some_and(|open| {
                    open.channel == channel && open.ordinal < first_actor + i as u64
                }) {
                    self.actors.remove(&old);
                }
            }
        }
        Ok(())
    }

    pub fn finish(self, replay: &ReplaySummary) -> Result<History, Error> {
        projection::check_clock(self.error, replay, Error::Clock)?;
        if self.branch.as_deref() != Some(projection::branch(replay))
            || !self
                .order
                .covers(replay.field_rows, replay.actor_rows, replay.packets)
        {
            return Err(Error::Incomplete);
        }
        Ok(self.history)
    }
}

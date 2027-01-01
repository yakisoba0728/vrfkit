#![forbid(unsafe_code)]

//! Opt-in map callouts in physical write order. A zero reference is a reset.
//! A positive reference may describe a different kind of object, or have no
//! safe public spelling. No name translation, visibility or death is inferred.
//!
//! [read_bytes] and the native read_path include independent checkpoints.
//! To share a traversal, use [Builder::requirements], offer every event to
//! [Builder::observe] and call [Builder::finish] with that traversal's summary.
//! Only the history is redacted. The engine summary can contain private data.
//!
//! The three opt-in histories can share a reader. Regions and performance
//! include checkpoints. Melee adds one main-stream wire route.
//!
//! ```
//! #![forbid(unsafe_code)]
//! # let bytes = vrf_testkit::replay_preamble();
//! use vrf_engine::{ReplayEvent, ReplayReader};
//! use vrf_game::{melee, performance, regions};
//!
//! let mut regions = regions::Builder::default();
//! let mut melee = melee::Builder::default();
//! let mut perf = performance::Builder::default();
//! let options = regions.requirements().with_routes(melee.requirements().routes());
//! let summary = ReplayReader::new(options).read(&bytes, &mut |event: ReplayEvent<'_>| {
//!     regions.observe(&event)?;
//!     melee.observe(&event)?;
//!     perf.observe(&event)
//! })?;
//! let changes = regions.finish(&summary)?.transitions;
//! let impacts = melee.finish(&summary)?.impacts;
//! let pings = perf.finish(&summary)?.players;
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

mod json;

pub use crate::support::stream::saved::Error;
use crate::support::{
    players::{Link, Players},
    stream::saved::{self, Packet, Streams},
};
use crate::{IdentityError, RecordProvenance, counters::declared, identity::checked_guid};
use vrf_engine::{ReplayEvent, ReplaySummary};
use vrf_records::{FieldRecord, FxHashMap, PacketSchema};

const GROUP: &str = "/Script/ShooterGame.CalloutRegionTrackingComponent";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum RegionKind {
    Reset,
    Unresolved,
    Other,
    Callout,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Observation {
    /// Replay-local actor and tracking component, packet, channel and clock.
    pub source: RecordProvenance,
    /// Zero-based within the main stream or this checkpoint.
    pub field_row_ordinal: u64,
    pub checkpoint_index: Option<u32>,
    /// Both joins are main-only. A reset may still have a proven player.
    pub round_number: Option<u32>,
    pub player_state_ref: Option<u32>,
    pub region_ref: u32,
    pub kind: RegionKind,
    /// Raw leaf only when its complete spelling uses known map vocabulary.
    /// Never expose an arbitrary object path, player label or generated ID.
    pub callout_leaf: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Transition {
    /// Indices into [History::observations] retain both source records.
    pub previous_index: usize,
    pub next_index: usize,
    pub previous_region_ref: u32,
    pub next_region_ref: u32,
    pub player_state_ref: u32,
    pub round_number: u32,
    pub packet_id: u32,
    pub time_ms: u32,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct History {
    /// Saved rows carry a checkpoint index and never advance a main chain.
    pub observations: Vec<Observation>,
    pub transitions: Vec<Transition>,
    /// Candidate writes with a conflicting declaration, receiver or payload.
    pub refused: u64,
    /// The first timeline rejection disables further attribution.
    pub identity_error: Option<IdentityError>,
}

// Only bounded, simple leaf tokens are compared. Unknown text stays inside
// the builder for the immediately preceding write on this component.
struct Previous {
    index: usize,
    link: Link,
    leaf: Box<str>,
    starts_seen: usize,
}

type ActorRegions = FxHashMap<(u32, u32), Previous>;

#[derive(Default)]
pub struct Builder {
    streams: Streams,
    players: Players,
    history: History,
    previous: FxHashMap<u32, ActorRegions>,
    pairs: Vec<(usize, usize)>,
    error: Option<Error>,
}

saved::saved_history!();

fn current(schema: PacketSchema<'_>, row: &FieldRecord) -> Option<u32> {
    let component = row.object_net_guid?;
    if row.actor_net_guid == 0
        || component == 0
        || component == row.actor_net_guid
        || schema.slot_count(GROUP) != Some(4)
        || !declared(schema, row, 2, "CurrentRegion", 352_655_503)
        || schema
            .guid(component)
            .is_some_and(|(_, outer)| outer != Some(row.actor_net_guid))
    {
        return None;
    }
    checked_guid(row).ok()
}

fn callout(leaf: &str) -> bool {
    leaf.len() <= 80
        && leaf.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
        && leaf
            .as_bytes()
            .windows(7)
            .any(|s| s.eq_ignore_ascii_case(b"callout"))
}

fn public_leaf(leaf: &str) -> Option<&str> {
    // A free-form leaf can carry private text even when it contains "callout".
    // Return only complete spellings composed of known map terms and short
    // numeric object indices. Do not extract substrings from paths.
    const WORDS: &[&str] = &[
        "A",
        "B",
        "C",
        "Mid",
        "Site",
        "ASite",
        "BSite",
        "CSite",
        "AttackerSpawn",
        "DefenderSpawn",
        "AtkSpawn",
        "DefSpawn",
        "Lobby",
        "ALobby",
        "BLobby",
        "CLobby",
        "Tower",
        "ATower",
        "Back",
        "Front",
        "Main",
        "AMain",
        "BMain",
        "CMain",
        "Link",
        "ALink",
        "BLink",
        "CLink",
        "Window",
        "Hall",
        "Long",
        "Short",
        "Top",
        "Bottom",
        "TopMid",
        "BottomMid",
        "Bath",
        "Baths",
        "Garden",
        "Elbow",
        "Doors",
        "Teleporter",
        "Alley",
        "Sewer",
        "Mail",
        "Screens",
        "Rafters",
        "Bridge",
        "Stairs",
        "Cubby",
        "Vent",
        "Cave",
        "Ramps",
        "ABridge",
        "Bend",
        "BNest",
        "Catwalk",
        "Secret",
        "MidLibrary",
    ];
    let suffix = leaf
        .strip_prefix("BP_CalloutRegion")
        .or_else(|| leaf.strip_prefix("CalloutRegion"))
        .or_else(|| leaf.strip_prefix("InfinityCallout"))?;
    let suffix = suffix.strip_prefix('_').unwrap_or(suffix);
    for (i, part) in suffix.split('_').enumerate() {
        if i >= 3 || part.is_empty() {
            return None;
        }
        if part.len() <= 5 && part.bytes().all(|c| c.is_ascii_digit()) {
            continue;
        }
        if !WORDS.iter().any(|w| part.eq_ignore_ascii_case(w)) {
            return None;
        }
    }
    Some(leaf)
}

impl Builder {
    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        sticky!(self, {
            let packet = self.streams.observe(event)?;
            self.players.observe(event)?;
            if let Some(packet) = packet {
                self.packet(packet);
            }
            Ok(())
        })
    }

    fn packet(&mut self, packet: Packet<'_>) {
        let Packet {
            rows,
            first,
            checkpoint_index,
        } = packet;
        let main = checkpoint_index.is_none();
        let track_transitions = main && !self.streams.observations_only();
        if track_transitions {
            // Dormancy can preserve player identity, but a reopened channel
            // cannot prove continuous observations of its tracking component.
            for actor in rows.actors {
                self.previous.remove(&actor.actor_net_guid);
            }
        }
        for (i, row) in rows.fields.iter().enumerate() {
            if (row.handle != 2 && row.field_name.as_deref() != Some("CurrentRegion"))
                || row.group_path.as_ref() != GROUP
            {
                continue;
            }
            let actor = row.actor_net_guid;
            let component = row.object_net_guid.unwrap_or_default();
            let key = (row.channel_index, component);
            // Even an unverified write interrupts adjacency on this key.
            let previous = if track_transitions {
                self.previous
                    .get_mut(&actor)
                    .and_then(|map| map.remove(&key))
            } else {
                None
            };
            let Some(region_ref) = current(rows.schema, row) else {
                self.history.refused += 1;
                continue;
            };
            let leaf = rows.schema.guid(region_ref).map(|(s, _)| s);
            let kind = match leaf {
                _ if region_ref == 0 => RegionKind::Reset,
                None => RegionKind::Unresolved,
                Some(s) if callout(s) => RegionKind::Callout,
                Some(_) => RegionKind::Other,
            };
            let link = if main {
                self.players.link(self.streams.actors(), rows, row, actor)
            } else {
                None
            };
            let index = self.history.observations.len();
            self.history.observations.push(Observation {
                source: RecordProvenance::of(row),
                field_row_ordinal: first + i as u64,
                checkpoint_index,
                round_number: None,
                player_state_ref: link.map(|id| id.player),
                region_ref,
                kind,
                callout_leaf: leaf
                    .filter(|_| kind == RegionKind::Callout)
                    .and_then(public_leaf)
                    .map(str::to_owned),
            });
            if !track_transitions {
                continue;
            }
            let (Some(link), RegionKind::Callout, Some(leaf)) = (link, kind, leaf) else {
                continue;
            };
            let starts_seen = self.players.starts_seen();
            if let Some(prior) = previous {
                let prev = &self.history.observations[prior.index];
                if prior.link == link
                    && prior.starts_seen == starts_seen
                    && prev.source.packet_id < row.packet_id
                    && prev.source.time_ms < row.time_ms
                    && prev.region_ref != region_ref
                    && &*prior.leaf != leaf
                {
                    self.pairs.push((prior.index, index));
                }
            }
            self.previous.entry(actor).or_default().insert(
                key,
                Previous {
                    index,
                    link,
                    leaf: leaf.into(),
                    starts_seen,
                },
            );
        }
    }

    pub fn finish(mut self, summary: &ReplaySummary) -> Result<History, Error> {
        self.streams.check(summary, self.error)?;
        let h = &mut self.history;
        h.identity_error = self.players.error;
        for row in &mut h.observations {
            if row.checkpoint_index.is_none() {
                row.round_number = self.players.round(row.source.time_ms).map(|(_, n)| n);
            }
        }
        for (previous_index, next_index) in self.pairs {
            let prev = &h.observations[previous_index];
            let next = &h.observations[next_index];
            let time_ms = next.source.time_ms;
            let (Some((start, round_number)), Some(player_state_ref)) =
                (self.players.round(time_ms), next.player_state_ref)
            else {
                continue;
            };
            if prev.source.time_ms >= start {
                h.transitions.push(Transition {
                    previous_index,
                    next_index,
                    previous_region_ref: prev.region_ref,
                    next_region_ref: next.region_ref,
                    player_state_ref,
                    round_number,
                    packet_id: next.source.packet_id,
                    time_ms,
                });
            }
        }
        Ok(self.history)
    }
}

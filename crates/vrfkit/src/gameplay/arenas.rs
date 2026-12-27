//! Sequoia arena covers resolved by reciprocal child-actor attachments.
//!
//! Use one [`Builder`] per main stream or checkpoint. The component's
//! ChildActor reference can precede the cover open, even by several
//! packets. Every ordinal is local to this builder's population.
//! Class aliases alone never identify an arena.
//!
//! ```no_run
//! use vrfkit::gameplay::arenas;
//! let (arenas, replay) = arenas::read_path("replay")?;
//! for arena in arenas {
//!     for cover in arena.covers {
//!         println!("{} {:?}", cover.slot, cover.last_hidden());
//!     }
//! }
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

mod source;
#[cfg(test)]
mod tests;

use super::{classes, counters::Stream};
use crate::{CheckpointSummary, ReadError, ReadOptions, ReplayEvent, ReplayRecords, ReplaySummary};
use std::collections::BTreeMap;

pub use super::counters::Position;

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("non-finite replay frame time")]
    Clock,
    #[error("unsupported arena branch")]
    Branch,
    #[error("missing, duplicated or out-of-order arena observations")]
    Incomplete,
    #[error("inconsistent arena actor, class or channel")]
    Actor,
    #[error("missing or changed arena declaration")]
    Declaration,
    #[error("unmeasured arena property layout or value")]
    Window,
    #[error("missing or inconsistent cover attachment")]
    Attachment,
}

/// Explicit writes from the owning component and the attached actor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Property {
    Replicates(bool),
    ParentScene(u32),
    ChildScene {
        scene_net_guid: u32,
        actor_net_guid: u32,
    },
    ShouldBeAttached(bool),
    ChildActor(u32),
    Hidden(bool),
    RemoteRole(u8),
    ParentActor(u32),
    /// The transmitted components, prior to scale conversion.
    RelativeScale([i8; 3]),
    AttachComponent(u32),
    Role(u8),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Write {
    pub position: Position,
    pub property: Property,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Cover {
    /// One-based component number, verified against the child actor.
    pub slot: u8,
    pub component_net_guid: u32,
    pub actor_net_guid: u32,
    pub open_ordinal: u64,
    pub scene_net_guid: u32,
    /// Both sides of the attachment, in original field order.
    pub writes: Vec<Write>,
}

impl Cover {
    /// The referenced cover class after checking both sides of the link.
    #[must_use]
    pub fn class(&self) -> &'static classes::Class {
        classes::lookup(source::COVER).expect("arena cover catalog entry")
    }

    /// The last transmitted bHidden flag. No visibility to a specific
    /// player or absolute position is implied.
    #[must_use]
    pub fn last_hidden(&self) -> Option<bool> {
        self.writes.iter().rev().find_map(|w| match w.property {
            Property::Hidden(flag) => Some(flag),
            _ => None,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Arena {
    pub actor_net_guid: u32,
    pub open_ordinal: u64,
    pub scene_root_net_guid: u32,
    /// Exactly the three checked attachments in component order.
    pub covers: [Cover; 3],
}

/// Accumulate all records from a single population. No wire routes are needed.
#[derive(Default)]
pub struct Builder {
    stream: Stream,
    arenas: BTreeMap<u32, [Vec<Write>; 3]>,
    children: BTreeMap<u32, Vec<Write>>,
    error: Option<Error>,
}

impl Builder {
    /// The first error invalidates all observations.
    pub fn observe(&mut self, packet: ReplayRecords<'_>) -> Result<(), Error> {
        checked_observation!(self, self.record(packet))
    }

    fn record(&mut self, packet: ReplayRecords<'_>) -> Result<(), Error> {
        let start = self.stream.record(packet).ok_or(Error::Incomplete)?;
        for row in packet.actors.iter().filter(|a| a.event == "open") {
            let Some(path) = row.class_path.as_deref() else {
                continue;
            };
            if path == source::ARENA {
                if self
                    .arenas
                    .insert(row.actor_net_guid, Default::default())
                    .is_some()
                {
                    return Err(Error::Actor);
                }
            } else if source::alias(path).is_some()
                && self
                    .children
                    .insert(row.actor_net_guid, Vec::new())
                    .is_some()
            {
                return Err(Error::Actor);
            }
        }
        for (i, row) in packet.fields.iter().enumerate() {
            if !row.group_path.starts_with("Cover") || row.handle == u32::MAX {
                continue;
            }
            let path = row.group_path.as_ref();
            let actor = row.actor_net_guid;
            let (writes, property) = if let Some(slot) = source::component(path) {
                let Some(arena) = self.arenas.get_mut(&actor) else {
                    continue;
                };
                if self.stream.actors.class_at(row) != Some(source::ARENA) {
                    return Err(Error::Actor);
                }
                (&mut arena[slot], source::parent(packet.schema, row)?)
            } else if source::alias(path).is_some() {
                if self.stream.actors.class_at(row) != Some(path) {
                    return Err(Error::Actor);
                }
                (
                    self.children.get_mut(&actor).ok_or(Error::Actor)?,
                    source::child(packet.schema, row)?,
                )
            } else {
                continue;
            };
            writes.push(Write {
                position: Position::new(row, start + i as u64),
                property,
            });
        }
        Ok(())
    }

    /// Publish after observing the complete main stream.
    pub fn finish(self, replay: &ReplaySummary) -> Result<Vec<Arena>, Error> {
        self.complete(
            &replay.metadata.header.replay_version.branch,
            replay.field_rows,
            replay.actor_rows,
            replay.packets,
            replay.non_finite_frame_times,
        )
    }

    /// Publish one isolated snapshot. The branch comes from replay metadata.
    pub fn finish_checkpoint(
        self,
        branch: &str,
        snapshot: &CheckpointSummary,
    ) -> Result<Vec<Arena>, Error> {
        self.complete(
            branch,
            snapshot.field_rows,
            snapshot.actor_rows,
            snapshot.packets,
            snapshot.non_finite_frame_times,
        )
    }

    fn complete(
        mut self,
        branch: &str,
        fields: u64,
        actors: u64,
        packets: u32,
        non_finite_times: u64,
    ) -> Result<Vec<Arena>, Error> {
        super::check_clock(self.error, non_finite_times, Error::Clock)?;
        let version = vrf_decode::measured_version(branch).ok_or(Error::Branch)?;
        let has_covers = !self.arenas.is_empty() || !self.children.is_empty();
        if has_covers
            && !matches!(
                version,
                "11.06"
                    | "11.08"
                    | "12.00"
                    | "12.01"
                    | "12.03"
                    | "12.07"
                    | "12.09"
                    | "13.01"
                    | "13.02"
                    | "13.04"
                    | "13.05"
                    | "13.06"
                    | "13.10"
                    | "13.11"
            )
        {
            return Err(Error::Branch);
        }
        if !self.stream.covers(fields, actors, packets) {
            return Err(Error::Incomplete);
        }
        let mut results = Vec::with_capacity(self.arenas.len());
        for (actor, [a, b, c]) in std::mem::take(&mut self.arenas) {
            let opened = self
                .stream
                .actors
                .get(actor)
                .ok_or(Error::Actor)?
                .opened
                .ordinal;
            let (root, first) = self.cover(actor, 0, a)?;
            let (root2, second) = self.cover(actor, 1, b)?;
            let (root3, third) = self.cover(actor, 2, c)?;
            if root != root2 || root != root3 {
                return Err(Error::Attachment);
            }
            let covers = [first, second, third];
            let mut nodes = std::collections::BTreeSet::from([actor, root]);
            for cover in &covers {
                nodes.extend([
                    cover.actor_net_guid,
                    cover.component_net_guid,
                    cover.scene_net_guid,
                ]);
            }
            if nodes.len() != 2 + 3 * covers.len() {
                return Err(Error::Attachment);
            }
            results.push(Arena {
                actor_net_guid: actor,
                open_ordinal: opened,
                scene_root_net_guid: root,
                covers,
            });
        }
        if !self.children.is_empty() {
            return Err(Error::Attachment);
        }
        results.sort_unstable_by_key(|a| a.open_ordinal);
        Ok(results)
    }

    fn cover(
        &mut self,
        parent: u32,
        slot: usize,
        mut writes: Vec<Write>,
    ) -> Result<(u32, Cover), Error> {
        use Property::*;
        let Some(component) = writes
            .first()
            .and_then(|w| w.position.source.object_net_guid)
        else {
            return Err(Error::Attachment);
        };
        if writes.len() != 5
            || writes
                .iter()
                .any(|w| w.position.source.object_net_guid != Some(component))
        {
            return Err(Error::Attachment);
        }
        let [
            Replicates(true),
            ParentScene(root),
            ChildScene {
                scene_net_guid,
                actor_net_guid,
            },
            ShouldBeAttached(true),
            ChildActor(child),
        ] = std::array::from_fn(|i| writes[i].property)
        else {
            return Err(Error::Attachment);
        };
        let opened = self.stream.actors.get(child).ok_or(Error::Actor)?;
        if actor_net_guid != child || source::alias(&opened.class) != Some(slot) {
            return Err(Error::Attachment);
        }
        let child_writes = self.children.remove(&child).ok_or(Error::Attachment)?;
        let mut links = [0usize; 3];
        let (mut remote, mut role) = (0usize, 0usize);
        for write in &child_writes {
            match write.property {
                ParentActor(a) if a == parent => links[0] += 1,
                AttachComponent(c) if c == component => links[1] += 1,
                RelativeScale(_) => links[2] += 1,
                RemoteRole(_) => remote += 1,
                Role(_) => role += 1,
                Hidden(_) => {}
                _ => return Err(Error::Attachment),
            }
        }
        if links != [1; 3] || role == 0 || role != remote {
            return Err(Error::Attachment);
        }
        writes.extend(child_writes);
        writes.sort_unstable_by_key(|w| w.position.field_row_ordinal);
        Ok((
            root,
            Cover {
                slot: slot as u8 + 1,
                component_net_guid: component,
                actor_net_guid: child,
                open_ordinal: opened.opened.ordinal,
                scene_net_guid,
                writes,
            },
        ))
    }
}

/// Read the main stream and return complete arenas in opening order.
pub fn read_path(
    path: impl AsRef<std::path::Path>,
) -> Result<(Vec<Arena>, ReplaySummary), ReadError<Error>> {
    super::read_history(
        path,
        ReadOptions::default(),
        |b: &mut Builder, e| {
            if let ReplayEvent::Records(p) = e {
                b.observe(*p)
            } else {
                Ok(())
            }
        },
        Builder::finish,
    )
}

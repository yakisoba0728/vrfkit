//! Aim-tooling target registrations in the main stream and checkpoints.
//!
//! Target bytes can be reused after a close. Resolve them with a packet
//! number in the same replay, never by incrementing another target's byte.
//! Checkpoints have independent packets and channels. Each snapshot below
//! was joined by actor, component, attachment and time before checking the ID.
//!
//! ```no_run
//! use vrfkit::gameplay::targets;
//! let (history, replay) = targets::read_path("match.vrf", true)?;
//! for snapshot in history.snapshots() {
//!     let main = &history.registrations()[snapshot.main_index];
//!     assert_eq!(main.target_id, snapshot.registration.target_id);
//! }
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

mod population;
mod source;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::Arc;

use super::RecordProvenance;
use crate::{CheckpointEvent, ReadError, ReadOptions, ReplayEvent, ReplayReader, ReplaySummary};
use population::Population;
use source::Layout;

/// The observed component and attachment layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Kind {
    Skeletal,
    Seeker,
    Points { point_net_guid: u32 },
}

impl Kind {
    /// The exact component name in the GUID registry.
    #[must_use]
    pub const fn component_name(self) -> &'static str {
        match self {
            Self::Skeletal => source::COMPONENTS[0],
            Self::Points { .. } => source::COMPONENTS[1],
            Self::Seeker => source::COMPONENTS[2],
        }
    }
}

/// A matching actor close. Ordinals are zero-based in the corresponding
/// main or checkpoint actors table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Close {
    pub ordinal: u64,
    pub packet_id: u32,
    pub time_ms: u32,
}

/// One observed ID and its attachment evidence. A repeated byte on a
/// later actor produces another registration. Zero is a valid target ID.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Registration {
    /// The target component is the source object's GUID.
    pub source: RecordProvenance,
    /// Zero-based range in the main or checkpoint fields table, including
    /// the projected child and its original array on the points route.
    pub fields: Range<u64>,
    /// Zero-based row in the main or checkpoint actors table.
    pub open_ordinal: u64,
    pub actor_class: Arc<str>,
    pub kind: Kind,
    pub parent_net_guid: u32,
    pub parent_name: &'static str,
    pub target_id: u8,
    /// Absent if this stream contains no observed actor close.
    pub close: Option<Close>,
}

impl Registration {
    fn matches_snapshot(&self, snapshot: &Self) -> bool {
        let stamp = snapshot.source.time_ms;
        self.source.actor_net_guid == snapshot.source.actor_net_guid
            && self.source.object_net_guid == snapshot.source.object_net_guid
            && self.actor_class == snapshot.actor_class
            && self.kind == snapshot.kind
            && self.parent_net_guid == snapshot.parent_net_guid
            && self.parent_name == snapshot.parent_name
            && self.source.time_ms <= stamp
            && self.close.is_none_or(|end| stamp <= end.time_ms)
            && self.target_id == snapshot.target_id
    }
}

/// One independently decoded observation in a snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Snapshot {
    pub checkpoint_index: u32,
    pub registration: Registration,
    /// Index in [`History::registrations`].
    pub main_index: usize,
}

/// Source coverage. The child is counted as a row, but its bits are
/// already in the parent and are never charged twice.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Coverage {
    pub skeletal: u64,
    pub points: u64,
    pub seeker: u64,
    pub rows: u64,
    pub bits: u64,
    pub closes: u64,
}

/// All observations from a completed read, in physical order within
/// each population. Main packet numbers start at zero.
#[derive(Debug)]
pub struct History {
    registrations: Vec<Registration>,
    snapshots: Vec<Snapshot>,
    by_id: BTreeMap<u8, Vec<usize>>,
    packets: u32,
    pub main: Coverage,
    pub checkpoints: Coverage,
}

impl History {
    #[must_use]
    pub fn registrations(&self) -> &[Registration] {
        &self.registrations
    }

    #[must_use]
    pub fn snapshots(&self) -> &[Snapshot] {
        &self.snapshots
    }

    /// Main registrations after the first use of each byte.
    #[must_use]
    pub fn reuse_count(&self) -> usize {
        self.registrations.len() - self.by_id.len()
    }

    /// Every main lifetime of this byte in physical order.
    pub fn uses(&self, id: u8) -> impl ExactSizeIterator<Item = &Registration> {
        let indices = self.by_id.get(&id).map_or(&[][..], Vec::as_slice);
        indices.iter().map(|&i| &self.registrations[i])
    }

    /// Look up the main registration spanning a packet. Opening and
    /// closing packets are included. This gives no order within a packet.
    /// Unseen IDs, intervening gaps and out-of-stream packets give no row.
    #[must_use]
    pub fn at_packet(&self, id: u8, packet_id: u32) -> Option<&Registration> {
        if packet_id >= self.packets {
            return None;
        }
        let indices = self.by_id.get(&id)?;
        let next =
            indices.partition_point(|&i| self.registrations[i].source.packet_id <= packet_id);
        let row = &self.registrations[indices[next.checked_sub(1)?]];
        row.close
            .is_none_or(|end| packet_id <= end.packet_id)
            .then_some(row)
    }
}

/// Why a registration history could not be established.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("unmeasured target layout on this branch or stream")]
    Unsupported,
    #[error("missing or out-of-order target observations")]
    Incomplete,
    #[error("unexpected target declaration or member sequence")]
    Declaration,
    #[error("missing or ambiguous target actor lifetime")]
    Actor,
    #[error("missing, conflicting or unregistered target component")]
    Component,
    #[error("invalid target byte, attachment or projected child")]
    Window,
    #[error("reused target byte without a strictly earlier close")]
    Reuse,
    #[error("checkpoint target does not match the main registration")]
    Snapshot,
}

/// Collect one read. Main and checkpoint records may be interleaved.
/// All registrations stay provisional until [`Builder::finish`].
#[derive(Default)]
pub struct Builder {
    branch: String,
    layout: Option<Layout>,
    main: Population,
    current: Option<(Arc<str>, Population)>,
    checkpoints: Vec<(u32, Registration)>,
    chunks: u64,
    fields: u64,
    actors: u64,
    main_counts: Coverage,
    checkpoint_counts: Coverage,
    error: Option<Error>,
}

impl Builder {
    /// Supply every callback of a single read, in order.
    ///
    /// # Errors
    ///
    /// The first evidence failure invalidates the history.
    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        if let Some(error) = self.error {
            return Err(error);
        }
        let result = self.add(event);
        self.error = result.err();
        result
    }

    fn add(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        match (self.layout, event) {
            (None, ReplayEvent::Metadata(metadata)) => {
                self.branch
                    .clone_from(&metadata.header.replay_version.branch);
                self.layout = Some(Layout::new(&self.branch)?);
                Ok(())
            }
            (Some(layout), ReplayEvent::Records(records)) if self.current.is_none() => {
                self.main.observe(layout, *records, &mut self.main_counts)
            }
            (Some(layout), ReplayEvent::Checkpoint(event)) => self.checkpoint(event, layout),
            (Some(_), ReplayEvent::ContainerEvent(_)) => Ok(()),
            _ => Err(Error::Incomplete),
        }
    }

    fn checkpoint(&mut self, event: &CheckpointEvent<'_>, layout: Layout) -> Result<(), Error> {
        match event {
            CheckpointEvent::Metadata(metadata) => {
                if self.current.is_some()
                    || u64::from(metadata.identity.checkpoint_index) != self.chunks
                {
                    return Err(Error::Incomplete);
                }
                self.current = Some((
                    metadata.identity.checkpoint_id.clone(),
                    Population::checkpoint(self.fields, self.actors),
                ));
            }
            CheckpointEvent::Records {
                checkpoint,
                records,
                ..
            } => {
                let (id, current) = self.current.as_mut().ok_or(Error::Incomplete)?;
                if u64::from(checkpoint.identity.checkpoint_index) != self.chunks
                    || *id != checkpoint.identity.checkpoint_id
                {
                    return Err(Error::Incomplete);
                }
                current.observe(layout, *records, &mut self.checkpoint_counts)?;
            }
            CheckpointEvent::Summary(summary) => {
                let (id, current) = self.current.take().ok_or(Error::Incomplete)?;
                let index = summary.metadata.identity.checkpoint_index;
                self.fields = self
                    .fields
                    .checked_add(summary.field_rows)
                    .ok_or(Error::Incomplete)?;
                self.actors = self
                    .actors
                    .checked_add(summary.actor_rows)
                    .ok_or(Error::Incomplete)?;
                if u64::from(index) != self.chunks
                    || id != summary.metadata.identity.checkpoint_id
                    || !current.complete(self.fields, self.actors, summary.packets)
                {
                    return Err(Error::Incomplete);
                }
                current.registry(&summary.net_guids)?;
                self.checkpoints
                    .extend(current.rows.into_iter().map(|row| (index, row)));
                self.chunks += 1;
            }
            _ => {}
        }
        Ok(())
    }

    /// Check the final registries, lifetimes and cross-stream links.
    /// Supply the matching summary after a successful read.
    ///
    /// # Errors
    ///
    /// Reject incomplete input, ambiguous reuse, missing confirmations
    /// and inconsistent snapshots. Counts do not authenticate the input.
    pub fn finish(self, replay: &ReplaySummary) -> Result<History, Error> {
        if let Some(error) = self.error {
            return Err(error);
        }
        if self.layout.is_none()
            || self.current.is_some()
            || self.branch != replay.metadata.header.replay_version.branch
            || !self
                .main
                .complete(replay.field_rows, replay.actor_rows, replay.packets)
            || self.chunks != replay.checkpoints.chunks
            || self.fields != replay.checkpoints.field_rows
            || self.actors != replay.checkpoints.actor_rows
        {
            return Err(Error::Incomplete);
        }
        self.main.registry(&replay.net_guids)?;
        let by_id = self.main.index()?;
        let snapshots = self
            .checkpoints
            .into_iter()
            .map(|(index, row)| self.main.link(index, row))
            .collect::<Result<_, _>>()?;
        Ok(History {
            registrations: self.main.rows,
            snapshots,
            by_id,
            packets: replay.packets,
            main: self.main_counts,
            checkpoints: self.checkpoint_counts,
        })
    }
}

/// Collect main registrations and optionally check all snapshots.
/// Inspect the summary separately for transport or decode losses.
///
/// # Errors
///
/// Returns reader failures and evidence refusals separately.
pub fn read_path(
    path: impl AsRef<std::path::Path>,
    with_checkpoints: bool,
) -> Result<(History, ReplaySummary), ReadError<Error>> {
    let mut builder = Builder::default();
    let replay = ReplayReader.read_path_with_options(
        path,
        ReadOptions::default()
            .with_checkpoints(with_checkpoints)
            .with_movement_rows(false),
        |event| builder.observe(&event),
    )?;
    Ok((
        builder.finish(&replay).map_err(ReadError::Consumer)?,
        replay,
    ))
}

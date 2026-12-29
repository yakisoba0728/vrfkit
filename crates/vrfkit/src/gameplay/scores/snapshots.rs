//! Independent checks of saved kill, death and assist counters.
//!
//! Each checkpoint supplies its own actor openings, declarations and component
//! registry. Only the frame clock, PlayerState, component and counter cross
//! stream boundaries. A saved row cannot create an award or a score term.
//!
//! ```no_run
//! use vrfkit::gameplay::scores::{Counter, snapshots};
//! let (history, _) = snapshots::read_path("match.vrf")?;
//! for row in history.for_counter(2, Counter::Kills) {
//!     if row.agrees() == Some(false) {
//!         println!("check snapshot {}", row.checkpoint_index);
//!     }
//! }
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

mod capture;
#[cfg(test)]
mod tests;

use super::{Counter, Position, Write};
use crate::{ReadError, ReadOptions, ReplayReader, ReplaySummary};
use std::collections::{BTreeMap, BTreeSet};

pub use capture::Builder;

/// An actual K/D/A field. Main and saved field ordinals are independent.
/// A saved ordinal counts all checkpoint fields across the read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Reading {
    pub counter: Counter,
    pub write: Write,
}

impl Reading {
    fn series(self) -> (u32, Option<u32>, Counter) {
        let source = self.write.position.source;
        (source.actor_net_guid, source.object_net_guid, self.counter)
    }
}

/// A saved field and its nearest main writes for the identical series.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Snapshot {
    pub checkpoint_index: u32,
    pub saved: Reading,
    /// Last physical write at or before the saved frame, including ties.
    pub prior: Option<Write>,
    /// First write strictly after the saved frame.
    pub following: Option<Write>,
}

impl Snapshot {
    /// An unwritten counter has no assumed baseline, even for a saved zero.
    #[must_use]
    pub fn agrees(&self) -> Option<bool> {
        self.prior
            .map(|prior| prior.value == self.saved.write.value)
    }

    /// Independent one-millisecond lookahead. Does not change [`Self::agrees`].
    #[must_use]
    pub fn next_millisecond(&self) -> bool {
        let saved = self.saved.write;
        self.following.is_some_and(|next| {
            saved.position.source.time_ms.checked_add(1) == Some(next.position.source.time_ms)
                && next.value == saved.value
        })
    }
}

/// Missing evidence stays distinct from a measured disagreement.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct History {
    pub main: Vec<Reading>,
    pub snapshots: Vec<Snapshot>,
}

impl History {
    fn compare(main: Vec<Reading>, saved: Vec<(u32, Reading)>) -> Result<Self, Error> {
        let mut writes = BTreeMap::new();
        for entry in &main {
            let series = writes
                .entry(entry.series())
                .or_insert_with(Vec::<Write>::new);
            if series
                .last()
                .is_some_and(|previous| !previous.position.precedes(entry.write.position))
            {
                return Err(Error::Order);
            }
            series.push(entry.write);
        }
        let mut seen = BTreeSet::new();
        let mut snapshots = Vec::with_capacity(saved.len());
        for (checkpoint_index, saved) in saved {
            let key = saved.series();
            if !seen.insert((checkpoint_index, key)) {
                return Err(Error::Duplicate { checkpoint_index });
            }
            let rows = writes.get(&key).map_or(&[][..], Vec::as_slice);
            let time = saved.write.position.source.time_ms;
            let index = rows.partition_point(|row| row.position.source.time_ms <= time);
            snapshots.push(Snapshot {
                checkpoint_index,
                saved,
                prior: rows[..index].last().copied(),
                following: rows.get(index).copied(),
            });
        }
        Ok(Self { main, snapshots })
    }

    /// Iterate saved observations in checkpoint file order. Each retains its
    /// own component and channel. Only K/D/A fields are collected.
    pub fn for_counter(&self, state: u32, counter: Counter) -> impl Iterator<Item = &Snapshot> {
        self.snapshots.iter().filter(move |row| {
            row.saved.counter == counter && row.saved.write.position.source.actor_net_guid == state
        })
    }

    /// Exact repeats strictly after a hit while this physical write is still
    /// the latest. Accepts the write from a matching main [`super::Interval`].
    pub fn echoes_after(&self, write: Write, time_ms: u32) -> impl Iterator<Item = &Snapshot> {
        self.snapshots.iter().filter(move |row| {
            row.saved.write.position.source.time_ms > time_ms
                && row.prior == Some(write)
                && row.agrees() == Some(true)
        })
    }
}

/// Refusals concern source integrity. Numeric differences are returned as data.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("non-finite main or checkpoint frame time")]
    Clock,
    #[error("unmeasured counter layout")]
    Unsupported,
    #[error("incomplete or inconsistent counter callbacks")]
    Incomplete,
    #[error(
        "invalid counter declaration, component, lifetime or value at field {row} in scope {checkpoint_index:?}"
    )]
    Source {
        checkpoint_index: Option<u32>,
        row: u64,
    },
    #[error("main counter writes are out of order")]
    Order,
    #[error("duplicate saved counter in checkpoint {checkpoint_index}")]
    Duplicate { checkpoint_index: u32 },
}

fn collect(
    read: impl FnOnce(ReadOptions, &mut Builder) -> Result<ReplaySummary, ReadError<Error>>,
) -> Result<(History, ReplaySummary), ReadError<Error>> {
    let mut builder = Builder::default();
    let options = ReadOptions::default()
        .with_checkpoints(true)
        .with_movement_rows(false);
    let replay = read(options, &mut builder)?;
    let history = builder.finish(&replay).map_err(ReadError::Consumer)?;
    Ok((history, replay))
}

/// Compare all saved K/D/A values with main writes in one replay slice.
///
/// # Errors
/// Returns reader errors and source refusals separately.
pub fn read(data: &[u8]) -> Result<(History, ReplaySummary), ReadError<Error>> {
    collect(|options, b| ReplayReader.read_with_options(data, options, |e| b.observe(&e)))
}

/// Buffer up to `max_input_bytes` encoded bytes and compare all saved counters.
///
/// # Errors
/// Returns I/O, input limit, reader and source errors.
pub fn read_bounded<R: std::io::Read + ?Sized>(
    input: &mut R,
    max_input_bytes: usize,
) -> Result<(History, ReplaySummary), ReadError<Error>> {
    collect(|options, b| {
        ReplayReader.read_bounded(input, max_input_bytes, options, |e| b.observe(&e))
    })
}

/// Compare all saved K/D/A values with main writes in one replay file.
///
/// # Errors
/// Returns file, reader and source errors.
pub fn read_path(
    path: impl AsRef<std::path::Path>,
) -> Result<(History, ReplaySummary), ReadError<Error>> {
    collect(|options, b| ReplayReader.read_path_with_options(path, options, |e| b.observe(&e)))
}

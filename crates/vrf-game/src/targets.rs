#![forbid(unsafe_code)]

//! Aim target registration. A byte can be reused only after a documented
//! close, and snapshot registrations are compared after each stream has
//! independently validated all component and attachment paths.
mod population;
mod source;
use crate::{RecordProvenance, checkpoint::Key, projection};
use population::Population;
use source::Layout;
use std::{collections::BTreeMap, ops::Range, sync::Arc};
use vrf_engine::{
    CheckpointEvent, CheckpointMode, Decoded, ReadError, ReadOptions, ReplayEvent, ReplayReader,
    ReplaySummary,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Kind {
    Skeletal,
    Seeker,
    Points { point_net_guid: u32 },
}
impl Kind {
    pub const fn component_name(self) -> &'static str {
        match self {
            Self::Skeletal => source::COMPONENTS[0],
            Self::Points { .. } => source::COMPONENTS[1],
            Self::Seeker => source::COMPONENTS[2],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Close {
    pub ordinal: u64,
    pub packet_id: u32,
    pub time_ms: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Registration {
    pub source: RecordProvenance,
    pub fields: Range<u64>,
    pub open_ordinal: u64,
    pub actor_class: Arc<str>,
    pub kind: Kind,
    pub parent_net_guid: u32,
    pub parent_name: &'static str,
    pub target_id: u8,
    pub close: Option<Close>,
}
impl Registration {
    fn matches_snapshot(&self, saved: &Self) -> bool {
        let t = saved.source.time_ms;
        self.source.time_ms <= t
            && self.close.is_none_or(|p| t <= p.time_ms)
            && self.target_id == saved.target_id
            && self.kind == saved.kind
            && self.actor_class == saved.actor_class
            && self.parent_net_guid == saved.parent_net_guid
            && self.parent_name == saved.parent_name
            && self.source.actor_net_guid == saved.source.actor_net_guid
            && self.source.object_net_guid == saved.source.object_net_guid
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Snapshot {
    pub checkpoint_index: u32,
    pub registration: Registration,
    pub main_index: usize,
}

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
    pub fn registrations(&self) -> &[Registration] {
        &self.registrations
    }
    pub fn snapshots(&self) -> &[Snapshot] {
        &self.snapshots
    }
    pub fn reuse_count(&self) -> usize {
        self.registrations.len() - self.by_id.len()
    }
    pub fn uses(&self, id: u8) -> impl ExactSizeIterator<Item = &Registration> {
        self.by_id
            .get(&id)
            .map_or(&[][..], Vec::as_slice)
            .iter()
            .map(|&i| &self.registrations[i])
    }
    pub fn at_packet(&self, id: u8, packet_id: u32) -> Option<&Registration> {
        if packet_id >= self.packets {
            return None;
        }
        let rows = self.by_id.get(&id)?;
        let n = rows.partition_point(|&i| self.registrations[i].source.packet_id <= packet_id);
        let reg = &self.registrations[*rows[..n].last()?];
        reg.close
            .is_none_or(|c| c.packet_id >= packet_id)
            .then_some(reg)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("non-finite replay frame time")]
    Clock,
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

#[derive(Default)]
struct Saved {
    current: Option<(Key, Population)>,
    rows: Vec<(u32, Registration)>,
    chunks: u64,
    fields: u64,
    actors: u64,
    coverage: Coverage,
}
impl Saved {
    fn observe(&mut self, event: &CheckpointEvent<'_>, layout: Layout) -> Result<(), Error> {
        match event {
            CheckpointEvent::Metadata(m) => {
                let mut key = Key::new(m.identity.checkpoint_index);
                if self.current.is_some() || u64::from(key.index) != self.chunks || !key.accept(m) {
                    return Err(Error::Incomplete);
                }
                self.current = Some((key, Population::checkpoint(self.fields, self.actors)));
            }
            CheckpointEvent::Records {
                checkpoint,
                records,
                ..
            } => {
                let (key, current) = self.current.as_mut().ok_or(Error::Incomplete)?;
                if !key.matches(checkpoint) {
                    return Err(Error::Incomplete);
                }
                current.observe(layout, *records, &mut self.coverage)?;
            }
            CheckpointEvent::Summary(s) => {
                if s.non_finite_frame_times != 0 {
                    return Err(Error::Clock);
                }
                let (key, current) = self.current.take().ok_or(Error::Incomplete)?;
                self.fields = self
                    .fields
                    .checked_add(s.field_rows)
                    .ok_or(Error::Incomplete)?;
                self.actors = self
                    .actors
                    .checked_add(s.actor_rows)
                    .ok_or(Error::Incomplete)?;
                if !key.matches(&s.metadata)
                    || !current.complete(self.fields, self.actors, s.packets)
                {
                    return Err(Error::Incomplete);
                }
                current.registry(&s.net_guids)?;
                self.rows
                    .extend(current.rows.into_iter().map(|r| (key.index, r)));
                self.chunks += 1;
            }
            _ => {}
        }
        Ok(())
    }
}

#[derive(Default)]
pub struct Builder {
    include: bool,
    branch: Option<String>,
    layout: Option<Layout>,
    main: Population,
    coverage: Coverage,
    saved: Saved,
    error: Option<Error>,
}

sink!(Builder, History, Error);
impl Builder {
    pub fn new(with_checkpoints: bool) -> Self {
        Self {
            include: with_checkpoints,
            ..Self::default()
        }
    }
    pub fn requirements(&self) -> ReadOptions {
        crate::counts_only().with_checkpoints(if self.include {
            CheckpointMode::Include
        } else {
            CheckpointMode::Skip
        })
    }
    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        sticky!(self, {
            if let Some(version) = projection::enter(&mut self.branch, event, Error::Incomplete)? {
                self.layout = Some(Layout::new(version)?)
            }
            let layout = self.layout.ok_or(Error::Incomplete)?;
            match event {
                ReplayEvent::Records(rows) => {
                    if self.saved.current.is_some() {
                        return Err(Error::Incomplete);
                    }
                    self.main.observe(layout, *rows, &mut self.coverage)?;
                }
                ReplayEvent::Checkpoint(event) => self.saved.observe(event, layout)?,
                _ => {}
            }
            Ok(())
        })
    }
    pub fn finish(self, replay: &ReplaySummary) -> Result<History, Error> {
        projection::check_clock(self.error, replay, Error::Clock)?;
        let saved = self.saved;
        let totals = &replay.checkpoints;
        if self.layout.is_none()
            || self.branch.as_deref() != Some(projection::branch(replay))
            || !self
                .main
                .complete(replay.field_rows, replay.actor_rows, replay.packets)
            || saved.current.is_some()
            || (saved.chunks, saved.fields, saved.actors)
                != (totals.chunks, totals.field_rows, totals.actor_rows)
        {
            return Err(Error::Incomplete);
        }
        self.main.registry(&replay.net_guids)?;
        let by_id = self.main.index()?;
        let snapshots = saved
            .rows
            .into_iter()
            .map(|(i, row)| self.main.link(i, row))
            .collect::<Result<_, _>>()?;
        Ok(History {
            registrations: self.main.rows,
            snapshots,
            by_id,
            packets: replay.packets,
            main: self.coverage,
            checkpoints: saved.coverage,
        })
    }
}

pub fn read(bytes: &[u8], with_checkpoints: bool) -> Result<Decoded<History>, ReadError<Error>> {
    let builder = Builder::new(with_checkpoints);
    ReplayReader::new(builder.requirements()).project(bytes, builder)
}
#[cfg(not(target_arch = "wasm32"))]
pub fn read_path(
    path: impl AsRef<std::path::Path>,
    with_checkpoints: bool,
) -> Result<Decoded<History>, ReadError<Error>> {
    let builder = Builder::new(with_checkpoints);
    crate::paths::project(ReplayReader::new(builder.requirements()), path, builder)
}

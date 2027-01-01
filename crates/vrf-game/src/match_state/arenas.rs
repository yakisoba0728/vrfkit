#![forbid(unsafe_code)]

//! Sequoia arena cover graph. Parent components and generated child aliases
//! are joined only after both sides corroborate all three attachments.
mod source;
pub use crate::counters::Position;
use crate::{classes, counters::Stream, projection};
use std::collections::{BTreeMap, BTreeSet};
use vrf_engine::{
    CheckpointSummary, Decoded, ReadError, RecordSink, ReplayEvent, ReplayReader, ReplayRecords,
    ReplaySummary, ReplayVisitor,
};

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
    pub slot: u8,
    pub component_net_guid: u32,
    pub actor_net_guid: u32,
    pub open_ordinal: u64,
    pub scene_net_guid: u32,
    pub writes: Vec<Write>,
}
impl Cover {
    pub fn class(&self) -> &'static classes::Class {
        classes::lookup(source::COVER).expect("catalog contains the arena cover")
    }
    pub fn last_hidden(&self) -> Option<bool> {
        self.writes.iter().rev().find_map(|w| {
            if let Property::Hidden(v) = w.property {
                Some(v)
            } else {
                None
            }
        })
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Arena {
    pub actor_net_guid: u32,
    pub open_ordinal: u64,
    pub scene_root_net_guid: u32,
    pub covers: [Cover; 3],
}

#[derive(Default)]
pub struct Builder {
    stream: Stream,
    arenas: BTreeMap<u32, [Vec<Write>; 3]>,
    children: BTreeMap<u32, Vec<Write>>,
    error: Option<Error>,
}

impl Builder {
    pub fn requirements(&self) -> vrf_engine::ReadOptions {
        crate::counts_only()
    }
    pub fn observe(&mut self, packet: ReplayRecords<'_>) -> Result<(), Error> {
        sticky!(self, self.record(packet))
    }
    fn record(&mut self, rows: ReplayRecords<'_>) -> Result<(), Error> {
        let start = self.stream.record(rows).ok_or(Error::Incomplete)?;
        for a in rows.actors.iter().filter(|a| a.event == "open") {
            let id = a.actor_net_guid;
            let repeated = match a.class_path.as_deref() {
                Some(source::ARENA) => self.arenas.insert(id, Default::default()).is_some(),
                Some(p) if source::alias(p).is_some() => {
                    self.children.insert(id, Vec::new()).is_some()
                }
                _ => false,
            };
            if repeated {
                return Err(Error::Actor);
            }
        }
        for (i, row) in rows.fields.iter().enumerate() {
            let group = row.group_path.as_ref();
            if !group.starts_with("Cover") || row.handle == u32::MAX {
                continue;
            }
            let id = row.actor_net_guid;
            let position = Position::new(row, start + i as u64);
            if let Some(index) = source::component(group) {
                let Some(slots) = self.arenas.get_mut(&id) else {
                    continue;
                };
                if self.stream.actors.class_at(row) != Some(source::ARENA) {
                    return Err(Error::Actor);
                }
                let property = source::parent(rows.schema, row)?;
                slots[index].push(Write { position, property });
            } else if source::alias(group).is_some() {
                if self.stream.actors.class_at(row) != Some(group) {
                    return Err(Error::Actor);
                }
                self.children.get_mut(&id).ok_or(Error::Actor)?.push(Write {
                    position,
                    property: source::child(rows.schema, row)?,
                });
            }
        }
        Ok(())
    }

    pub fn finish(self, replay: &ReplaySummary) -> Result<Vec<Arena>, Error> {
        self.complete(
            projection::branch(replay),
            replay.field_rows,
            replay.actor_rows,
            replay.packets,
            replay.non_finite_frame_times,
        )
    }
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
        bad_times: u64,
    ) -> Result<Vec<Arena>, Error> {
        if let Some(e) = self.error {
            return Err(e);
        }
        if bad_times != 0 {
            return Err(Error::Clock);
        }
        let v = vrf_decode::measured_version(branch).ok_or(Error::Branch)?;
        let has_evidence = !self.arenas.is_empty() || !self.children.is_empty();
        if has_evidence
            && !matches!(
                v,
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
        let mut out = Vec::with_capacity(self.arenas.len());
        for (actor_net_guid, [a, b, c]) in std::mem::take(&mut self.arenas) {
            let open_ordinal = self
                .stream
                .actors
                .get(actor_net_guid)
                .ok_or(Error::Actor)?
                .opened
                .ordinal;
            let (root, first) = self.cover(actor_net_guid, 0, a)?;
            let (second_root, second) = self.cover(actor_net_guid, 1, b)?;
            let (third_root, third) = self.cover(actor_net_guid, 2, c)?;
            if [second_root, third_root] != [root; 2] {
                return Err(Error::Attachment);
            }
            let covers = [first, second, third];
            let mut distinct = BTreeSet::from([actor_net_guid, root]);
            for part in &covers {
                distinct.extend([
                    part.actor_net_guid,
                    part.component_net_guid,
                    part.scene_net_guid,
                ])
            }
            if distinct.len() != 11 {
                return Err(Error::Attachment);
            }
            out.push(Arena {
                actor_net_guid,
                open_ordinal,
                scene_root_net_guid: root,
                covers,
            });
        }
        if !self.children.is_empty() {
            return Err(Error::Attachment);
        }
        out.sort_unstable_by_key(|a| a.open_ordinal);
        Ok(out)
    }

    fn cover(
        &mut self,
        parent: u32,
        slot: usize,
        mut writes: Vec<Write>,
    ) -> Result<(u32, Cover), Error> {
        use Property::*;
        let component = writes
            .first()
            .and_then(|w| w.position.source.object_net_guid)
            .ok_or(Error::Attachment)?;
        if writes.len() != 5
            || !writes
                .iter()
                .all(|w| w.position.source.object_net_guid == Some(component))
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
            ChildActor(id),
        ] = std::array::from_fn(|i| writes[i].property)
        else {
            return Err(Error::Attachment);
        };
        let actor = self.stream.actors.get(id).ok_or(Error::Actor)?;
        if id != actor_net_guid || source::alias(&actor.class) != Some(slot) {
            return Err(Error::Attachment);
        }
        let links = self.children.remove(&id).ok_or(Error::Attachment)?;
        let mut counts = [0usize; 5];
        for w in &links {
            let count = match w.property {
                ParentActor(value) if value == parent => 0,
                AttachComponent(value) if value == component => 1,
                RelativeScale(_) => 2,
                Role(_) => 3,
                RemoteRole(_) => 4,
                Hidden(_) => continue,
                _ => return Err(Error::Attachment),
            };
            counts[count] += 1;
        }
        if counts[..3] != [1; 3] || counts[3] == 0 || counts[3] != counts[4] {
            return Err(Error::Attachment);
        }
        writes.extend(links);
        writes.sort_unstable_by_key(|w| w.position.field_row_ordinal);
        Ok((
            root,
            Cover {
                slot: slot as u8 + 1,
                component_net_guid: component,
                actor_net_guid,
                open_ordinal: actor.opened.ordinal,
                scene_net_guid,
                writes,
            },
        ))
    }
}

impl ReplayVisitor for Builder {
    type Error = Error;
    fn visit(&mut self, event: ReplayEvent<'_>) -> Result<(), Error> {
        if let ReplayEvent::Records(rows) = event {
            self.observe(rows)?
        }
        Ok(())
    }
}
impl RecordSink for Builder {
    type Output = Vec<Arena>;
    fn finish(self, replay: &ReplaySummary) -> Result<Vec<Arena>, Error> {
        Self::finish(self, replay)
    }
}
pub fn read(bytes: &[u8]) -> Result<Decoded<Vec<Arena>>, ReadError<Error>> {
    ReplayReader::new(crate::counts_only()).project(bytes, Builder::default())
}
#[cfg(not(target_arch = "wasm32"))]
pub fn read_path(
    path: impl AsRef<std::path::Path>,
) -> Result<Decoded<Vec<Arena>>, ReadError<Error>> {
    crate::paths::project(
        ReplayReader::new(crate::counts_only()),
        path,
        Builder::default(),
    )
}

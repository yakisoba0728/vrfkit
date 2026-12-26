//! In a snapshot, character properties can precede the corresponding
//! player state by several packets. Keep that later evidence separate
//! from the original row.

use super::{
    Error, Player, RecordProvenance, Result, Update, Values,
    health::{Body, Evidence, EvidenceKind, Prior},
    sources::{self, Accounts},
    window::{self, Input},
};
use crate::gameplay::{Subject, actors::Actors, identity::spawn_slot, roster};
use crate::{
    CheckpointEvent, CheckpointReader, CheckpointSummary, ReadError, ReadOptions, ReplayRecords,
};
use std::{collections::BTreeSet, sync::Arc};

/// One full cast array. The original observation and the completed
/// checkpoint can have different evidence for its owner.
#[derive(Debug, PartialEq, Eq)]
pub struct SavedUpdate {
    /// Only earlier writes can supply `observed.body`.
    pub observed: Update,
    /// Reciprocal character and state writes anywhere in this checkpoint.
    pub body: Option<Body>,
}

/// One position in a saved array. No cast identity, main-stream row,
/// inventory, round event or healing history is inferred from a snapshot.
#[derive(Debug, PartialEq)]
pub struct SavedFrame {
    /// Index in [`Snapshot::updates`].
    pub update: usize,
    pub position: u8,
    /// The original writes, with only the preceding account evidence.
    pub values: Arc<Values>,
    /// A single matching account from the complete snapshot.
    pub player: Option<Player>,
    /// Present when the completed snapshot's account and body agree.
    pub source: Option<Body>,
}

/// One independent snapshot. All row ordinals start at zero in the requested
/// checkpoint. Even repeated wire IDs name separate populations.
#[derive(Debug, PartialEq)]
#[non_exhaustive]
pub struct Snapshot {
    pub checkpoint_index: u32,
    updates: Vec<SavedUpdate>,
    frames: Vec<SavedFrame>,
}

impl Snapshot {
    /// Includes every empty array.
    #[must_use]
    pub fn updates(&self) -> &[SavedUpdate] {
        &self.updates
    }

    /// Positions in array order, indexed by `observed.frames` on each update.
    #[must_use]
    pub fn frames(&self) -> &[SavedFrame] {
        &self.frames
    }
}

pub(super) struct Reader<'a> {
    branch: &'a str,
    spawn: u32,
    legacy: bool,
    stage: window::Stage,
    actors: Actors,
    accounts: Accounts,
    evidence: Vec<Evidence>,
    subjects: Vec<Subject>,
    components: BTreeSet<(u32, u32)>,
    time: Option<u32>,
    packet: u32,
    fields: u64,
    snapshot: Snapshot,
}

impl<'a> Reader<'a> {
    pub(super) fn new(branch: &'a str, index: u32) -> Result<Self> {
        let version = crate::wire::health::measured(branch).ok_or(Error::Declaration)?;
        Ok(Self {
            branch,
            spawn: spawn_slot(version),
            legacy: window::legacy(branch),
            stage: window::Stage::default(),
            actors: Actors::default(),
            accounts: Accounts::default(),
            evidence: Vec::new(),
            subjects: Vec::new(),
            components: BTreeSet::new(),
            time: None,
            packet: 0,
            fields: 0,
            snapshot: Snapshot {
                checkpoint_index: index,
                updates: Vec::new(),
                frames: Vec::new(),
            },
        })
    }

    pub(super) fn records(&mut self, batch: ReplayRecords<'_>) -> Result<()> {
        for actor in batch.actors {
            self.actors.observe(actor, |_| true);
        }
        let end = self
            .fields
            .checked_add(batch.fields.len() as u64)
            .ok_or(Error::Incomplete)?;
        for input in window::inputs(batch.fields, self.fields) {
            let (ordinal, row) = match input? {
                Input::Cast(first, rows) => {
                    self.capture(batch.schema, first, rows)?;
                    continue;
                }
                Input::Other(ordinal, row) => (ordinal, row),
            };
            match self
                .accounts
                .observe(row, ordinal, batch.schema, &self.actors)?
            {
                sources::Account::Replacement => return Err(Error::Actor),
                sources::Account::First => self.clock(RecordProvenance::of(row))?,
                sources::Account::Unrelated => {}
            }
            if let Some(e) = Evidence::capture(
                &self.actors,
                self.spawn,
                row,
                batch.schema,
                ordinal,
                |k, class| {
                    matches!(
                        k,
                        EvidenceKind::PlayerState | EvidenceKind::SpawnedCharacter
                    ) && k.relevant(class)
                },
            ) {
                if e.value.is_none() {
                    return Err(Error::Actor);
                }
                self.clock(e.source)?;
                self.evidence.push(e);
            }
        }
        self.fields = end;
        Ok(())
    }

    fn clock(&mut self, at: RecordProvenance) -> Result<()> {
        if self
            .time
            .replace(at.time_ms)
            .is_some_and(|v| v != at.time_ms)
            || at.packet_id < self.packet
        {
            return Err(Error::Incomplete);
        }
        self.packet = at.packet_id;
        Ok(())
    }

    fn capture(
        &mut self,
        schema: crate::PacketSchema<'_>,
        first: u64,
        rows: &[crate::FieldRecord],
    ) -> Result<()> {
        let mut observed = Update::new(first, rows)?;
        let at = observed.source;
        self.clock(at)?;
        let key = (at.actor_net_guid, at.object_net_guid.ok_or(Error::Actor)?);
        if !self.components.insert(key) {
            return Err(Error::Baseline);
        }
        let decoder = window::Decoder {
            schema,
            accounts: &self.accounts,
            actors: &self.actors,
            legacy: self.legacy,
        };
        // Starting empty for every component requires every declared
        // position, including all nested array members, to be present.
        let positions = decoder.decode(&mut self.stage, &mut observed, rows, Vec::new())?;
        let frames = &mut self.snapshot.frames;
        let start = frames.len();
        for (i, values) in positions.into_iter().enumerate() {
            let field = rows
                .get((values.player.ordinal - first) as usize)
                .ok_or(Error::Window)?;
            self.subjects
                .push(roster::read_account(field).ok_or(Error::Actor)?);
            frames.push(SavedFrame {
                update: self.snapshot.updates.len(),
                position: i as u8,
                values,
                player: None,
                source: None,
            });
        }
        observed.frames = start..frames.len();
        self.snapshot.updates.push(SavedUpdate {
            observed,
            body: None,
        });
        Ok(())
    }

    pub(super) fn finish(mut self, actors: u64, fields: u64) -> Result<Snapshot> {
        self.stage.finish(self.branch, true)?;
        if actors != self.actors.rows || fields != self.fields {
            return Err(Error::Incomplete);
        }
        let mut earlier = Prior::new(&self.actors);
        let mut complete = Prior::new(&self.actors);
        let mut unique = BTreeSet::new();
        for e in &self.evidence {
            if !unique.insert((e.source.actor_net_guid, e.kind)) {
                return Err(Error::Actor);
            }
            complete.insert(e);
        }
        let mut evidence = self.evidence.iter().peekable();
        for saved in &mut self.snapshot.updates {
            let obs = &mut saved.observed;
            let at = obs.source;
            let actor = self.actors.get(at.actor_net_guid).ok_or(Error::Actor)?;
            // Only ordinary characters have been measured in snapshots.
            if !actor.active(at) || sources::original(&actor.class).is_some() {
                return Err(Error::Actor);
            }
            while let Some(e) = evidence.next_if(|e| e.row_ordinal < obs.fields.start) {
                earlier.insert(e);
            }
            obs.body = earlier.body(at.actor_net_guid, at);
            let end = RecordProvenance {
                packet_id: self.packet,
                ..at
            };
            saved.body = complete.body(at.actor_net_guid, end);
            for i in obs.frames.clone() {
                let frame = &mut self.snapshot.frames[i];
                frame.player = self
                    .accounts
                    .resolve(&self.subjects[i], end, fields, &self.actors);
                frame.source = frame.player.and_then(|p| {
                    saved
                        .body
                        .filter(|b| b.player_state_net_guid == p.player_state_net_guid)
                });
            }
        }
        Ok(self.snapshot)
    }
}

/// Decode a single indexed checkpoint independently of the main stream
/// and all earlier calls. An empty snapshot is a valid result.
///
/// ```no_run
/// use vrfkit::{CheckpointReader, gameplay::abilities};
/// let mut file = CheckpointReader::open("match.vrf")?;
/// if let Some(cp) = file.at_or_before(150_000) {
///     let (snapshot, _) = abilities::read_checkpoint(&mut file, cp.checkpoint_index)?;
///     for frame in snapshot.frames() {
///         if let Some(body) = frame.source {
///             println!("{} slot {}", body.character_net_guid, frame.values.slot.value);
///         }
///     }
/// }
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
///
/// # Errors
///
/// Returns the underlying reader error or rejects an unmeasured layout,
/// inconsistent ownership evidence, duplicate component or sparse baseline.
pub fn read_checkpoint(
    file: &mut CheckpointReader,
    index: u32,
) -> std::result::Result<(Snapshot, CheckpointSummary), ReadError<Error>> {
    let branch = file.metadata().header.replay_version.branch.clone();
    let mut reader = Reader::new(&branch, index).map_err(ReadError::Consumer)?;
    let summary = file.read(
        index,
        ReadOptions::default().with_movement_rows(false),
        |event| {
            if let CheckpointEvent::Records { records, .. } = event {
                reader.records(records)?;
            }
            Ok(())
        },
    )?;
    let snapshot = reader
        .finish(summary.actor_rows, summary.field_rows)
        .map_err(ReadError::Consumer)?;
    Ok((snapshot, summary))
}

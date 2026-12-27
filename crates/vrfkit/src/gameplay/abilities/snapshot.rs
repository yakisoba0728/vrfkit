//! In a snapshot, character properties can precede the corresponding
//! player state by several packets. Keep that later evidence separate
//! from the original row.

use super::{
    ArrayPresence, Error, Player, RecordProvenance, Result, Update, Values,
    health::{Body, Evidence, EvidenceKind, Prior},
    sources::{self, Accounts},
    window::{self, Input},
};
use crate::gameplay::{Subject, counters::Stream, identity::spawn_slot, roster};
use crate::{
    CheckpointEvent, CheckpointMetadata, CheckpointReader, CheckpointSummary, ReadError,
    ReadOptions, ReplayRecords,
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
    pub(super) presence: Vec<ArrayPresence>,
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

    /// Array membership within this snapshot, including explicit empty lists.
    #[must_use]
    pub fn presence(&self, frame: usize) -> Option<ArrayPresence> {
        self.presence.get(frame).copied()
    }
}

/// Decode one checkpoint while streaming the whole replay. Create a fresh
/// builder per index, feed every checkpoint records batch and finish with
/// the matching summary. No companion wire routes are needed.
pub struct SnapshotBuilder {
    branch: Box<str>,
    id: Option<Arc<str>>,
    error: Option<Error>,
    spawn: u32,
    legacy: bool,
    stage: window::Stage,
    stream: Stream,
    accounts: Accounts,
    evidence: Vec<Evidence>,
    subjects: Vec<Subject>,
    components: BTreeSet<(u32, u32)>,
    time: Option<u32>,
    packet: u32,
    snapshot: Snapshot,
}

impl SnapshotBuilder {
    /// Use the replay metadata branch and the zero-based checkpoint index.
    pub fn new(branch: &str, index: u32) -> Result<Self> {
        let version = vrf_decode::measured_version(branch).ok_or(Error::Declaration)?;
        Ok(Self {
            branch: branch.into(),
            id: None,
            error: None,
            spawn: spawn_slot(version),
            legacy: window::legacy(branch),
            stage: window::Stage::default(),
            stream: Stream::default(),
            accounts: Accounts::default(),
            evidence: Vec::new(),
            subjects: Vec::new(),
            components: BTreeSet::new(),
            time: None,
            packet: 0,
            snapshot: Snapshot {
                checkpoint_index: index,
                updates: Vec::new(),
                frames: Vec::new(),
                presence: Vec::new(),
            },
        })
    }

    /// Supply the two fields from [`CheckpointEvent::Records`].
    /// A refusal invalidates the entire snapshot.
    pub fn observe(
        &mut self,
        checkpoint: &CheckpointMetadata,
        batch: ReplayRecords<'_>,
    ) -> Result<()> {
        checked_observation!(
            self,
            if self.matches(checkpoint) {
                self.id
                    .get_or_insert_with(|| checkpoint.identity.checkpoint_id.clone());
                self.records(batch)
            } else {
                Err(Error::Incomplete)
            }
        )
    }

    fn matches(&self, checkpoint: &CheckpointMetadata) -> bool {
        checkpoint.identity.checkpoint_index == self.snapshot.checkpoint_index
            && self
                .id
                .as_ref()
                .is_none_or(|id| *id == checkpoint.identity.checkpoint_id)
    }

    fn records(&mut self, batch: ReplayRecords<'_>) -> Result<()> {
        let start = self.stream.record(batch).ok_or(Error::Incomplete)?;
        for input in window::inputs(batch.fields, start) {
            let (ordinal, row) = match input? {
                Input::Cast(first, rows) => {
                    self.capture(batch.schema, first, rows)?;
                    continue;
                }
                Input::Other(ordinal, row) => (ordinal, row),
            };
            match self
                .accounts
                .observe(row, ordinal, batch.schema, &self.stream.actors)?
            {
                sources::Account::Replacement => return Err(Error::Actor),
                sources::Account::First => self.clock(RecordProvenance::of(row))?,
                sources::Account::Unrelated => {}
            }
            if let Some(e) = Evidence::capture(
                &self.stream.actors,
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
            actors: &self.stream.actors,
            legacy: self.legacy,
        };
        // Starting empty for every component requires every declared
        // position, including all nested array members, to be present.
        let positions = decoder.decode(&mut self.stage, &mut observed, rows, Vec::new())?;
        let frames = &mut self.snapshot.frames;
        let start = frames.len();
        for (i, window::State { values, presence }) in positions.into_iter().enumerate() {
            self.snapshot.presence.push(presence);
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

    /// Resolve only evidence from this snapshot, including later claims.
    pub fn finish(mut self, summary: &CheckpointSummary) -> Result<Snapshot> {
        super::super::check_clock(self.error, summary.non_finite_frame_times, Error::Clock)?;
        let fields = summary.field_rows;
        if self
            .time
            .zip(summary.frame_time_ms())
            .is_some_and(|(row, frame)| row != frame)
            || !self.matches(&summary.metadata)
            || !self
                .stream
                .covers(fields, summary.actor_rows, summary.packets)
        {
            return Err(Error::Incomplete);
        }
        self.stage.finish(&self.branch, true)?;
        let mut earlier = Prior::new(&self.stream.actors);
        let mut complete = Prior::new(&self.stream.actors);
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
            let actor = self
                .stream
                .actors
                .get(at.actor_net_guid)
                .ok_or(Error::Actor)?;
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
                frame.player =
                    self.accounts
                        .resolve(&self.subjects[i], end, fields, &self.stream.actors);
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
    let mut reader = SnapshotBuilder::new(&file.metadata().header.replay_version.branch, index)
        .map_err(ReadError::Consumer)?;
    let summary = file.read(
        index,
        ReadOptions::default().with_movement_rows(false),
        |event| {
            if let CheckpointEvent::Records {
                checkpoint,
                records,
                ..
            } = event
            {
                reader.observe(checkpoint, records)?;
            }
            Ok(())
        },
    )?;
    let snapshot = reader.finish(&summary).map_err(ReadError::Consumer)?;
    Ok((snapshot, summary))
}

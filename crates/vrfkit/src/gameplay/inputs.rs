//! Join controller calls to preceding main-stream field observations.
//! No actor lifetime, key binding or completed action is inferred.

mod inventory;
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use vrf_decode::input_event::Layout;
use vrf_decode::replicated::ModifierLayout;

use super::{RecordProvenance, spawned_character_observation};
use crate::groups::BOMB_PLAYER_STATE;
use crate::wire::{InputCapture, InputEvent, Observation, Route, Value, input_rows};
use crate::{FieldRecord, ReplayEvent, ReplaySummary};

pub use inventory::{Inventory, SlotContents, SlotSelection};
pub(super) use inventory::{MULTI, SINGLE};

/// Latest observed SpawnedCharacter on the state, including an explicit clear.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct InputSpawn {
    pub character_net_guid: u32,
    pub spawn_row_ordinal: u64,
}

/// Evidence strictly preceding a controller capture in physical field order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum InputAssociation {
    UnknownPlayerId,
    AmbiguousPlayerId,
    PlayerState {
        player_state_net_guid: u32,
        state_id_row_ordinal: u64,
        /// No write differs from a write of zero.
        spawn: Option<InputSpawn>,
    },
}

impl InputAssociation {
    /// The unique state's preceding nonzero body reference, if observed.
    #[must_use]
    pub fn character_net_guid(self) -> Option<u32> {
        match self {
            Self::PlayerState {
                spawn: Some(write), ..
            } if write.character_net_guid != 0 => Some(write.character_net_guid),
            _ => None,
        }
    }
}

/// One complete call. The source actor is the controller. All ordinals
/// count from zero across the main-stream fields, including unrelated rows.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct RecordedInput {
    pub source: RecordProvenance,
    /// InputEventData immediately follows this PlayerID.
    pub player_row_ordinal: u64,
    pub capture: InputCapture,
    pub association: InputAssociation,
    /// Present on a slot button with a mapped character and a known binding.
    pub slot: Option<SlotSelection>,
}

/// Totals and final slot bindings for one completed replay. These counts
/// describe observed calls and writes, including releases and repeated values.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct InputSummary {
    /// Controller capture layout measured on this branch.
    pub supported: bool,
    pub calls: u64,
    /// Calls with a unique state and a nonzero preceding body reference.
    pub mapped: u64,
    /// PlayerId and SpawnedCharacter writes on input-enabled branches.
    pub state_writes: u64,
    /// Slot button calls with a mapped body, even if the binding is unknown.
    pub slot_lookups: u64,
    pub slot_writes: u64,
    pub single_writes: u64,
    pub multi_writes: u64,
    pub inventory: Inventory,
}

/// A failed timeline cannot supply complete association evidence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum InputTimelineError {
    #[error("input and inventory tracking requires InputCapture and MultiContents wire routes")]
    MissingWire,
    #[error("the branch has no measured inventory layout")]
    Unsupported,
    #[error("missing, reordered or inconsistent main-stream evidence")]
    Incomplete,
    #[error("invalid PlayerId or SpawnedCharacter write")]
    State,
    #[error("refused or inconsistent controller call")]
    Capture,
    #[error("invalid slot binding, contents or sparse update without its base")]
    Inventory,
}
use InputTimelineError as Error;

#[derive(Debug, Default)]
struct Characters {
    ids: BTreeMap<u32, i32>,
    claims: BTreeMap<i32, BTreeMap<u32, u64>>,
    bodies: BTreeMap<u32, InputSpawn>,
}

impl Characters {
    fn observe(&mut self, row: &FieldRecord, ordinal: u64) -> Result<(), Error> {
        let actor = row.actor_net_guid;
        if actor == 0 || actor & 1 != 0 || row.object_net_guid.is_some() {
            return Err(Error::State);
        }
        if row.field_name.as_deref() == Some("PlayerId") {
            let id = row
                .value_i64()
                .and_then(|v| i32::try_from(v).ok())
                .ok_or(Error::State)?;
            if row.handle != 14
                || row.compatible_checksum != Some(2_396_673_102)
                || row.bit_count != 32
                || row.raw_bits.as_deref() != Some(&id.to_le_bytes())
            {
                return Err(Error::State);
            }
            if let Some(old) = self.ids.insert(actor, id) {
                let owners = self.claims.get_mut(&old).ok_or(Error::State)?;
                owners.remove(&actor);
                if owners.is_empty() {
                    self.claims.remove(&old);
                }
            }
            self.claims.entry(id).or_default().insert(actor, ordinal);
        } else {
            let body = spawned_character_observation(row)
                .ok()
                .flatten()
                .filter(|write| row.handle == 198 && write.character.net_guid & 1 == 0)
                .ok_or(Error::State)?;
            self.bodies.insert(
                actor,
                InputSpawn {
                    character_net_guid: body.character.net_guid,
                    spawn_row_ordinal: ordinal,
                },
            );
        }
        Ok(())
    }

    fn lookup(&self, id: i32) -> InputAssociation {
        let Some(states) = self.claims.get(&id) else {
            return InputAssociation::UnknownPlayerId;
        };
        let Some((&state, &ordinal)) = states.first_key_value() else {
            return InputAssociation::UnknownPlayerId;
        };
        if states.len() != 1 {
            return InputAssociation::AmbiguousPlayerId;
        }
        InputAssociation::PlayerState {
            player_state_net_guid: state,
            state_id_row_ordinal: ordinal,
            spawn: self.bodies.get(&state).copied(),
        }
    }
}

/// Stream controller captures with the exact preceding state and inventory
/// evidence. All bindings come from field writes, including writes in the same
/// packet. For packet-scoped actor lifetimes use [`super::MainIdentityTimeline`].
///
/// Use a fresh tracker for each replay. It retains current states, inventory
/// objects and a reusable vector of the current packet's inputs.
///
/// ```no_run
/// use vrfkit::{ReadOptions, ReplayReader, gameplay::InputTimeline};
/// let mut inputs = InputTimeline::default();
/// let options = ReadOptions::default().with_wire_routes(InputTimeline::WIRE_ROUTES);
/// let replay = ReplayReader.read_path_with_options("match.vrf", options, |event| {
///     for input in inputs.observe(&event)? {
///         if let Some(slot) = input.slot {
///             println!("{} {:?}", input.source.time_ms, slot.contents);
///         }
///     }
///     Ok::<(), vrfkit::gameplay::InputTimelineError>(())
/// })?;
/// let summary = inputs.finish(&replay)?;
/// println!("{} of {} calls mapped", summary.mapped, summary.calls);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Debug, Default)]
pub struct InputTimeline {
    branch: Option<String>,
    layout: Option<ModifierLayout>,
    characters: Characters,
    fields: u64,
    packet: Option<u32>,
    summary: InputSummary,
    batch: Vec<RecordedInput>,
    error: Option<Error>,
}

impl InputTimeline {
    /// Companion routes needed for the input and inventory timeline.
    pub const WIRE_ROUTES: &'static [Route] = &[Route::InputCapture, Route::MultiContents];

    fn require_routes(routes: crate::wire::Routes) -> Result<(), Error> {
        if Self::WIRE_ROUTES
            .iter()
            .all(|&route| routes.contains(route))
        {
            Ok(())
        } else {
            Err(Error::MissingWire)
        }
    }

    /// Supply every unmodified notification in file order. A callback without
    /// main-stream captures returns an empty slice. Copy needed records before
    /// the next callback. All results are provisional until [`Self::finish`].
    ///
    /// # Errors
    ///
    /// An invalid recognized write or refused call invalidates the timeline.
    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<&[RecordedInput], Error> {
        if let Some(error) = self.error {
            return Err(error);
        }
        self.batch.clear();
        if let Err(error) = self.record(event) {
            self.error = Some(error);
            return Err(error);
        }
        Ok(&self.batch)
    }

    fn record(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        if let ReplayEvent::Metadata(metadata) = event {
            if self.branch.is_some() {
                return Err(Error::Incomplete);
            }
            let branch = &metadata.header.replay_version.branch;
            self.layout = Some(ModifierLayout::for_branch(branch).ok_or(Error::Unsupported)?);
            self.summary.supported = Layout::for_branch(branch).is_some();
            self.branch = Some(branch.clone());
            return Ok(());
        }
        let layout = self.layout.ok_or(Error::Incomplete)?;
        if let ReplayEvent::Records(records) = event {
            Self::require_routes(records.wire_routes)?;
            let values = records.wire_values.ok_or(Error::MissingWire)?;
            if let Some(first) = records.fields.first() {
                if self.packet.is_some_and(|p| p >= first.packet_id) {
                    return Err(Error::Incomplete);
                }
                self.packet = Some(first.packet_id);
            }
            self.records(records.fields, values, layout)?;
            self.fields += records.fields.len() as u64;
        }
        Ok(())
    }

    fn records(
        &mut self,
        fields: &[FieldRecord],
        values: &[Observation],
        layout: ModifierLayout,
    ) -> Result<(), Error> {
        let mut next = 0;
        for obs in values
            .iter()
            .filter(|v| matches!(v.route, Route::InputCapture | Route::MultiContents))
        {
            let preceding = fields
                .get(next..obs.fields.start)
                .ok_or(Error::Incomplete)?;
            self.writes(preceding, self.fields + next as u64, layout)?;
            let ordinal = self.fields + obs.fields.start as u64;
            let rows = fields.get(obs.fields.clone()).ok_or(Error::Incomplete)?;
            match (obs.route, &obs.value, rows) {
                (Route::MultiContents, Ok(Value::MultiContents(delta)), [row]) => {
                    self.summary.multi(row, ordinal, delta)?;
                }
                (Route::InputCapture, Ok(Value::InputCapture(input)), _)
                    if self.summary.supported =>
                {
                    self.capture(rows, ordinal, *input)?;
                }
                (Route::MultiContents, _, _) => return Err(Error::Inventory),
                _ => return Err(Error::Capture),
            }
            next = obs.fields.end;
        }
        self.writes(&fields[next..], self.fields + next as u64, layout)
    }

    fn writes(
        &mut self,
        fields: &[FieldRecord],
        start: u64,
        layout: ModifierLayout,
    ) -> Result<(), Error> {
        for (i, row) in fields.iter().enumerate() {
            let at = start + i as u64;
            match row.field_name.as_deref() {
                Some("PlayerId" | "SpawnedCharacter")
                    if self.summary.supported
                        && vrf_decode::canonical_group(&row.group_path) == BOMB_PLAYER_STATE =>
                {
                    self.characters.observe(row, at)?;
                    self.summary.state_writes += 1;
                }
                Some("ItemSlots") => self.summary.binding(row, at, layout)?,
                Some("Contents") => self.summary.single(row, at)?,
                _ => {}
            }
        }
        Ok(())
    }

    fn capture(
        &mut self,
        rows: &[FieldRecord],
        ordinal: u64,
        capture: InputCapture,
    ) -> Result<(), Error> {
        let (player, _) = input_rows(rows, capture.player_id).map_err(|_| Error::Capture)?;
        let association = self.characters.lookup(capture.player_id);
        let character = association.character_net_guid();
        let slot = match (capture.event, character) {
            (
                InputEvent::SlotButton {
                    slot, item_index, ..
                },
                Some(body),
            ) => {
                self.summary.slot_lookups += 1;
                self.summary.inventory.lookup(body, slot, item_index)
            }
            _ => None,
        };
        self.summary.calls += 1;
        self.summary.mapped += u64::from(character.is_some());
        self.batch.push(RecordedInput {
            source: RecordProvenance::of(player),
            player_row_ordinal: ordinal,
            capture,
            association,
            slot,
        });
        Ok(())
    }

    /// Current inventory after the last complete callback. Earlier inputs
    /// use their saved [`RecordedInput::slot`] even within that packet.
    pub fn inventory(&self) -> Result<&Inventory, Error> {
        self.error.map_or(Ok(&self.summary.inventory), Err)
    }

    /// Finish after a successful read. The branch, field totals and both
    /// route counts must agree. These checks cannot identify replay content.
    ///
    /// # Errors
    ///
    /// Returns the first observation error or rejects missing evidence.
    pub fn finish(self, replay: &ReplaySummary) -> Result<InputSummary, Error> {
        if let Some(error) = self.error {
            return Err(error);
        }
        let counts = replay.wire_counts.as_ref().ok_or(Error::MissingWire)?;
        Self::require_routes(counts.routes)?;
        let complete = |route, n| {
            let totals = counts.get(route);
            totals.observed == n && totals.decoded == n
        };
        if self.branch.as_ref() != Some(&replay.metadata.header.replay_version.branch)
            || self.fields != replay.field_rows
            || !complete(Route::InputCapture, self.summary.calls)
            || !complete(Route::MultiContents, self.summary.multi_writes)
        {
            return Err(Error::Incomplete);
        }
        Ok(self.summary)
    }
}

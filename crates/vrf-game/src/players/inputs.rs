#![forbid(unsafe_code)]

//! Input capture and inventory state at the physical row of each call.
//! The transient input slice is cleared before the next notification.
mod inventory;
pub use inventory::{Inventory, SlotContents, SlotSelection};
pub(crate) use inventory::{MULTI, SINGLE};

use crate::{RecordProvenance, groups::PLAYER, projection, spawned_character_observation};
use std::collections::BTreeMap;
use vrf_data::{BuildId, ModifierLayout};
use vrf_decode::{
    Route, Routes, Value,
    input_event::{InputCapture, InputEvent, Layout},
    wire::input_rows,
};
use vrf_engine::{ReadOptions, ReplayEvent, ReplayRecords, ReplaySummary};
use vrf_records::FieldRecord;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InputSpawn {
    pub character_net_guid: u32,
    pub spawn_row_ordinal: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum InputAssociation {
    UnknownPlayerId,
    AmbiguousPlayerId,
    PlayerState {
        player_state_net_guid: u32,
        state_id_row_ordinal: u64,
        spawn: Option<InputSpawn>,
    },
}

impl InputAssociation {
    pub fn character_net_guid(self) -> Option<u32> {
        let Self::PlayerState {
            spawn: Some(body), ..
        } = self
        else {
            return None;
        };
        (body.character_net_guid != 0).then_some(body.character_net_guid)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RecordedInput {
    pub source: RecordProvenance,
    pub player_row_ordinal: u64,
    pub capture: InputCapture,
    pub association: InputAssociation,
    pub slot: Option<SlotSelection>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InputSummary {
    pub supported: bool,
    pub calls: u64,
    pub mapped: u64,
    pub state_writes: u64,
    pub slot_lookups: u64,
    pub slot_writes: u64,
    pub single_writes: u64,
    pub multi_writes: u64,
    pub inventory: Inventory,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum InputTimelineError {
    #[error("non-finite replay frame time")]
    Clock,
    #[error("input and inventory tracking require InputCapture and MultiContents")]
    MissingWire,
    #[error("unknown inventory layout")]
    Unsupported,
    #[error("inconsistent input history or row count")]
    Incomplete,
    #[error("invalid PlayerId or SpawnedCharacter declaration")]
    State,
    #[error("input call refused or misaligned")]
    Capture,
    #[error("invalid inventory declaration or missing base for a sparse write")]
    Inventory,
}
use InputTimelineError as Error;

#[derive(Debug, Default)]
struct Player {
    identity: Option<(i32, u64)>,
    spawn: Option<InputSpawn>,
}

#[derive(Debug, Default)]
pub struct InputTimeline {
    branch: Option<String>,
    layout: Option<ModifierLayout>,
    players: BTreeMap<u32, Player>,
    claims: BTreeMap<i32, Vec<u32>>,
    fields: u64,
    last: Option<u32>,
    summary: InputSummary,
    batch: Vec<RecordedInput>,
    error: Option<Error>,
}

sink!(InputTimeline, InputSummary, Error);

impl InputTimeline {
    pub const WIRE_ROUTES: &'static [Route] = &[Route::InputCapture, Route::MultiContents];
    pub fn requirements(&self) -> ReadOptions {
        crate::counts_only().with_routes(Routes::only(Self::WIRE_ROUTES))
    }

    fn require(routes: Routes) -> Result<(), Error> {
        Self::WIRE_ROUTES
            .iter()
            .all(|&r| routes.contains(r))
            .then_some(())
            .ok_or(Error::MissingWire)
    }

    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<&[RecordedInput], Error> {
        sticky!(self, self.accept(event))?;
        Ok(&self.batch)
    }

    fn accept(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        self.batch.clear();
        if let Some(version) = projection::enter(&mut self.branch, event, Error::Incomplete)? {
            self.layout = Some(
                BuildId::for_branch(version)
                    .ok_or(Error::Unsupported)?
                    .modifiers(),
            );
            self.summary.supported = Layout::for_branch(version).is_some();
        }
        let ReplayEvent::Records(rows) = event else {
            return Ok(());
        };
        Self::require(rows.wire_routes)?;
        if let Some(first) = rows.fields.first() {
            if self
                .last
                .replace(first.packet_id)
                .is_some_and(|p| p >= first.packet_id)
            {
                return Err(Error::Incomplete);
            }
        }
        self.packet(*rows, self.layout.ok_or(Error::Incomplete)?)?;
        self.fields += rows.fields.len() as u64;
        Ok(())
    }

    fn packet(&mut self, rows: ReplayRecords<'_>, layout: ModifierLayout) -> Result<(), Error> {
        let mut cursor = 0;
        for obs in rows.wire_values.ok_or(Error::MissingWire)? {
            if !Self::WIRE_ROUTES.contains(&obs.route) {
                continue;
            }
            self.writes(
                rows.fields
                    .get(cursor..obs.fields.start)
                    .ok_or(Error::Incomplete)?,
                cursor,
                layout,
            )?;
            let at = self.fields + obs.fields.start as u64;
            let evidence = obs.source(rows.fields).ok_or(Error::Incomplete)?;
            match obs.route {
                Route::MultiContents => {
                    let (Ok(Value::MultiContents(update)), [field]) = (&obs.value, evidence) else {
                        return Err(Error::Inventory);
                    };
                    self.summary.multi(field, at, update)?;
                }
                Route::InputCapture if self.summary.supported => {
                    let Ok(Value::InputCapture(capture)) = &obs.value else {
                        return Err(Error::Capture);
                    };
                    self.capture(evidence, at, *capture)?;
                }
                _ => return Err(Error::Capture),
            }
            cursor = obs.fields.end;
        }
        self.writes(&rows.fields[cursor..], cursor, layout)
    }

    fn writes(
        &mut self,
        rows: &[FieldRecord],
        offset: usize,
        layout: ModifierLayout,
    ) -> Result<(), Error> {
        for (i, row) in rows.iter().enumerate() {
            let ordinal = self.fields + (offset + i) as u64;
            match row.field_name.as_deref() {
                Some("PlayerId" | "SpawnedCharacter")
                    if self.summary.supported
                        && vrf_decode::canonical_group(&row.group_path) == PLAYER =>
                {
                    self.state(row, ordinal)?;
                    self.summary.state_writes += 1;
                }
                Some("ItemSlots") => self.summary.binding(row, ordinal, layout)?,
                Some("Contents") => self.summary.single(row, ordinal)?,
                _ => {}
            }
        }
        Ok(())
    }

    fn state(&mut self, field: &FieldRecord, ordinal: u64) -> Result<(), Error> {
        let actor = field.actor_net_guid;
        if actor == 0 || actor & 1 != 0 || field.object_net_guid.is_some() {
            return Err(Error::State);
        }
        let player = self.players.entry(actor).or_default();
        if field.field_name.as_deref() == Some("SpawnedCharacter") {
            let guid = spawned_character_observation(field)
                .ok()
                .flatten()
                .ok_or(Error::State)?
                .character
                .net_guid;
            if field.handle != 198 || guid & 1 != 0 {
                return Err(Error::State);
            }
            player.spawn = Some(InputSpawn {
                character_net_guid: guid,
                spawn_row_ordinal: ordinal,
            });
            return Ok(());
        }
        let id = field
            .value_i64()
            .and_then(|n| i32::try_from(n).ok())
            .ok_or(Error::State)?;
        if field.handle != 14
            || field.compatible_checksum != Some(2_396_673_102)
            || field.bit_count != 32
            || field.raw_bits.as_deref() != Some(&id.to_le_bytes())
        {
            return Err(Error::State);
        }
        if let Some((prev, _)) = player.identity.replace((id, ordinal)) {
            if prev == id {
                return Ok(());
            }
            let old = self.claims.get_mut(&prev).ok_or(Error::State)?;
            old.retain(|&state| state != actor);
            if old.is_empty() {
                self.claims.remove(&prev);
            }
        }
        self.claims.entry(id).or_default().push(actor);
        Ok(())
    }

    fn association(&self, id: i32) -> InputAssociation {
        let Some(claims) = self.claims.get(&id) else {
            return InputAssociation::UnknownPlayerId;
        };
        let &[state] = claims.as_slice() else {
            return InputAssociation::AmbiguousPlayerId;
        };
        let player = &self.players[&state];
        InputAssociation::PlayerState {
            player_state_net_guid: state,
            state_id_row_ordinal: player.identity.expect("claimed ID").1,
            spawn: player.spawn,
        }
    }

    fn capture(
        &mut self,
        rows: &[FieldRecord],
        ordinal: u64,
        capture: InputCapture,
    ) -> Result<(), Error> {
        let (row, _) = input_rows(rows, capture.player_id).map_err(|_| Error::Capture)?;
        let association = self.association(capture.player_id);
        let body = association.character_net_guid();
        let slot = if let (
            Some(actor),
            InputEvent::SlotButton {
                slot, item_index, ..
            },
        ) = (body, capture.event)
        {
            self.summary.slot_lookups += 1;
            self.summary.inventory.lookup(actor, slot, item_index)
        } else {
            None
        };
        self.summary.calls += 1;
        self.summary.mapped += u64::from(body.is_some());
        self.batch.push(RecordedInput {
            source: RecordProvenance::of(row),
            player_row_ordinal: ordinal,
            capture,
            association,
            slot,
        });
        Ok(())
    }

    pub fn inventory(&self) -> Result<&Inventory, Error> {
        self.error.map_or(Ok(&self.summary.inventory), Err)
    }

    pub fn finish(self, replay: &ReplaySummary) -> Result<InputSummary, Error> {
        projection::check_clock(self.error, replay, Error::Clock)?;
        let counts = replay.wire_counts.as_ref().ok_or(Error::MissingWire)?;
        Self::require(counts.routes)?;
        if self.branch.as_deref() != Some(projection::branch(replay))
            || self.fields != replay.field_rows
        {
            return Err(Error::Incomplete);
        }
        for (route, n) in [
            (Route::InputCapture, self.summary.calls),
            (Route::MultiContents, self.summary.multi_writes),
        ] {
            let total = counts.get(route);
            if (total.observed, total.decoded) != (n, n) {
                return Err(Error::Incomplete);
            }
        }
        Ok(self.summary)
    }
}

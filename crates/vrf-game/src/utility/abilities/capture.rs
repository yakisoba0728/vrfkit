#![forbid(unsafe_code)]

//! Main stream coordinator. Health, inventory and accounts advance alongside
//! the same physical field ordinal. No extra pass over the file is needed.
use super::{Error, History, Result, Update, health, loadout::Loadout, sources, window};
use crate::{GameplayKind, RoundStart, actors::Actors, native_event, projection};
use vrf_data::{BuildId, ModifierLayout};
use vrf_decode::Route;
use vrf_engine::{EventChunk, ReplayEvent, ReplayRecords, ReplaySummary};
use vrf_records::FieldRecord;

#[derive(Default)]
pub struct Builder {
    pub(super) health: health::Builder,
    accounts: sources::Accounts,
    extra: Vec<health::Evidence>,
    loadout: Loadout,
    layout: Option<ModifierLayout>,
    legacy: bool,
    stage: window::Stage,
    events: u64,
    pub(super) fields: u64,
    history: History,
    error: Option<Error>,
}

impl Builder {
    pub const WIRE_ROUTES: &'static [Route] = &[
        Route::DamageBase,
        Route::DamagePoint,
        Route::Heal,
        Route::OverhealDecay,
        Route::SectionLifeChange,
        Route::MultiContents,
    ];

    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<()> {
        sticky!(self, {
            self.health.observe(event)?;
            match event {
                ReplayEvent::Metadata(m) => {
                    let branch = &m.header.replay_version.branch;
                    self.layout = BuildId::for_branch(branch).map(BuildId::modifiers);
                    self.legacy = window::legacy(branch);
                }
                ReplayEvent::ContainerEvent(c) => self.native(c)?,
                ReplayEvent::Records(rows) => self.packet(rows)?,
                _ => {}
            }
            Ok(())
        })
    }

    fn native(&mut self, c: &EventChunk<'_>) -> Result<()> {
        let event_row_ordinal = self.events;
        self.events += 1;
        if c.group != "roundStarted" {
            return if crate::events::payload_named(c.payload, 1, "RoundStart") {
                Err(Error::Round)
            } else {
                Ok(())
            };
        }
        let event = native_event(c).ok().flatten().ok_or(Error::Round)?;
        let GameplayKind::RoundStarted { round_number } = event.kind else {
            return Err(Error::Round);
        };
        let rounds = &mut self.history.rounds;
        if rounds.len() != round_number as usize
            || rounds.last().is_some_and(|r| r.time_ms >= c.time1)
        {
            return Err(Error::Round);
        }
        rounds.push(RoundStart {
            round_number,
            time_ms: c.time1,
            event_row_ordinal,
        });
        Ok(())
    }

    fn packet(&mut self, rows: &ReplayRecords<'_>) -> Result<()> {
        let layout = self.layout.ok_or(Error::Incomplete)?;
        if !rows.wire_routes.contains(Route::MultiContents) {
            return Err(Error::Incomplete);
        }
        let mut updates = rows
            .wire_values
            .ok_or(Error::Incomplete)?
            .iter()
            .filter(|o| o.route == Route::MultiContents);
        let mut next = updates.next();
        for input in window::inputs(rows.fields, self.fields) {
            match input? {
                window::Input::Cast(start, block) => self.cast(*rows, start, block)?,
                window::Input::Other(index, field) => {
                    let actors = self.health.actors();
                    self.accounts.observe(field, index, rows.schema, actors)?;
                    if let Some(ev) =
                        self.health
                            .ownership(field, rows.schema, index, sources::additional)
                    {
                        ev.value.ok_or(Error::Actor)?;
                        self.extra.push(ev);
                    }
                    let contents =
                        if next.is_some_and(|o| o.fields.start as u64 == index - self.fields) {
                            std::mem::replace(&mut next, updates.next())
                        } else {
                            None
                        };
                    self.loadout
                        .observe(field, index, rows.schema, actors, layout, contents)?;
                }
            }
        }
        if next.is_some() {
            return Err(Error::Inventory);
        }
        self.fields += rows.fields.len() as u64;
        Ok(())
    }

    #[inline(never)]
    fn cast(&mut self, packet: ReplayRecords<'_>, start: u64, block: &[FieldRecord]) -> Result<()> {
        let mut update = Update::new(start, block)?;
        let previous = self.history.previous(&update)?;
        let prior = previous
            .clone()
            .map(|i| window::State {
                values: self.history.frames[i].values.clone(),
                presence: self.history.presence[i],
            })
            .collect();
        let decoder = window::Decoder {
            actors: self.health.actors(),
            accounts: &self.accounts,
            schema: packet.schema,
            legacy: self.legacy,
        };
        let frames = decoder.decode(&mut self.stage, &mut update, block, prior)?;
        let coverage = &mut self.history.coverage;
        coverage.cast_rows += block.len() as u64;
        coverage.empty_updates += u64::from(block.len() == 1);
        coverage.parent_bits += u64::from(block.last().ok_or(Error::Window)?.bit_count);
        coverage.projected_bits += block.iter().map(|f| u64::from(f.bit_count)).sum::<u64>();
        self.history.apply(update, frames, previous);
        Ok(())
    }

    pub fn finish(self, replay: &ReplaySummary) -> Result<History> {
        Ok(self.finish_with_evidence(replay)?.0)
    }

    pub(super) fn finish_with_evidence(
        self,
        replay: &ReplaySummary,
    ) -> Result<(History, Actors, Loadout)> {
        projection::check_clock(self.error, replay, Error::Clock)?;
        let counts = replay.wire_counts.as_ref().ok_or(Error::Incomplete)?;
        if replay.event_chunks != self.events
            || !counts.routes.contains(Route::MultiContents)
            || counts.get(Route::MultiContents) != &self.loadout.multi
        {
            return Err(Error::Incomplete);
        }
        if self.history.rounds.is_empty() {
            return Err(Error::Round);
        }
        self.stage.finish(projection::branch(replay), false)?;
        let (health, actors) = self.health.finish_with_actors(replay)?;
        if health.coverage.rejected_calls != 0 || health.coverage.rejected_writes != 0 {
            return Err(Error::Counter);
        }
        let mut history = self.history;
        history.health = health;
        history.coverage.inventory_rows = self.loadout.rows();
        history.resolve(&actors, &self.extra)?;
        history.compare(&self.loadout)?;
        Ok((history, actors, self.loadout))
    }
}

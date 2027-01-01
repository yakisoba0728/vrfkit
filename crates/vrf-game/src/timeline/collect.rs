#![forbid(unsafe_code)]

//! Collect live gameplay and completed histories. Each category uses its own
//! deterministic order before the global sort, even in a larger mask.
mod extended;

use super::{
    Category, CategoryRefusal, Error, EventMask, MAX_EVENTS, NO_PACKET, PartialTimelineReport,
    Payload, TimelineEvent, TimelineReport,
};
use crate::{
    GameplayEvent, GameplayKind, ability_casts, agent_mechanics, buy_requests, crosshair, doors,
    firing, footsteps, interactables, loot, pings, review, spike_actions, spotting, statuses,
    vision_effects, voice_cosmetics, zoom,
};
use vrf_engine::ReplayEvent;

pub(super) struct Output {
    timeline: TimelineReport,
    // Only the opt-in readers can turn a projection error into a refusal.
    refusals: Option<Vec<CategoryRefusal>>,
}

impl Output {
    pub(super) fn new(mask: EventMask) -> Self {
        Self {
            timeline: TimelineReport {
                enabled: mask,
                counts: Category::ALL
                    .iter()
                    .copied()
                    .filter(|c| mask.contains(c.mask()))
                    .map(|c| (c, 0))
                    .collect(),
                events: Vec::new(),
            },
            refusals: None,
        }
    }

    pub(super) fn collect_refusals(&mut self) {
        self.refusals = Some(Vec::new());
    }

    pub(super) fn refuse(&mut self, error: Error) -> Result<(), Error> {
        let Some(refusals) = &mut self.refusals else {
            return Err(error);
        };
        let Error::Projection { category, source } = error else {
            return Err(error);
        };
        let count = self
            .timeline
            .counts
            .remove(&category)
            .ok_or(Error::Incomplete)?;
        self.timeline.enabled = self.timeline.enabled - category.mask();
        // Gameplay emits during traversal, so it may already have a prefix.
        if count != 0 {
            self.timeline
                .events
                .retain(|event| event.category() != category);
        }
        refusals.push(CategoryRefusal { category, source });
        Ok(())
    }

    // The shared review can finish with different results for each history.
    fn selected<T, E: std::error::Error + Send + Sync + 'static>(
        &mut self,
        category: Category,
        history: Option<Result<T, E>>,
    ) -> Result<Option<T>, Error> {
        match history.transpose() {
            Ok(value) => Ok(value),
            Err(source) => {
                self.refuse(Error::projection(category, source))?;
                Ok(None)
            }
        }
    }

    pub(super) fn gameplay(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        if !self.timeline.enabled.contains(EventMask::GAMEPLAY) {
            return Ok(());
        }
        let mut emit = |time_ms, packet_id, kind| {
            let ordinal = self.timeline.events.len() as u64;
            self.push(
                time_ms,
                packet_id,
                Payload::Gameplay(GameplayEvent {
                    ordinal,
                    time_ms,
                    kind,
                }),
            )
        };
        let invalid = |e| Error::projection(Category::Gameplay, e);
        match event {
            ReplayEvent::ContainerEvent(chunk) => {
                if let Some(observation) =
                    crate::native_event_with_activity(chunk).map_err(invalid)?
                {
                    emit(observation.time_ms(), NO_PACKET, observation.kind)?;
                }
            }
            ReplayEvent::Records(rows) => {
                for row in rows.fields {
                    if let Some(phase) = crate::events::phase(row).map_err(invalid)? {
                        emit(
                            row.time_ms,
                            row.packet_id,
                            GameplayKind::RoundPhaseObserved(phase),
                        )?;
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    pub(super) fn push(
        &mut self,
        time_ms: u32,
        packet_id: u32,
        payload: Payload,
    ) -> Result<(), Error> {
        if self.timeline.events.len() >= MAX_EVENTS {
            return Err(Error::Limit);
        }
        self.timeline
            .events
            .try_reserve(1)
            .map_err(|_| Error::Limit)?;
        let count = self
            .timeline
            .counts
            .get_mut(&payload.tag().category())
            .ok_or(Error::Incomplete)?;
        let sequence = *count as u64;
        *count += 1;
        self.timeline.events.push(TimelineEvent {
            time_ms,
            packet_id,
            sequence,
            payload,
        });
        Ok(())
    }

    fn at(&mut self, at: crate::RecordProvenance, payload: Payload) -> Result<(), Error> {
        self.push(at.time_ms, at.packet_id, payload)
    }

    pub(super) fn finish(mut self) -> PartialTimelineReport {
        self.timeline
            .events
            .sort_unstable_by_key(TimelineEvent::key);
        let mut refusals = self.refusals.unwrap_or_default();
        refusals.sort_unstable_by_key(|r| r.category);
        PartialTimelineReport {
            timeline: self.timeline,
            refusals,
        }
    }
}

pub(super) trait Collect {
    fn collect_into(self, out: &mut Output) -> Result<(), Error>;
}

macro_rules! direct {
    ($history:ty, $($field:ident => $tag:ident),+) => {
        impl Collect for $history {
            fn collect_into(self, out: &mut Output) -> Result<(), Error> {
                $(for row in self.$field {
                    out.push(row.time_ms, row.packet_id, Payload::$tag(row))?;
                })+
                Ok(())
            }
        }
    };
}

direct!(doors::History, events => Door);
direct!(pings::History, events => Ping);
direct!(zoom::History, events => Zoom);
direct!(ability_casts::History, events => AbilityCast);
direct!(interactables::History, events => Interactable);
direct!(spike_actions::SpikeActionsReport, events => SpikeAction);
direct!(statuses::StatusesReport, events => Status);
direct!(spotting::SpottingReport, snapshots => Snapshot, pulses => Pulse);
direct!(agent_mechanics::AgentMechanicsReport, events => AgentMechanic);

impl Collect for voice_cosmetics::VoiceCosmeticsReport {
    fn collect_into(self, out: &mut Output) -> Result<(), Error> {
        for row in self.voice_lines {
            out.push(row.time_ms, row.packet_id, Payload::Voice(Box::new(row)))?;
        }
        for row in self.notifications {
            out.push(row.time_ms, row.packet_id, Payload::Notification(row))?;
        }
        for row in self.cosmetics {
            out.push(row.time_ms, row.packet_id, Payload::Cosmetic(row))?;
        }
        Ok(())
    }
}

impl Collect for crosshair::History {
    fn collect_into(self, out: &mut Output) -> Result<(), Error> {
        for mut row in self.updates {
            row.subject = None;
            row.settings.profile_name = String::new();
            out.push(
                row.time_ms,
                row.packet_index,
                Payload::Crosshair(Box::new(row)),
            )?;
        }
        Ok(())
    }
}

impl Collect for footsteps::History {
    fn collect_into(self, out: &mut Output) -> Result<(), Error> {
        for mut row in self.events {
            row.subject = None;
            row.effect_container = None;
            out.push(
                row.time_ms,
                row.packet_index,
                Payload::Footstep(Box::new(row)),
            )?;
        }
        Ok(())
    }
}

impl Collect for vision_effects::History {
    fn collect_into(self, out: &mut Output) -> Result<(), Error> {
        macro_rules! emit {
            ($rows:expr, $tag:ident) => {
                for row in $rows {
                    out.push(row.at.time_ms, row.at.packet_id, Payload::$tag(row))?;
                }
            };
        }
        emit!(self.flashes.casts, FlashCast);
        emit!(self.flashes.path_samples, FlashPath);
        for row in self.flashes.explosions {
            out.push(
                row.at.time_ms,
                row.at.packet_id,
                Payload::FlashExplosion(Box::new(row)),
            )?;
        }
        emit!(self.flashes.hits, FlashHit);
        emit!(self.nearsights.casts, NearsightCast);
        emit!(self.nearsights.path_samples, NearsightPath);
        emit!(self.nearsights.activations, NearsightActivation);
        emit!(self.nearsights.hits, NearsightHit);
        emit!(self.nearsights.effect_ends, NearsightEnd);
        Ok(())
    }
}

impl Collect for firing::History {
    fn collect_into(self, out: &mut Output) -> Result<(), Error> {
        for shot in self.into_shots() {
            out.at(shot.position.source, Payload::Shot(Box::new(shot)))?;
        }
        Ok(())
    }
}

impl Collect for buy_requests::History {
    fn collect_into(self, out: &mut Output) -> Result<(), Error> {
        for row in self.events {
            out.at(row.position.source, Payload::BuyRequest(row))?;
        }
        Ok(())
    }
}

impl Collect for loot::History {
    fn collect_into(self, out: &mut Output) -> Result<(), Error> {
        for row in self.pickups {
            out.at(row.position.source, Payload::Pickup(Box::new(row)))?;
        }
        for row in self.drops {
            out.at(row.position.source, Payload::Drop(row))?;
        }
        for row in self.storage {
            out.at(row.position.source, Payload::Storage(row))?;
        }
        for row in self.spike.intervals {
            out.push(row.from_ms, row.packet_id, Payload::Custody(row))?;
        }
        Ok(())
    }
}

impl Collect for review::History {
    fn collect_into(self, out: &mut Output) -> Result<(), Error> {
        if let Some(combat) = out.selected(Category::Damage, self.combat)? {
            for hit in combat.scores.hits {
                out.at(hit.position.source, Payload::Damage(hit))?;
            }
            for fatal in combat.deaths {
                out.at(fatal.position.source, Payload::Fatal(Box::new(fatal)))?;
            }
        }
        if let Some(spike) = self.spike {
            for row in spike.writes {
                out.at(row.position.source, Payload::SpikeWrite(row))?;
            }
            for row in spike.calls {
                out.at(row.first.source, Payload::SpikeCall(row))?;
            }
            for row in spike.clocks {
                out.at(row.position.source, Payload::SpikeClock(row))?;
            }
            for row in spike.beeps {
                out.at(row.position.source, Payload::SpikeBeep(row))?;
            }
        }
        if let Some(economy) = out.selected(Category::Economy, self.economy)? {
            // Money is grouped by account in the source history.
            let mut writes: Vec<_> = economy.writes().copied().collect();
            writes.sort_unstable_by_key(|w| w.field_row_ordinal);
            for row in writes {
                out.at(row.source, Payload::Credit(row))?;
            }
            for purchase in economy.purchases() {
                out.at(purchase.source, Payload::Purchase(purchase.clone()))?;
            }
        }
        Ok(())
    }
}

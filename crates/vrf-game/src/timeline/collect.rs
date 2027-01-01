#![forbid(unsafe_code)]

//! Move completed histories into the collector. Every category uses its own
//! deterministic order before the global sort, even in a larger mask.
use super::{Category, Error, Payload, TimelineReport};
use crate::{
    ability_casts, agent_mechanics, buy_requests, crosshair, doors, firing, footsteps,
    interactables, loot, pings, review, spike_actions, spotting, statuses, vision_effects,
    voice_cosmetics, zoom,
};

pub(super) trait Collect {
    fn collect_into(self, out: &mut TimelineReport) -> Result<(), Error>;
}

macro_rules! direct {
    ($history:ty, $($field:ident => $tag:ident),+) => {
        impl Collect for $history {
            fn collect_into(self, out: &mut TimelineReport) -> Result<(), Error> {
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
    fn collect_into(self, out: &mut TimelineReport) -> Result<(), Error> {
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
    fn collect_into(self, out: &mut TimelineReport) -> Result<(), Error> {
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
    fn collect_into(self, out: &mut TimelineReport) -> Result<(), Error> {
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
    fn collect_into(self, out: &mut TimelineReport) -> Result<(), Error> {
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

impl TimelineReport {
    fn at(&mut self, at: crate::RecordProvenance, payload: Payload) -> Result<(), Error> {
        self.push(at.time_ms, at.packet_id, payload)
    }
}

impl Collect for firing::History {
    fn collect_into(self, out: &mut TimelineReport) -> Result<(), Error> {
        for shot in self.into_shots() {
            out.at(shot.position.source, Payload::Shot(Box::new(shot)))?;
        }
        Ok(())
    }
}

impl Collect for buy_requests::History {
    fn collect_into(self, out: &mut TimelineReport) -> Result<(), Error> {
        for row in self.events {
            out.at(row.position.source, Payload::BuyRequest(row))?;
        }
        Ok(())
    }
}

impl Collect for loot::History {
    fn collect_into(self, out: &mut TimelineReport) -> Result<(), Error> {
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
    fn collect_into(self, out: &mut TimelineReport) -> Result<(), Error> {
        if let Some(combat) = self.combat {
            let combat = combat.map_err(|e| Error::projection(Category::Damage, e))?;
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
        if let Some(economy) = self.economy {
            let economy = economy.map_err(|e| Error::projection(Category::Economy, e))?;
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

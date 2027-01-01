#![forbid(unsafe_code)]

//! Only primary observations participate. Summaries, paired transitions,
//! hold intervals and restore snapshots stay with the standalone readers.

use super::{Collect, Error, Output, Payload};
use crate::{
    interactions, loadout_state, melee, performance, physics_forces, random_state, recognition,
    regions, rules_tuning, saved_state, timeline::RuleObservation, world_clock,
};

impl Collect for regions::History {
    fn collect_into(self, out: &mut Output) -> Result<(), Error> {
        for row in self.observations {
            out.at(row.source, Payload::RegionObservation(row))?;
        }
        Ok(())
    }
}

impl Collect for melee::History {
    fn collect_into(self, out: &mut Output) -> Result<(), Error> {
        for row in self.impacts {
            out.at(row.source, Payload::MeleeImpact(Box::new(row)))?;
        }
        Ok(())
    }
}

impl Collect for performance::History {
    fn collect_into(self, out: &mut Output) -> Result<(), Error> {
        for row in self.observations {
            out.at(row.source, Payload::PerformanceReading(row))?;
        }
        Ok(())
    }
}

impl Collect for rules_tuning::History {
    fn collect_into(self, out: &mut Output) -> Result<(), Error> {
        for row in self.main {
            let observation = RuleObservation {
                position: row.position,
                field: row.field,
                value: row.value.map(Into::into),
            };
            out.at(row.position.source, Payload::RuleObservation(observation))?;
        }
        Ok(())
    }
}

macro_rules! positioned {
    ($history:ty, $field:ident => $tag:ident $(, $wrap:path)?) => {
        impl Collect for $history {
            fn collect_into(self, out: &mut Output) -> Result<(), Error> {
                for row in self.$field {
                    let source = row.position.source;
                    $(let row = $wrap(row);)?
                    out.at(source, Payload::$tag(row))?;
                }
                Ok(())
            }
        }
    };
}

positioned!(saved_state::History, main => SavedStateObservation);
positioned!(world_clock::History, events => WorldClockEvent);
positioned!(interactions::History, events => InteractionEvent);
positioned!(physics_forces::History, events => PhysicsForceEvent);
positioned!(recognition::History, observations => RecognitionObservation);
positioned!(loadout_state::History, writes => LoadoutWrite, Box::new);
positioned!(random_state::History, writes => RandomStateChange);

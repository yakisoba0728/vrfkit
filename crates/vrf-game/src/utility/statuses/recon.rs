#![forbid(unsafe_code)]

//! Team recon replicates a sparse list on the game state. Track membership
//! by target, since removing one entry can shift all remaining indices.

use super::{
    Error, StatusCategory, StatusPhase,
    timeline::{Pending, Window},
};
use crate::RecordProvenance;
use vrf_decode::{Observation, Route, Routes, Value};
use vrf_records::{FieldRecord, FxHashMap};

pub(super) const ROUTES: Routes = Routes::only(&[
    Route::DebuffRevealedActors,
    Route::DebuffRevealedCharacters,
    Route::LastRevealSource,
]);

#[derive(Default)]
pub(super) struct Lists(FxHashMap<(u32, u32), Vec<Option<u32>>>);

impl Lists {
    pub fn observe(
        &mut self,
        row: &FieldRecord,
        ordinal: u64,
        observation: &Observation,
        out: &mut Vec<Pending>,
    ) -> Result<(), Error> {
        let at = RecordProvenance::of(row);
        let Some(component) = at.object_net_guid else {
            return observation
                .value
                .is_err()
                .then_some(())
                .ok_or(Error::Incomplete);
        };
        let key = (at.actor_net_guid, component);
        let pending = |label| {
            let mut p = Pending::new(ordinal, at, StatusCategory::Reveal, label);
            p.event.source_class = Some("/Script/ShooterGame.TeamReconInfoComponent".into());
            p
        };
        let delta = match (&observation.value, observation.route) {
            (Ok(Value::LastRevealSource(id)), Route::LastRevealSource) => {
                let mut p = pending(if *id == 0 {
                    "reveal_source_clear"
                } else {
                    "last_reveal_source"
                });
                p.event.source_actor_guid = Some(*id).filter(|&id| id != 0);
                out.push(p);
                return Ok(());
            }
            (
                Ok(Value::Revealed(delta)),
                Route::DebuffRevealedCharacters | Route::DebuffRevealedActors,
            ) => delta,
            (Err(_), route) => {
                if route != Route::LastRevealSource {
                    self.0.remove(&key);
                }
                return Ok(());
            }
            _ => return Err(Error::Incomplete),
        };
        let previous = self.0.entry(key).or_default();
        let mut next = previous.clone();
        delta.apply(&mut next);
        // A partial initial list or a gap can leave unknown prefix slots.
        // Never invent a target for them or continue an ambiguous list.
        if next
            .iter()
            .enumerate()
            .any(|(i, id)| id.is_some() && next[..i].contains(id))
        {
            previous.clear();
            return Ok(());
        }
        let mut record = |target, phase| {
            let mut p = pending("team_reveal");
            p.event.target_actor_guid = Some(target);
            p.phase(Window::TeamReveal(key.0, component, target), phase);
            out.push(p);
        };
        for &target in previous.iter().flatten() {
            if !next.contains(&Some(target)) {
                record(target, StatusPhase::End);
            }
        }
        for write in delta.writes() {
            let target = write.actor_net_guid;
            let phase = if previous.contains(&Some(target)) {
                StatusPhase::Update
            } else {
                StatusPhase::Start
            };
            record(target, phase);
        }
        *previous = next;
        Ok(())
    }
}

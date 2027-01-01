#![forbid(unsafe_code)]

use super::{
    DefuseAttempt, DefuseOutcome, PlantAttempt, PlantOutcome, SpikeActionEvent,
    SpikeActionKind as Kind, SpikeActionsReport,
};
use crate::{PlayedRound, RoundTable};

impl SpikeActionEvent {
    fn attribute(&mut self, round: Option<&PlayedRound>) {
        self.round_number = round.and_then(PlayedRound::round_number);
        if matches!(
            self.kind,
            Kind::DefuseStart
                | Kind::DefuseStop
                | Kind::DefuseCheckpointReached
                | Kind::DefuserKilled
                | Kind::Defused
                | Kind::Exploded
        ) {
            if let Some(round) = round {
                self.location = round.spike.location;
                if let Some((site, _)) = round.spike.site {
                    self.site.get_or_insert_with(|| format!("{site:?}"));
                }
            }
        }
    }

    fn compatible(&self, start_ms: u32, actor: Option<u32>) -> bool {
        self.time_ms >= start_ms && self.actor_net_guid.zip(actor).is_none_or(|(a, b)| a == b)
    }

    fn inherit(&mut self, actor: Option<u32>, player: Option<u32>) {
        if self.actor_net_guid.is_none() {
            self.actor_net_guid = actor;
            self.player_subject = player;
        }
    }
}

impl PlantAttempt {
    fn start(e: &SpikeActionEvent) -> Self {
        Self {
            round_number: e.round_number,
            start_ms: e.time_ms,
            end_ms: None,
            duration_ms: None,
            outcome: PlantOutcome::Incomplete,
            actor_net_guid: e.actor_net_guid,
            player_subject: e.player_subject,
            site: e.site.clone(),
            location: None,
            is_fake: false,
            was_killed_mid_action: false,
        }
    }
    fn finish(&mut self, e: &mut SpikeActionEvent) {
        if !e.compatible(self.start_ms, self.actor_net_guid)
            || e.site
                .as_ref()
                .zip(self.site.as_ref())
                .is_some_and(|(a, b)| a != b)
        {
            return;
        }
        // A killed planter also emits a cancel, sometimes in another packet.
        // Keep both events, but only a death can replace a same-frame fake.
        if let Some(end) = self.end_ms {
            if end != e.time_ms {
                return;
            }
            if e.kind == Kind::PlantCancel {
                e.inherit(self.actor_net_guid, self.player_subject);
            }
            if !self.is_fake || e.kind != Kind::PlanterKilled {
                return;
            }
        }
        e.inherit(self.actor_net_guid, self.player_subject);
        if e.site.is_none() {
            e.site.clone_from(&self.site);
        }
        self.end_ms = Some(e.time_ms);
        self.duration_ms = Some(e.time_ms - self.start_ms);
        self.location = e.location;
        self.outcome = match e.kind {
            Kind::Planted => PlantOutcome::Completed,
            Kind::PlantCancel => PlantOutcome::CancelledFake,
            Kind::PlanterKilled => PlantOutcome::PlanterKilled,
            _ => unreachable!(),
        };
        self.is_fake = self.outcome == PlantOutcome::CancelledFake;
        self.was_killed_mid_action = self.outcome == PlantOutcome::PlanterKilled;
    }
}

impl DefuseAttempt {
    fn start(e: &SpikeActionEvent) -> Self {
        Self {
            round_number: e.round_number,
            start_ms: e.time_ms,
            end_ms: None,
            duration_ms: None,
            outcome: DefuseOutcome::Incomplete,
            actor_net_guid: e.actor_net_guid,
            player_subject: e.player_subject,
            site: e.site.clone(),
            location: e.location,
            is_fake: false,
            was_killed_mid_action: false,
            reached_half_defuse: false,
            half_defuse_ms: None,
        }
    }
    fn observe(&mut self, e: &mut SpikeActionEvent) {
        if !e.compatible(self.start_ms, self.actor_net_guid) {
            return;
        }
        // The server also stops the interaction on completion, death and
        // detonation. A trailing stop is evidence for the same actor.
        if let Some(end) = self.end_ms {
            if end != e.time_ms {
                return;
            }
            if e.kind == Kind::DefuseStop {
                e.inherit(self.actor_net_guid, self.player_subject);
            }
            if !self.is_fake
                || !matches!(e.kind, Kind::DefuserKilled | Kind::Defused | Kind::Exploded)
            {
                return;
            }
        }
        if e.kind != Kind::Exploded {
            e.inherit(self.actor_net_guid, self.player_subject);
        }
        self.outcome = match e.kind {
            Kind::DefuseCheckpointReached => {
                self.half_defuse_ms.get_or_insert(e.time_ms);
                self.reached_half_defuse = true;
                return;
            }
            Kind::Exploded => DefuseOutcome::Incomplete,
            Kind::Defused => DefuseOutcome::Completed,
            Kind::DefuseStop => DefuseOutcome::StoppedFake,
            Kind::DefuserKilled => DefuseOutcome::DefuserKilled,
            _ => unreachable!(),
        };
        self.end_ms = Some(e.time_ms);
        self.duration_ms = Some(e.time_ms - self.start_ms);
        self.is_fake = self.outcome == DefuseOutcome::StoppedFake;
        self.was_killed_mid_action = self.outcome == DefuseOutcome::DefuserKilled;
    }
}

pub(super) fn pair(events: Vec<SpikeActionEvent>, rounds: &RoundTable) -> SpikeActionsReport {
    let mut report = SpikeActionsReport {
        events,
        ..Default::default()
    };
    let mut plant: Option<usize> = None;
    let mut defuse: Option<usize> = None;
    let mut window = None;
    for e in &mut report.events {
        let round = rounds.at(e.time_ms);
        let current = round.map(|r| r.round_ordinal);
        if current != window {
            plant = None;
            defuse = None;
            window = current;
        }
        e.attribute(round);
        match e.kind {
            Kind::PlantStart => {
                plant = Some(report.plant_attempts.len());
                report.plant_attempts.push(PlantAttempt::start(e));
            }
            Kind::PlantCancel | Kind::PlanterKilled | Kind::Planted => {
                report.planter_kills += usize::from(e.kind == Kind::PlanterKilled);
                if let Some(i) = plant {
                    report.plant_attempts[i].finish(e);
                }
            }
            Kind::DefuseStart => {
                defuse = Some(report.defuse_attempts.len());
                report.defuse_attempts.push(DefuseAttempt::start(e));
            }
            Kind::DefuseStop
            | Kind::DefuseCheckpointReached
            | Kind::DefuserKilled
            | Kind::Defused
            | Kind::Exploded => {
                report.defuser_kills += usize::from(e.kind == Kind::DefuserKilled);
                report.half_defuses += usize::from(e.kind == Kind::DefuseCheckpointReached);
                if let Some(i) = defuse {
                    report.defuse_attempts[i].observe(e);
                }
            }
            Kind::Dropped => {
                report.drops += 1;
            }
        }
    }
    report.fake_plants = report.plant_attempts.iter().filter(|a| a.is_fake).count();
    report.fake_defuses = report.defuse_attempts.iter().filter(|a| a.is_fake).count();
    report
}

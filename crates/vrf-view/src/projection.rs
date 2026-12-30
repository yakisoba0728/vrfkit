#![forbid(unsafe_code)]

//! Match and life evidence determines identity and movement boundaries.
//! Builders that still need the registry after that point are held separately.

use crate::{
    Bundle, Options, ViewError,
    actors::{Classes, Players},
    equipment::Equipment,
    model::{Activity, Player, Timeline},
    motion::{Motion, Sampling, Track},
    objective::Interaction,
};
use vrf_engine::{
    ReadOptions, RecordSink, ReplayEvent, ReplayRecords, ReplaySummary, ReplayVisitor, Route,
};
use vrf_game::{
    GameplayKind, MatchBuilder, MatchError, MatchSummary, abilities, blinds, economy, firing,
    lives, native_event_with_activity, scores, ultimates,
};

/// Collect one main stream. Supply [Self::requirements] to the reader.
/// A failed visitor or a failed read must never be finalized.
#[derive(Default)]
pub struct Builder {
    options: Options,
    evidence: Evidence,
    motion: Motion,
}

impl Builder {
    pub fn new(options: Options) -> Self {
        Self {
            options,
            ..Self::default()
        }
    }

    pub fn requirements(&self) -> ReadOptions {
        self.options.requirements()
    }
}

impl ReplayVisitor for Builder {
    type Error = ViewError;

    fn visit(&mut self, event: ReplayEvent<'_>) -> Result<(), ViewError> {
        self.evidence.observe(&event)?;
        if let ReplayEvent::Records(rows) = event {
            self.motion.record(rows.movement);
        }
        Ok(())
    }
}

impl RecordSink for Builder {
    type Output = Bundle;

    fn finish(self, summary: &ReplaySummary) -> Result<Bundle, ViewError> {
        let (mut view, builders) = self.evidence.resolve(summary)?;
        let rate = self.options.sample_hz();
        let tracks = self.motion.project(view.sampling(rate, None)?)?;
        let (timeline, players) =
            view.render(&tracks, summary, |view| builders.finish(view, summary))?;
        Ok(timeline.bundle(players, tracks, summary, rate))
    }
}

#[derive(Default)]
pub(crate) struct Evidence {
    game: MatchBuilder,
    scores: scores::Builder,
    lives: lives::Builder,
    layers: Layers,
    equipment: Equipment,
    classes: Classes,
    pub actions: Vec<Interaction>,
    pub timeline: Timeline,
    last: u32,
    fields: u64,
}

pub(crate) struct Layers {
    money: economy::Builder,
    ults: ultimates::Builder,
    casts: abilities::Builder,
    blinds: blinds::Builder,
    shots: firing::Builder,
}

impl Default for Layers {
    fn default() -> Self {
        Self {
            money: economy::Builder::without_roster(),
            ults: ultimates::Builder::default(),
            casts: abilities::Builder::default(),
            blinds: blinds::Builder::default(),
            shots: firing::Builder::recording_refusals(),
        }
    }
}

impl Evidence {
    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), ViewError> {
        // Callback order is part of the contract when a packet would be
        // refused by several independent builders.
        self.game.observe(event)?;
        self.layers.money.observe(event)?;
        self.scores.observe(event)?;
        self.layers.ults.observe(event)?;
        self.layers.casts.observe(event)?;
        self.layers.blinds.observe(event)?;
        self.layers.shots.observe(event)?;
        self.lives.observe(event)?;
        match event {
            ReplayEvent::Records(rows) => self.packet(*rows),
            ReplayEvent::ContainerEvent(chunk) => {
                self.last = self.last.max(chunk.time1);
                if chunk.group == "switchTeams"
                    && matches!(
                        native_event_with_activity(chunk)
                            .map_err(MatchError::from)?
                            .map(|e| e.kind),
                        Some(GameplayKind::SwitchTeams { .. })
                    )
                {
                    self.timeline.emit(chunk.time1, 0, None, Activity::Switch);
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn packet(&mut self, rows: ReplayRecords<'_>) {
        self.classes.observe(rows.actors);
        for call in rows.wire_values.unwrap_or_default() {
            if call.route == Route::Resurrect && call.value.is_err() {
                if let Some(row) = rows.fields.get(call.fields.start) {
                    self.timeline.uncertain.push(row.time_ms);
                }
            }
        }
        for (index, row) in rows.fields.iter().enumerate() {
            self.last = self.last.max(row.time_ms);
            let order = self.fields + index as u64;
            self.equipment.field(rows.schema, row, order, &self.classes);
            self.timeline
                .objective_field(rows.schema, row, order, &mut self.actions);
        }
        let end = self.fields + rows.fields.len() as u64;
        self.equipment
            .end_packet(rows, self.fields, end, &self.classes);
        self.fields = end;
    }

    pub fn resolve(self, replay: &ReplaySummary) -> Result<(View, Layers), ViewError> {
        let game = self.game.finish(replay)?;
        let scores = self.scores.finish(replay, scores::Origin::FirstWrite)?;
        let mut timeline = self.timeline;
        let players = Players::resolve(
            &game.roster,
            &scores,
            &self.classes,
            &mut timeline.diagnostics,
        )?;
        let lives = self.lives.finish(replay)?;
        timeline.revivals(&players, &lives);
        let view = View {
            game,
            scores,
            lives,
            players,
            timeline,
            classes: self.classes,
            actions: self.actions,
            equipment: self.equipment,
            last: self.last,
        };
        Ok((view, self.layers))
    }
}

pub(crate) struct Histories {
    money: economy::History,
    ults: ultimates::History,
    casts: Option<abilities::History>,
    blinds: blinds::History,
    shots: firing::History,
}

impl Layers {
    pub fn finish(self, view: &View, replay: &ReplaySummary) -> Result<Histories, ViewError> {
        let money = self.money.finish_with_roster(replay, &view.game.roster)?;
        let ults = self.ults.finish(replay, ultimates::Origin::FirstWrite)?;
        let casts = if view.game.rounds.starts.is_empty() {
            None
        } else {
            Some(self.casts.finish(replay)?)
        };
        let blinds = self.blinds.finish(replay)?;
        let shots = self.shots.finish(replay)?;
        Ok(Histories {
            money,
            ults,
            casts,
            blinds,
            shots,
        })
    }
}

pub(crate) struct View {
    pub players: Players,
    pub game: MatchSummary,
    pub classes: Classes,
    lives: lives::History,
    pub timeline: Timeline,
    scores: scores::History,
    equipment: Equipment,
    actions: Vec<Interaction>,
    last: u32,
}

impl View {
    pub fn boundaries(&self) -> impl Iterator<Item = u32> + '_ {
        let table = &self.game.rounds;
        table
            .transitions
            .iter()
            .map(|s| s.time_ms)
            .chain(table.starts.iter().map(|s| s.time_ms))
            .chain(self.game.ledger.deaths.iter().map(|d| d.time_ms))
            .chain(self.lives.calls().iter().map(|c| c.position.source.time_ms))
    }

    pub fn sampling(
        &mut self,
        hz: u16,
        limits: Option<(usize, usize)>,
    ) -> Result<Sampling<'_>, ViewError> {
        // All distinct milliseconds survive both modes. Reset times still
        // determine cuts and gaps independently of the sampling grid.
        let boundaries = if matches!(hz, 0 | 1000) {
            Vec::new()
        } else {
            self.boundaries().collect()
        };
        let lives = std::mem::take(&mut self.lives);
        Sampling::new(
            &self.players,
            &self.classes,
            boundaries,
            lives.calls(),
            hz,
            &mut self.timeline.diagnostics,
            limits,
        )
    }

    // Browser pass A needs to finish its builders before dropping the
    // registry. Demand that result only after checking motion and rounds.
    pub fn render(
        mut self,
        tracks: &[Track],
        replay: &ReplaySummary,
        finish: impl FnOnce(&View) -> Result<Histories, ViewError>,
    ) -> Result<(Timeline, Vec<Player>), ViewError> {
        let first = tracks
            .iter()
            .map(Track::first)
            .min()
            .ok_or(ViewError::Movement)?;
        let last = tracks
            .iter()
            .map(Track::last)
            .max()
            .unwrap_or(first)
            .max(self.last);
        let end = end_time(replay, last);
        self.timeline
            .rounds(&self.game.rounds, &self.players, first, end)?;
        let histories = finish(&self)?;
        let mut out = self.timeline;
        let players = &self.players;
        out.counters(players, &self.scores, &histories.money, &histories.ults);
        drop((histories.money, histories.ults));
        out.combat(players, &self.classes, &self.scores, &self.game.ledger);
        drop(self.scores);
        if let Some(casts) = histories.casts {
            out.casts(players, &casts, &self.game.rounds);
        } else {
            out.note("missingCastClock");
        }
        out.blinds(players, &histories.blinds);
        drop(histories.blinds);
        out.shots(players, &histories.shots);
        drop(histories.shots);
        out.objective(players, &self.game.custody, self.actions);
        self.equipment.finish(
            players,
            &self.classes,
            &self.game.rounds.transitions,
            &mut out,
        );
        Ok((out, self.players.rows))
    }
}

fn end_time(replay: &ReplaySummary, last: u32) -> u64 {
    let observed = replay
        .frame_times
        .map_or(last, |range| range.max_ms.max(last));
    let duration = u64::try_from(replay.metadata.info.length_in_ms).unwrap_or(0);
    duration.max(1 + u64::from(observed))
}

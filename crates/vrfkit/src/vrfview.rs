//! Direct redacted [vrfview](https://github.com/yakisoba0728/vrfview) v1 JSON.
//!
//! One reader pass collects main-stream observations. Roster conflicts are
//! resolved before movement sampling or event attribution. Memory scales
//! with the input movement rows and gameplay histories. A bundle carries
//! no account, actor or session identifiers. Play patterns can still be
//! recognizable. The separate [`ReplaySummary`] retains the original replay
//! metadata and registry. Keep it private.
//!
//! ```no_run
//! use vrfkit::vrfview::Options;
//! let (bundle, _) = Options::default().read_path("match.vrf")?;
//! bundle.write_json(std::io::stdout().lock())?;
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

#[cfg(feature = "vrfview-browser")]
pub mod browser;
mod combat;
mod gear;
mod model;
mod motion;
#[cfg(test)]
mod tests;
mod timeline;
mod vitals;

use crate::{
    ReadError, ReadOptions, ReplayEvent, ReplayReader, ReplayRecords, ReplaySummary,
    gameplay::{
        self, BodyClaim, MatchBuilder, Roster, Team, abilities, blinds, economy, firing, lives,
        scores, ultimates,
    },
    wire::Route,
};
use gear::{Classes, Gear};
pub use model::Bundle;
use model::{Event, Player, Timeline};
use motion::Movement;
use std::{collections::BTreeMap, path::Path};

type Counters = BTreeMap<&'static str, u64>;

fn count(c: &mut Counters, key: &'static str, n: u64) {
    *c.entry(key).or_default() += n;
}

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("sample rate must be in 0..=1000")]
    Rate,
    #[error("no players with verified roster identities")]
    Roster,
    #[error("no finite movement for unambiguous player bodies")]
    Movement,
    #[error("ambiguous or reversed round boundaries")]
    Rounds,
    #[error(transparent)]
    Match(#[from] gameplay::MatchError),
    #[error(transparent)]
    Abilities(#[from] abilities::Error),
    #[error(transparent)]
    Blinds(#[from] blinds::Error),
    #[error(transparent)]
    Credits(#[from] economy::Error),
    #[error(transparent)]
    Firing(#[from] firing::Error),
    #[error(transparent)]
    Lives(#[from] lives::Error),
    #[error(transparent)]
    Scores(#[from] scores::Error),
    #[error(transparent)]
    Ultimates(#[from] ultimates::Error),
}

/// Default sampling keeps the first observation per 12 Hz bin and the last
/// sample. Jumps, gaps, body changes and lifecycle boundaries retain both neighbors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Options {
    hz: u16,
}

impl Default for Options {
    fn default() -> Self {
        Self { hz: 12 }
    }
}

impl Options {
    /// Use zero for every distinct timestamp, or an integer rate through 1000 Hz.
    pub fn with_sample_hz(mut self, hz: u16) -> Result<Self, Error> {
        if hz > 1000 {
            return Err(Error::Rate);
        }
        self.hz = hz;
        Ok(self)
    }

    #[must_use]
    pub const fn sample_hz(self) -> u16 {
        self.hz
    }

    /// Build a bundle from an in-memory replay.
    pub fn read(self, data: &[u8]) -> Result<(Bundle, ReplaySummary), ReadError<Error>> {
        let mut source = Source::new();
        let r = ReplayReader.read_with_options(data, read_options(), |e| source.observe(&e))?;
        self.finish(source, r)
    }

    /// Read one file without writing intermediate tables or reading checkpoints.
    pub fn read_path(
        self,
        path: impl AsRef<Path>,
    ) -> Result<(Bundle, ReplaySummary), ReadError<Error>> {
        let mut source = Source::new();
        let r =
            ReplayReader.read_path_with_options(path, read_options(), |e| source.observe(&e))?;
        self.finish(source, r)
    }

    fn finish(
        self,
        source: Source,
        replay: ReplaySummary,
    ) -> Result<(Bundle, ReplaySummary), ReadError<Error>> {
        let bundle = source
            .finish(&replay, self.hz)
            .map_err(ReadError::Consumer)?;
        Ok((bundle, replay))
    }
}

fn read_options() -> ReadOptions {
    ReadOptions::default()
        .with_wire_routes(abilities::Builder::WIRE_ROUTES)
        .with_additional_wire_routes(scores::Builder::WIRE_ROUTES)
        .with_additional_wire_routes(blinds::Builder::WIRE_ROUTES)
        .with_additional_wire_routes(firing::Builder::WIRE_ROUTES)
        .with_additional_wire_routes(lives::Builder::WIRE_ROUTES)
        .with_additional_wire_routes(&[
            Route::RoundResults,
            Route::ArmorClearOwner,
            Route::ArmorSetOwner,
            Route::ArmorSetLife,
        ])
}

#[derive(Default)]
struct Players {
    states: BTreeMap<u32, u32>,
    bodies: BTreeMap<u32, u32>,
    rows: Vec<Player>,
}

impl Players {
    fn new(
        roster: &Roster,
        scores: &scores::History,
        classes: &Classes,
        diag: &mut Counters,
    ) -> Result<Self, Error> {
        let mut out = Self::default();
        count(diag, "ambiguousPawns", roster.conflicts().count() as u64);
        for p in roster.players() {
            let id = out.rows.len() as u32 + 1;
            let state = p.player_state_net_guid;
            out.states.insert(state, id);
            let mut agents = std::collections::BTreeSet::new();
            for &body in &p.character_net_guids {
                if matches!(
                    roster.body(body),
                    BodyClaim::Earlier(_) | BodyClaim::LastNonzero(_)
                ) {
                    out.bodies.insert(body, id);
                    agents.extend(classes.agent(body));
                }
            }
            let agent = if agents.len() == 1 {
                agents.first().map(|a| a.codename())
            } else {
                count(diag, "unknownAgent", 1);
                None
            };
            let code = scores.sides.get(&state).map(|s| s.team);
            let team = match (p.team(), code) {
                (Some(a), Some(b)) if a != b => {
                    count(diag, "conflictingTeam", 1);
                    None
                }
                (None, _) if !p.team_reports.is_empty() => {
                    count(diag, "conflictingTeam", 1);
                    None
                }
                (report, code) => report.or(code).map(Team::as_str),
            };
            out.rows.push(Player {
                id,
                label: format!("Player {id}"),
                agent,
                team,
            });
        }
        if out.rows.is_empty() {
            return Err(Error::Roster);
        }
        Ok(out)
    }

    fn state(&self, id: u32) -> Option<u32> {
        self.states.get(&id).copied()
    }
    fn body(&self, id: u32) -> Option<u32> {
        self.bodies.get(&id).copied()
    }
    fn bound(&self, b: gameplay::health::Body) -> Option<u32> {
        self.state(b.player_state_net_guid)
            .filter(|&p| self.body(b.character_net_guid) == Some(p))
    }
}

fn end_exclusive(replay: &ReplaySummary, last: u32) -> u64 {
    let duration = u64::try_from(replay.metadata.info.length_in_ms).unwrap_or_default();
    let observed = replay
        .frame_times
        .map_or(last, |frames| last.max(frames.max_ms));
    duration.max(u64::from(observed) + 1)
}

#[derive(Default)]
struct Source {
    game: MatchBuilder,
    economy: economy::Builder,
    scores: scores::Builder,
    ultimates: ultimates::Builder,
    abilities: abilities::Builder,
    blinds: blinds::Builder,
    firing: firing::Builder,
    lives: lives::Builder,
    movement: Movement,
    classes: Classes,
    gear: Gear,
    actions: Vec<timeline::Action>,
    timeline: Timeline,
    last_time: u32,
    fields: u64,
}

impl Source {
    fn new() -> Self {
        Self {
            economy: economy::Builder::without_roster(),
            firing: firing::Builder::recording_refusals(),
            ..Self::default()
        }
    }

    fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        self.observe_evidence(event)?;
        if let ReplayEvent::Records(batch) = event {
            self.movement
                .observe(batch.movement, &mut self.timeline.diagnostics);
        }
        Ok(())
    }

    fn observe_evidence(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        self.game.observe(event)?;
        self.economy.observe(event)?;
        self.scores.observe(event)?;
        self.ultimates.observe(event)?;
        self.abilities.observe(event)?;
        self.blinds.observe(event)?;
        self.firing.observe(event)?;
        self.lives.observe(event)?;
        match event {
            ReplayEvent::ContainerEvent(chunk) => {
                self.last_time = self.last_time.max(chunk.time1);
                if chunk.group == "switchTeams"
                    && matches!(
                        gameplay::native_event_with_activity(chunk)
                            .map_err(gameplay::MatchError::from)?
                            .map(|e| e.kind),
                        Some(gameplay::GameplayKind::SwitchTeams { .. })
                    )
                {
                    self.timeline.events.push(Event {
                        t: chunk.time1,
                        kind: "switch",
                        ..Default::default()
                    });
                }
            }
            ReplayEvent::Records(batch) => self.records(*batch),
            _ => (),
        }
        Ok(())
    }

    fn records(&mut self, batch: ReplayRecords<'_>) {
        self.classes.observe(batch.actors);
        for o in batch.wire_values.unwrap_or_default() {
            if o.route == Route::Resurrect && o.value.is_err() {
                if let Some(row) = batch.fields.get(o.fields.start) {
                    self.timeline.uncertain_lives.push(row.time_ms);
                }
            }
        }
        for (i, row) in batch.fields.iter().enumerate() {
            self.last_time = self.last_time.max(row.time_ms);
            let ordinal = self.fields + i as u64;
            self.gear.observe(batch.schema, row, ordinal, &self.classes);
            self.timeline
                .observe(batch.schema, row, ordinal, &mut self.actions);
        }
        self.gear.close_items(
            batch.actors,
            self.fields + batch.fields.len() as u64,
            &self.classes,
        );
        self.gear.vitals.observe(batch, self.fields);
        self.fields += batch.fields.len() as u64;
    }

    fn finish(self, r: &ReplaySummary, hz: u16) -> Result<Bundle, Error> {
        let Prepared {
            mut view,
            movement,
            lives,
            builders,
        } = self.prepare(r)?;
        let tracks = movement.tracks(
            &view.players,
            &view.classes,
            hz,
            &view.boundaries(&lives),
            lives.calls(),
            &mut view.out.diagnostics,
        );
        let has_rounds = !view.game.rounds.starts.is_empty();
        let (out, players) = view.render(&tracks, r, || builders.finish(r, has_rounds))?;
        Ok(out.finish(players, tracks, r, hz))
    }

    fn prepare(self, r: &ReplaySummary) -> Result<Prepared, Error> {
        let game = self.game.finish(r)?;
        let scores = self.scores.finish(r, scores::Origin::FirstWrite)?;
        let mut out = self.timeline;
        let players = Players::new(&game.roster, &scores, &self.classes, &mut out.diagnostics)?;
        let lives = self.lives.finish(r)?;
        out.lives(&players, &lives);

        let roster = game.roster.clone();

        Ok(Prepared {
            movement: self.movement,
            lives,
            builders: Builders {
                roster,
                economy: self.economy,
                ultimates: self.ultimates,
                abilities: self.abilities,
                blinds: self.blinds,
                firing: self.firing,
            },
            view: Projection {
                game,
                scores,
                players,
                out,
                classes: self.classes,
                gear: self.gear,
                actions: self.actions,
                last_time: self.last_time,
            },
        })
    }
}

// Identity and life evidence precede movement. The remaining histories can
// finish while A still has the registry, but their errors must stay behind
// movement and round validation, just as on the native single-pass path.
struct Prepared {
    movement: Movement,
    lives: lives::History,
    builders: Builders,
    view: Projection,
}

struct Builders {
    roster: Roster,
    economy: economy::Builder,
    ultimates: ultimates::Builder,
    abilities: abilities::Builder,
    blinds: blinds::Builder,
    firing: firing::Builder,
}

struct Histories {
    economy: economy::History,
    ultimates: ultimates::History,
    abilities: Option<abilities::History>,
    blinds: blinds::History,
    firing: firing::History,
}

impl Builders {
    fn finish(self, r: &ReplaySummary, has_rounds: bool) -> Result<Histories, Error> {
        Ok(Histories {
            economy: self.economy.finish_with_roster(r, &self.roster)?,
            ultimates: self.ultimates.finish(r, ultimates::Origin::FirstWrite)?,
            abilities: has_rounds.then(|| self.abilities.finish(r)).transpose()?,
            blinds: self.blinds.finish(r)?,
            firing: self.firing.finish(r)?,
        })
    }
}

struct Projection {
    game: gameplay::MatchSummary,
    scores: scores::History,
    players: Players,
    out: Timeline,
    classes: Classes,
    gear: Gear,
    actions: Vec<timeline::Action>,
    last_time: u32,
}

impl Projection {
    fn boundary_count(&self, lives: &lives::History) -> usize {
        self.game.rounds.transitions.len()
            + self.game.rounds.starts.len()
            + self.game.ledger.deaths.len()
            + lives.calls().len()
    }

    fn boundaries(&self, lives: &lives::History) -> Vec<u32> {
        let mut boundaries = Vec::with_capacity(self.boundary_count(lives));
        let game = &self.game;
        boundaries.extend(
            game.rounds
                .transitions
                .iter()
                .map(|v| v.time_ms)
                .chain(game.rounds.starts.iter().map(|v| v.time_ms))
                .chain(game.ledger.deaths.iter().map(|v| v.time_ms))
                .chain(lives.calls().iter().map(|c| c.position.source.time_ms)),
        );
        boundaries
    }

    fn render(
        self,
        tracks: &[motion::Track],
        r: &ReplaySummary,
        histories: impl FnOnce() -> Result<Histories, Error>,
    ) -> Result<(Timeline, Vec<Player>), Error> {
        let Self {
            game,
            scores,
            players,
            mut out,
            classes,
            gear,
            actions,
            last_time,
        } = self;
        let Some(first) = tracks.iter().map(motion::Track::first).min() else {
            return Err(Error::Movement);
        };
        let last = last_time.max(tracks.iter().map(motion::Track::last).max().unwrap_or(0));
        out.rounds(&game.rounds, first, end_exclusive(r, last), &players)?;
        let histories = histories()?;
        out.counters(&players, &scores, &histories.economy, &histories.ultimates);
        drop((histories.economy, histories.ultimates));
        out.combat(&players, &classes, &scores, &game.ledger);
        drop(scores);
        if let Some(abilities) = histories.abilities {
            out.casts(&players, &abilities, &game.rounds);
        } else {
            count(&mut out.diagnostics, "missingCastClock", 1);
        }
        out.blinds(&players, &histories.blinds);
        drop(histories.blinds);
        out.firing(&players, &histories.firing);
        drop(histories.firing);
        out.objective(&players, &game.custody, actions);
        gear.finish(&players, &classes, &game.rounds.transitions, &mut out);
        Ok((out, players.rows))
    }
}

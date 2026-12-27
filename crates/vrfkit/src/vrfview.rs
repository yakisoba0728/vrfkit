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

mod combat;
mod gear;
mod model;
mod motion;
#[cfg(test)]
mod tests;
mod timeline;

use crate::{
    ReadError, ReadOptions, ReplayEvent, ReplayReader, ReplayRecords, ReplaySummary,
    gameplay::{
        self, BodyClaim, MatchBuilder, Roster, Team, abilities, blinds, economy, firing, lives,
        scores, ultimates,
    },
    wire::{Value, health::Update},
};
use gear::{Classes, Gear};
pub use model::Bundle;
use model::{Change, Event, Player, Timeline};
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
        let mut source = Source::default();
        let r = ReplayReader.read_with_options(data, read_options(), |e| source.observe(&e))?;
        self.finish(source, r)
    }

    /// Read one file without writing intermediate tables or reading checkpoints.
    pub fn read_path(
        self,
        path: impl AsRef<Path>,
    ) -> Result<(Bundle, ReplaySummary), ReadError<Error>> {
        let mut source = Source::default();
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
        .with_additional_wire_routes(&[crate::wire::Route::RoundResults])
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
    life: Vec<Balance>,
    actions: Vec<timeline::Action>,
    timeline: Timeline,
    last_time: u32,
    fields: u64,
}

struct Balance {
    t: u32,
    ordinal: u64,
    body: u32,
    armor: Option<u32>,
    value: f32,
}

impl Source {
    fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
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
        self.movement
            .observe(batch.movement, &mut self.timeline.diagnostics);
        for (i, row) in batch.fields.iter().enumerate() {
            self.last_time = self.last_time.max(row.time_ms);
            let ordinal = self.fields + i as u64;
            self.gear.observe(batch.schema, row, ordinal);
            self.timeline
                .observe(batch.schema, row, ordinal, &mut self.actions);
        }
        for w in batch.wire_values.unwrap_or_default() {
            let Ok(Value::Health(call)) = &w.value else {
                continue;
            };
            let row = &batch.fields[w.fields.start];
            let changes: &[_] = match &call.update {
                Update::Damage(d) => d.life_changes.as_deref().unwrap_or_default(),
                Update::Heal(h) => std::slice::from_ref(&h.change),
                Update::OverhealDecay(h) => std::slice::from_ref(&h.change),
                Update::SectionLifeChange(h) => &h.changes,
            };
            for ch in changes {
                let armor = match batch.schema.guid(ch.component_net_guid) {
                    Some(("HealthDamageSection", Some(id))) if id == row.actor_net_guid => None,
                    Some(("AttachedDamageSection", Some(id))) => Some(id),
                    _ => continue,
                };
                self.life.push(Balance {
                    t: row.time_ms,
                    body: row.actor_net_guid,
                    armor,
                    value: ch.life_result,
                    ordinal: self.fields + w.fields.start as u64,
                });
            }
        }
        self.fields += batch.fields.len() as u64;
    }

    fn finish(self, r: &ReplaySummary, hz: u16) -> Result<Bundle, Error> {
        let game = self.game.finish(r)?;
        let scores = self.scores.finish(r, scores::Origin::FirstWrite)?;
        let mut out = self.timeline;
        let players = Players::new(&game.roster, &scores, &self.classes, &mut out.diagnostics)?;
        let lives = self.lives.finish(r)?;
        out.lives(&players, &lives);
        let boundaries: Vec<_> = game
            .rounds
            .transitions
            .iter()
            .map(|v| v.time_ms)
            .chain(game.rounds.starts.iter().map(|v| v.time_ms))
            .chain(game.ledger.deaths.iter().map(|v| v.time_ms))
            .chain(lives.calls().iter().map(|c| c.position.source.time_ms))
            .collect();
        let tracks = self.movement.tracks(
            &players,
            hz,
            &boundaries,
            lives.calls(),
            &mut out.diagnostics,
        );
        let Some(first) = tracks.iter().map(motion::Track::first).min() else {
            return Err(Error::Movement);
        };
        let last = self
            .last_time
            .max(tracks.iter().map(motion::Track::last).max().unwrap_or(0));
        out.rounds(&game.rounds, first, end_exclusive(r, last), &players)?;
        out.counters(
            &players,
            &scores,
            &self.economy.finish(r)?,
            &self.ultimates.finish(r, ultimates::Origin::FirstWrite)?,
        );
        out.combat(&players, &self.classes, &scores, &game.ledger);
        drop(scores);
        if game.rounds.starts.is_empty() {
            count(&mut out.diagnostics, "missingCastClock", 1);
        } else {
            out.casts(&players, &self.abilities.finish(r)?, &game.rounds);
        }
        out.blinds(&players, &self.blinds.finish(r)?);
        out.firing(&players, &self.firing.finish(r)?);
        out.objective(&players, &game.custody, self.actions);
        self.gear.finish(&players, &self.classes, &mut out);
        for b in self.life {
            let Some(p) = players.body(b.body) else {
                continue;
            };
            let change = match b.armor {
                None => Change::Hp(b.value.into()),
                Some(id) if self.classes.armor(id, b.t).is_some() => {
                    Change::Armor(Some(b.value.into()))
                }
                _ => continue,
            };
            out.state(b.t, b.ordinal, p, change);
        }
        Ok(out.finish(players.rows, tracks, r, hz))
    }
}

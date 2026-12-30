#![forbid(unsafe_code)]

//! Opt-in projections sharing one ordered stream. The traversal fails only
//! for a broken shared context or clock. Each selected fallible history
//! retains its own result, so an unrelated refusal cannot erase evidence.
pub mod saved;

pub use crate::PublicText;
use crate::{
    InputTimeline, MatchBuilder, MatchError, MatchSummary, RosterBuilder, abilities,
    abilities::contacts::damage,
    combat,
    context::Context,
    counters::Origin,
    economy, items, lives, projection, scores, spike,
    ultimates::{evidence, orbs, rewards},
};
use vrf_engine::{ReadOptions, ReplayEvent, ReplayRecords, ReplaySummary, Route, Routes};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Selection {
    pub combat: bool,
    pub spike: bool,
    pub economy: bool,
    pub ultimates: bool,
    pub orbs: bool,
    pub rewards: bool,
    pub streaks: bool,
    pub items: bool,
    pub item_inputs: bool,
    pub contacts: bool,
    pub ability_damage: bool,
    pub phases: bool,
    pub walls: bool,
    pub lineage: bool,
}
impl Selection {
    pub const fn all() -> Self {
        Self {
            combat: true,
            spike: true,
            economy: true,
            ultimates: true,
            orbs: true,
            rewards: true,
            streaks: true,
            items: true,
            item_inputs: true,
            contacts: true,
            ability_damage: true,
            phases: true,
            walls: true,
            lineage: true,
        }
    }
    #[must_use]
    pub const fn resolved(mut self) -> Self {
        self.items |= self.item_inputs;
        self.orbs |= self.ultimates;
        self.rewards |= self.ultimates;
        self
    }
    pub const fn requires_match(self) -> bool {
        self.combat || self.ultimates || self.items || self.item_inputs
    }
    pub fn wire_routes(self) -> Vec<Route> {
        let mut routes = Vec::new();
        if self.requires_match() {
            routes.extend_from_slice(MatchBuilder::WIRE_ROUTES);
            routes.extend_from_slice(lives::Builder::WIRE_ROUTES);
        }
        if self.item_inputs {
            routes.extend_from_slice(InputTimeline::WIRE_ROUTES);
        }
        if self.combat || self.ability_damage {
            routes.extend_from_slice(scores::Builder::WIRE_ROUTES);
        }
        if self.phases {
            routes.extend_from_slice(abilities::phases::Builder::WIRE_ROUTES);
        }
        if self.ultimates {
            for &route in abilities::Builder::WIRE_ROUTES {
                if !routes.contains(&route) {
                    routes.push(route);
                }
            }
        }
        routes
    }
    pub fn extend_options(self, options: ReadOptions) -> ReadOptions {
        options.with_routes(options.routes().union(Routes::only(&self.wire_routes())))
    }
    pub fn options(self) -> ReadOptions {
        self.extend_options(crate::counts_only())
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error("unsupported replay build")]
    Unsupported,
    #[error("non-finite replay time")]
    Clock,
    #[error("incomplete gameplay evidence stream")]
    Incomplete,
}

#[derive(Debug, PartialEq)]
#[non_exhaustive]
pub struct History {
    pub game: Option<Result<MatchSummary, MatchError>>,
    pub economy: Option<Result<economy::History, economy::Error>>,
    pub combat: Option<Result<combat::History, combat::Error>>,
    pub assist_markers: Option<combat::Markers>,
    pub spike: Option<spike::History>,
    pub ultimates: Option<evidence::History>,
    pub orbs: Option<orbs::History>,
    pub rewards: Option<rewards::History>,
    pub streaks: Option<economy::streaks::History>,
    pub items: Option<items::History>,
    pub contacts: Option<abilities::contacts::History>,
    pub ability_damage: Option<Result<damage::History, damage::Error>>,
    pub phases: Option<abilities::phases::History>,
    pub walls: Option<abilities::walls::History>,
    pub lineage: Option<abilities::lineage::History>,
}

type Selected<T, E> = Option<Result<Box<T>, E>>;
fn observe<T, E>(slot: &mut Selected<T, E>, accept: impl FnOnce(&mut T) -> Result<(), E>) {
    if let Some(Ok(builder)) = slot {
        if let Err(e) = accept(builder) {
            *slot = Some(Err(e));
        }
    }
}

pub struct Builder {
    selection: Selection,
    context: Context,
    roster: RosterBuilder,
    error: Option<Error>,
    game: Selected<MatchBuilder, MatchError>,
    economy: Selected<economy::Builder, economy::Error>,
    combat: Option<Box<combat::Builder>>,
    spike: Option<Box<spike::Builder>>,
    ultimates: Option<Box<evidence::Builder>>,
    orbs: Option<Box<orbs::Builder>>,
    rewards: Option<Box<rewards::Builder>>,
    streaks: Option<Box<economy::streaks::Builder>>,
    items: Option<Box<items::Builder>>,
    contacts: Option<Box<abilities::contacts::Builder>>,
    ability_damage: Selected<damage::Builder, damage::Error>,
    phases: Option<Box<abilities::phases::Builder>>,
    walls: Option<Box<abilities::walls::Builder>>,
    lineage: Option<Box<abilities::lineage::Builder>>,
}
impl Default for Builder {
    fn default() -> Self {
        Self::new(Selection::all())
    }
}
sink!(Builder, History, Error);

impl Builder {
    pub fn new(selection: Selection) -> Self {
        let selection = selection.resolved();
        Self {
            selection,
            context: Context::default(),
            roster: RosterBuilder::default(),
            error: None,
            game: selection
                .requires_match()
                .then(|| Ok(Box::new(MatchBuilder::without_roster()))),
            economy: selection
                .economy
                .then(|| Ok(Box::new(economy::Builder::without_roster()))),
            combat: selection.combat.then(Box::default),
            spike: selection.spike.then(Box::default),
            ultimates: selection.ultimates.then(Box::default),
            orbs: selection.orbs.then(Box::default),
            rewards: selection.rewards.then(Box::default),
            streaks: selection.streaks.then(Box::default),
            lineage: selection.lineage.then(Box::default),
            walls: selection.walls.then(Box::default),
            phases: selection.phases.then(Box::default),
            ability_damage: selection.ability_damage.then(|| Ok(Box::default())),
            contacts: selection.contacts.then(Box::default),
            items: selection
                .items
                .then(|| Box::new(items::Builder::new(selection.item_inputs))),
        }
    }
    pub fn requirements(&self) -> ReadOptions {
        self.selection.options()
    }
    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        sticky!(self, self.accept(event))
    }
    fn accept(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        let first = match (self.context.stream.branch.is_some(), event) {
            (false, ReplayEvent::Metadata(header)) => {
                self.context
                    .start(&header.header.replay_version.branch)
                    .ok_or(Error::Unsupported)?;
                None
            }
            (true, ReplayEvent::Records(rows)) => {
                Some(self.context.record(*rows).ok_or(Error::Incomplete)?)
            }
            (true, ReplayEvent::ContainerEvent(_) | ReplayEvent::Checkpoint(_)) => None,
            _ => return Err(Error::Incomplete),
        };
        if self.game.is_some() || self.economy.is_some() || self.lineage.is_some() {
            let roster = self.roster.observe(event);
            observe(&mut self.game, |b| {
                roster?;
                b.observe(event)
            });
            observe(&mut self.economy, |b| {
                roster?;
                b.observe(event)
            });
        }
        if let (ReplayEvent::Records(rows), Some(base)) = (event, first) {
            self.records(*rows, base)?;
        }
        if let Some(b) = &mut self.items {
            b.observe(event, first, &self.context);
        }
        if let Some(b) = &mut self.phases {
            b.observe(event, first, &self.context);
        }
        if let Some(b) = &mut self.ultimates {
            b.observe(event, first, &self.context);
        }
        if let Some(b) = &mut self.combat {
            b.observe(event, first, &self.context);
        }
        Ok(())
    }
    fn records(&mut self, batch: ReplayRecords<'_>, base: u64) -> Result<(), Error> {
        let actors = self.context.actors();
        let version = self
            .context
            .stream
            .branch
            .as_deref()
            .and_then(vrf_decode::measured_version)
            .ok_or(Error::Unsupported)?;
        if let Some(b) = &mut self.lineage {
            b.observe(actors, batch, base, version);
        }
        if let Some(b) = &mut self.walls {
            b.observe(actors, batch, base, version);
        }
        observe(&mut self.ability_damage, |b| b.observe(actors, batch, base));
        if let Some(b) = &mut self.contacts {
            b.observe(actors, batch, base, version);
        }
        if let Some(b) = &mut self.spike {
            b.observe(actors, batch, base);
        }
        if let Some(b) = &mut self.orbs {
            b.observe(actors, batch, base, version);
        }
        if let Some(b) = &mut self.rewards {
            b.observe(actors, batch, base, version);
        }
        if let Some(b) = &mut self.streaks {
            b.observe(actors, batch, base, version);
        }
        Ok(())
    }
    pub fn finish(self, replay: &ReplaySummary) -> Result<History, Error> {
        projection::check_clock(self.error, replay, Error::Clock)?;
        let ctx = &self.context;
        if !ctx.stream.complete(replay, Origin::FirstWrite) {
            return Err(Error::Incomplete);
        }
        let roster = self.roster.finish();
        let roster = roster.as_ref().map_err(|e| *e);
        let game = self
            .game
            .map(|b| b.and_then(|b| b.finish_with_roster(replay, roster?)));
        let economy = self
            .economy
            .map(|b| b.and_then(|b| b.finish_with_roster(replay, roster?)));
        let summary = game.as_ref().and_then(|v| v.as_ref().ok());
        let combat = self.combat.map(|b| b.finish(replay, ctx, summary));
        let events = combat.as_ref().and_then(|v| v.as_ref().ok());
        let orbs = self.orbs.map(|b| b.finish(ctx));
        let rewards = self.rewards.map(|b| b.finish(ctx));
        let ultimates = match self.ultimates {
            Some(reader) => Some(reader.finish(
                replay,
                ctx,
                summary,
                events,
                rewards.as_ref().ok_or(Error::Incomplete)?,
                orbs.as_ref().ok_or(Error::Incomplete)?,
            )),
            None => None,
        };
        let items = self.items.map(|b| b.finish(replay, ctx, summary, events));
        let phases = self.phases.map(|b| b.finish(replay, ctx));
        let assist_markers = events.and_then(|history| {
            combat::Markers::read(
                history,
                phases.as_ref()?.effects.as_ref().ok()?,
                ctx,
                replay,
            )
        });
        Ok(History {
            assist_markers,
            phases,
            game,
            economy,
            combat,
            lineage: self.lineage.map(|b| b.finish(ctx, roster)),
            walls: self.walls.map(|b| b.finish(ctx.actors())),
            ability_damage: self
                .ability_damage
                .map(|b| b.and_then(|b| b.finish(replay, ctx.actors()))),
            contacts: self.contacts.map(|b| b.finish(ctx.actors())),
            items,
            orbs,
            ultimates,
            rewards,
            spike: self.spike.map(|b| b.finish()),
            streaks: self.streaks.map(|b| b.finish()),
        })
    }
}

selected_history!();

//! Opt-in evidence from one replay. Failures within a selected family are
//! returned alongside other families. No builder attaches to the reader by
//! default. Checkpoint data never enters main-stream joins.
//!
//! `Selection::default()` starts with no families. `Builder::default()`
//! explicitly requests [`Selection::all`]. For a reader shared with other
//! projections, use [`Selection::extend_options`] and forward every callback
//! to [`Builder::observe`] in delivery order.
//!
//! ```no_run
//! use vrfkit::gameplay::review;
//! # fn example(bytes: &[u8]) -> Result<(), Box<dyn std::error::Error>> {
//! let selection = review::Selection {
//!     combat: true,
//!     ultimates: true,
//!     ..Default::default()
//! };
//! let (history, _) = review::read(bytes, selection)?;
//! if let Some(Ok(combat)) = history.combat {
//!     println!("{} conflicts", combat.conflicts().count());
//! }
//! # Ok(())
//! # }
//! ```

pub(in crate::gameplay) mod array;
mod context;
mod public_text;
pub(in crate::gameplay) mod rpc;
pub mod saved;
pub(in crate::gameplay) use context::{Context, Cursor};
pub use public_text::PublicText;

use super::{MatchBuilder, MatchError, MatchSummary, RosterBuilder, combat};
use crate::gameplay::{
    InputTimeline, abilities, abilities::contacts::damage, counters::Origin, economy, items, lives,
    scores, spike, ultimates,
};
use crate::{ReadError, ReadOptions, ReplayEvent, ReplayReader, ReplaySummary, wire::Route};
use thiserror::Error;

/// An omitted family has no allocated collector and no required routes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Selection {
    pub combat: bool,
    pub spike: bool,
    pub economy: bool,
    /// Includes the match clock, independent rewards and orbs. Add combat for K and D evidence.
    pub ultimates: bool,
    pub orbs: bool,
    pub rewards: bool,
    pub streaks: bool,
    /// Primary and sidearm custody. Add combat for fatal release links.
    pub items: bool,
    /// Includes items and the independent input timeline.
    pub item_inputs: bool,
    /// Ordered ability role and infrastructure observations.
    pub lineage: bool,
    /// Ordered projectile movements, counter groups, forecasts, contact cues and placement witnesses.
    pub contacts: bool,
    /// Complete damage broadcasts with an explicit ability actor as causer.
    pub ability_damage: bool,
    /// Per-recipient changes, command witnesses and observed active intervals.
    pub phases: bool,
    /// Ordered transforms, Tidal Wave chunks, rewind and missile paths.
    pub walls: bool,
}

impl Selection {
    #[must_use]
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
            lineage: true,
            contacts: true,
            ability_damage: true,
            phases: true,
            walls: true,
        }
    }

    /// Include the public outputs needed by other selections. Combat is
    /// always explicit, even when a query can use its optional evidence.
    #[must_use]
    pub const fn resolved(mut self) -> Self {
        self.items |= self.item_inputs;
        self.orbs |= self.ultimates;
        self.rewards |= self.ultimates;
        self
    }

    /// Whether this selection also needs the match summary and life routes.
    #[must_use]
    pub const fn requires_match(self) -> bool {
        self.combat || self.ultimates || self.items || self.item_inputs
    }

    /// Existing route ordinals only. Callers may supply additional routes.
    #[must_use]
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

    /// Preserve reader settings and independently selected routes.
    #[must_use]
    pub fn extend_options(self, options: ReadOptions) -> ReadOptions {
        options.with_additional_wire_routes(&self.wire_routes())
    }

    /// Required wire routes, counting movement rows without materializing them.
    #[must_use]
    pub fn options(self) -> ReadOptions {
        self.extend_options(ReadOptions::default().with_movement_rows(false))
    }
}

/// Shared clock or physical stream failures invalidate all source coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum Error {
    #[error("unsupported replay build")]
    Unsupported,
    #[error("non-finite replay time")]
    Clock,
    #[error("incomplete gameplay evidence stream")]
    Incomplete,
}

/// A selected family retains its error instead of suppressing another family.
/// An unselected family is absent.
#[derive(Debug, PartialEq)]
#[non_exhaustive]
pub struct History {
    pub game: Option<Result<MatchSummary, MatchError>>,
    pub economy: Option<Result<economy::History, economy::Error>>,
    pub combat: Option<Result<combat::History, combat::Error>>,
    /// Present when both combat and phase effect histories succeeded.
    pub assist_markers: Option<combat::Markers>,
    pub spike: Option<spike::History>,
    pub ultimates: Option<ultimates::evidence::History>,
    pub orbs: Option<ultimates::orbs::History>,
    pub rewards: Option<ultimates::rewards::History>,
    pub streaks: Option<economy::streaks::History>,
    pub items: Option<items::History>,
    pub lineage: Option<abilities::lineage::History>,
    pub contacts: Option<abilities::contacts::History>,
    pub ability_damage: Option<Result<damage::History, damage::Error>>,
    pub phases: Option<abilities::phases::History>,
    pub walls: Option<abilities::walls::History>,
}

/// One physical record scan shared by the selected projections.
pub struct Builder {
    context: Context,
    error: Option<Error>,
    roster: RosterBuilder,
    game: Option<Result<MatchBuilder, MatchError>>,
    economy: Option<Result<economy::Builder, economy::Error>>,
    combat: Option<combat::Builder>,
    spike: Option<spike::Builder>,
    ultimates: Option<ultimates::evidence::Builder>,
    orbs: Option<ultimates::orbs::Builder>,
    rewards: Option<ultimates::rewards::Builder>,
    streaks: Option<economy::streaks::Builder>,
    items: Option<items::Builder>,
    lineage: Option<abilities::lineage::Builder>,
    contacts: Option<abilities::contacts::Builder>,
    ability_damage: Option<Result<damage::Builder, damage::Error>>,
    phases: Option<abilities::phases::Builder>,
    walls: Option<abilities::walls::Builder>,
}

impl Default for Builder {
    fn default() -> Self {
        Self::new(Selection::all())
    }
}

impl Builder {
    #[must_use]
    pub fn new(selection: Selection) -> Self {
        let selection = selection.resolved();
        Self {
            context: Context::default(),
            error: None,
            roster: RosterBuilder::default(),
            game: selection
                .requires_match()
                .then(|| Ok(MatchBuilder::without_roster())),
            economy: selection
                .economy
                .then(|| Ok(economy::Builder::without_roster())),
            combat: selection.combat.then(combat::Builder::default),
            spike: selection.spike.then(spike::Builder::default),
            ultimates: selection
                .ultimates
                .then(ultimates::evidence::Builder::default),
            orbs: selection.orbs.then(ultimates::orbs::Builder::default),
            rewards: selection.rewards.then(ultimates::rewards::Builder::default),
            streaks: selection.streaks.then(economy::streaks::Builder::default),
            lineage: selection.lineage.then(abilities::lineage::Builder::default),
            ability_damage: selection
                .ability_damage
                .then(|| Ok(damage::Builder::default())),
            contacts: selection
                .contacts
                .then(abilities::contacts::Builder::default),
            phases: selection.phases.then(abilities::phases::Builder::default),
            walls: selection.walls.then(abilities::walls::Builder::default),
            items: selection
                .items
                .then(|| items::Builder::new(selection.item_inputs)),
        }
    }

    /// Observe every callback of one read, beginning with metadata.
    ///
    /// # Errors
    /// Fails on a shared stream error. Family errors are retained for finish.
    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        checked_observation!(self, self.capture(event))
    }

    fn capture(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        let first = match (&self.context.stream.branch, event) {
            (None, ReplayEvent::Metadata(md)) => {
                self.context
                    .start(&md.header.replay_version.branch)
                    .ok_or(Error::Unsupported)?;
                None
            }
            (Some(_), ReplayEvent::Records(batch)) => {
                Some(self.context.record(*batch).ok_or(Error::Incomplete)?)
            }
            (Some(_), ReplayEvent::ContainerEvent(_) | ReplayEvent::Checkpoint(_)) => None,
            _ => return Err(Error::Incomplete),
        };
        if self.game.is_some() || self.economy.is_some() || self.lineage.is_some() {
            let roster = self.roster.observe(event);
            if let Some(Ok(b)) = &mut self.game {
                if let Err(e) = roster
                    .map_err(MatchError::from)
                    .and_then(|()| b.observe(event))
                {
                    self.game = Some(Err(e));
                }
            }
            if let Some(Ok(b)) = &mut self.economy {
                if let Err(e) = roster
                    .map_err(economy::Error::from)
                    .and_then(|()| b.observe(event))
                {
                    self.economy = Some(Err(e));
                }
            }
        }
        if let (ReplayEvent::Records(batch), Some(row)) = (event, first) {
            let version = self
                .context
                .stream
                .branch
                .as_deref()
                .and_then(vrf_decode::measured_version)
                .ok_or(Error::Unsupported)?;
            if let Some(b) = &mut self.walls {
                b.observe(self.context.actors(), *batch, row, version);
            }
            if let Some(Ok(b)) = &mut self.ability_damage {
                if let Err(e) = b.observe(self.context.actors(), *batch, row) {
                    self.ability_damage = Some(Err(e));
                }
            }
            if let Some(b) = &mut self.contacts {
                b.observe(self.context.actors(), *batch, row, version);
            }
            if let Some(b) = &mut self.lineage {
                b.observe(self.context.actors(), *batch, row, version);
            }
            if let Some(b) = &mut self.spike {
                b.observe(self.context.actors(), *batch, row);
            }
            if let Some(b) = &mut self.orbs {
                b.observe(self.context.actors(), *batch, row, version);
            }
            if let Some(b) = &mut self.rewards {
                b.observe(self.context.actors(), *batch, row, version);
            }
            if let Some(b) = &mut self.streaks {
                b.observe(self.context.actors(), *batch, row, version);
            }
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

    /// Finish against the same read. The default baseline is first observed write.
    ///
    /// # Errors
    /// Returns any earlier shared error, clock failure or incomplete coverage.
    pub fn finish(self, replay: &ReplaySummary) -> Result<History, Error> {
        crate::gameplay::check_clock(self.error, replay.non_finite_frame_times, Error::Clock)?;
        if !self.context.stream.complete(replay, Origin::FirstWrite) {
            return Err(Error::Incomplete);
        }
        let roster = self.roster.finish();
        let game = self.game.map(|b| {
            b.and_then(|builder| {
                builder.finish_with_roster(replay, roster.as_ref().map_err(|e| *e)?)
            })
        });
        let economy = self.economy.map(|b| {
            b.and_then(|builder| {
                builder.finish_with_roster(replay, roster.as_ref().map_err(|e| *e)?)
            })
        });
        let combat = self.combat.map(|b| {
            b.finish(
                replay,
                &self.context,
                game.as_ref().and_then(|g| g.as_ref().ok()),
            )
        });
        let rewards = self.rewards.map(|b| b.finish(&self.context));
        let orbs = self.orbs.map(|b| b.finish(&self.context));
        let ultimates = self
            .ultimates
            .map(|b| {
                Ok(b.finish(
                    replay,
                    &self.context,
                    game.as_ref().and_then(|g| g.as_ref().ok()),
                    combat.as_ref().and_then(|c| c.as_ref().ok()),
                    rewards.as_ref().ok_or(Error::Incomplete)?,
                    orbs.as_ref().ok_or(Error::Incomplete)?,
                ))
            })
            .transpose()?;
        let items = self.items.map(|b| {
            b.finish(
                replay,
                &self.context,
                game.as_ref().and_then(|g| g.as_ref().ok()),
                combat.as_ref().and_then(|c| c.as_ref().ok()),
            )
        });
        let phases = self.phases.map(|b| b.finish(replay, &self.context));
        let assist_markers = combat.as_ref().and_then(|c| {
            combat::Markers::read(
                c.as_ref().ok()?,
                phases.as_ref()?.effects.as_ref().ok()?,
                &self.context,
                replay,
            )
        });
        Ok(History {
            assist_markers,
            contacts: self.contacts.map(|b| b.finish(self.context.actors())),
            ability_damage: self
                .ability_damage
                .map(|b| b.and_then(|b| b.finish(replay, self.context.actors()))),
            phases,
            walls: self.walls.map(|b| b.finish(self.context.actors())),
            lineage: self
                .lineage
                .map(|b| b.finish(&self.context, roster.as_ref().map_err(|e| *e))),
            items,
            game,
            economy,
            combat,
            spike: self.spike.map(spike::Builder::finish),
            orbs,
            rewards,
            ultimates,
            streaks: self.streaks.map(economy::streaks::Builder::finish),
        })
    }
}

fn collect(
    selection: Selection,
    read: impl FnOnce(ReadOptions, &mut Builder) -> Result<ReplaySummary, ReadError<Error>>,
) -> Result<(History, ReplaySummary), ReadError<Error>> {
    let mut builder = Builder::new(selection);
    let replay = read(selection.options(), &mut builder)?;
    let history = builder.finish(&replay).map_err(ReadError::Consumer)?;
    Ok((history, replay))
}

/// Read the selected projections from a replay slice in a single pass.
///
/// # Errors
/// Returns reader or shared callback errors. Inspect each requested family
/// for its own result, including unsupported evidence.
pub fn read(
    data: &[u8],
    selection: Selection,
) -> Result<(History, ReplaySummary), ReadError<Error>> {
    collect(selection, |options, b| {
        ReplayReader.read_with_options(data, options, |e| b.observe(&e))
    })
}

/// Buffer at most `max_input_bytes` encoded bytes, then collect one replay.
/// This limit has the same scope as [`ReplayReader::read_bounded`].
///
/// # Errors
/// Returns I/O, input limit, reader or shared callback errors.
pub fn read_bounded<R: std::io::Read + ?Sized>(
    input: &mut R,
    max_input_bytes: usize,
    selection: Selection,
) -> Result<(History, ReplaySummary), ReadError<Error>> {
    collect(selection, |options, b| {
        ReplayReader.read_bounded(input, max_input_bytes, options, |e| b.observe(&e))
    })
}

/// Read the selected projections in a single main-stream pass.
///
/// # Errors
/// Returns file, reader or shared callback errors. Inspect each requested
/// family for its own result, including unsupported evidence.
pub fn read_path(
    path: impl AsRef<std::path::Path>,
    selection: Selection,
) -> Result<(History, ReplaySummary), ReadError<Error>> {
    collect(selection, |options, b| {
        ReplayReader.read_path_with_options(path, options, |e| b.observe(&e))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gameplay::tests::{batch, sample, subject};

    #[test]
    fn slice_and_bounded_reads_preserve_input_failure_and_coverage() {
        let bytes = vrf_testkit::replay_preamble();
        let families = Selection::all();
        let (direct, a) = read(&bytes, families).unwrap();
        let (buffered, b) = read_bounded(&mut &bytes[..], bytes.len(), families).unwrap();
        assert_eq!(direct, buffered);
        assert_eq!(a.field_rows, b.field_rows);
        assert!(matches!(
            read_bounded(&mut &bytes[..], bytes.len() - 1, families),
            Err(ReadError::InputLimit { limit }) if limit == bytes.len() - 1
        ));
        assert!(matches!(read(&[], families), Err(ReadError::Replay(_))));
    }

    #[test]
    fn route_union_preserves_existing_requests_and_omits_movement_only_when_standalone() {
        let selection = Selection::all();
        let routes = selection.wire_routes();
        let standalone = selection.options();
        assert_eq!(routes.len(), standalone.wire_routes.len());
        assert_eq!(routes.len(), 15);
        assert!(standalone.omit_movement_rows && !standalone.checkpoints);
        let options = ReadOptions::default()
            .with_movement_wire(true)
            .with_checkpoints(true)
            .with_wire_routes(&[Route::BombBeep, Route::DamagePoint]);
        let merged = selection.extend_options(options);
        assert!(merged.movement_wire && !merged.omit_movement_rows && merged.checkpoints);
        assert!(merged.wire_routes.contains(Route::BombBeep));
        assert_eq!(merged.wire_routes.len(), routes.len() + 1);
        assert!(routes.iter().all(|&r| merged.wire_routes.contains(r)));
        assert_eq!(
            merged.wire_routes,
            selection.extend_options(merged).wire_routes
        );
        assert!(Selection::default().wire_routes().is_empty());
    }

    #[test]
    fn implied_queries_do_not_opt_into_combat_or_the_other_ledgers() {
        let bytes = vrf_testkit::replay_preamble();
        let selected = Selection {
            ultimates: true,
            ..Selection::default()
        };
        let resolved = selected.resolved();
        assert!(resolved.requires_match() && resolved.rewards && resolved.orbs);
        assert_eq!(resolved.resolved(), resolved);
        let (h, _) = read(&bytes, selected).unwrap();
        assert!(h.game.is_some() && h.rewards.is_some() && h.orbs.is_some());
        assert!(!h.ultimates.unwrap().combat_checked);
        assert!(h.combat.is_none() && h.items.is_none() && h.economy.is_none());
        let inputs = Selection {
            item_inputs: true,
            ..Selection::default()
        };
        assert!(inputs.requires_match() && inputs.resolved().items);
        let (h, _) = read(&bytes, inputs).unwrap();
        assert!(h.items.unwrap().input_coverage.is_some());
        assert!(h.combat.is_none() && h.ultimates.is_none() && h.rewards.is_none());
    }

    #[test]
    fn damage_only_selects_two_routes_without_a_roster_or_kill_ledger() {
        let selection = Selection {
            ability_damage: true,
            ..Selection::default()
        };
        assert_eq!(
            selection.wire_routes(),
            [Route::DamageBase, Route::DamagePoint]
        );
        assert!(!selection.requires_match());
        let (h, _) = read(&vrf_testkit::replay_preamble(), selection).unwrap();
        assert!(h.ability_damage.is_some());
        assert!(h.combat.is_none() && h.game.is_none() && h.contacts.is_none());
    }

    #[test]
    fn an_unselected_family_cannot_require_its_routes() {
        let selection = Selection {
            spike: true,
            ..Selection::default()
        };
        assert!(selection.wire_routes().is_empty());
        let r = sample("11.06", &[]);
        let mut b = Builder::new(selection);
        b.observe(&ReplayEvent::Metadata(&r.metadata)).unwrap();
        let output = b.finish(&r).unwrap();
        assert!(output.game.is_none() && output.economy.is_none() && output.combat.is_none());
        assert!(output.spike.unwrap().windows.is_empty());
    }

    #[test]
    fn malformed_roster_does_not_remove_an_independent_family() {
        let mut replay = sample("13.11", &[]);
        let rows = [subject(2, "a"), subject(2, "b")];
        replay.field_rows = rows.len() as u64;
        replay.packets = 2;
        let mut b = Builder::default();
        b.observe(&ReplayEvent::Metadata(&replay.metadata)).unwrap();
        b.observe(&ReplayEvent::Records(crate::ReplayRecords {
            fields: &rows,
            ..batch(&[], &[])
        }))
        .unwrap();
        let review = b.finish(&replay).unwrap();
        assert!(matches!(review.game, Some(Err(MatchError::Roster(_)))));
        assert!(matches!(
            review.economy,
            Some(Err(economy::Error::Roster(_)))
        ));
        assert_eq!(review.combat, Some(Err(combat::Error::Match)));
        assert!(review.spike.is_some());
    }

    #[test]
    fn callback_failure_remains_first_at_completion() {
        let mut b = Builder::default();
        let mut replay = sample("13.11", &[]);
        assert_eq!(
            b.observe(&ReplayEvent::Records(batch(&[], &[]))),
            Err(Error::Incomplete)
        );
        replay.non_finite_frame_times = 1;
        assert_eq!(b.finish(&replay), Err(Error::Incomplete));
    }
}

//! Opt-in main-stream ultimate accounting. A grant pattern describes
//! corroborating writes, never an exclusive assignment to a gameplay action.
//! Reward and orb histories remain available even if a point counter fails.
//!
//! Use [`crate::gameplay::review::read_path`] with `ultimates` and optionally
//! `combat` selected. The combat projection enables K and D associations.

mod account;
mod arithmetic;
mod reward_detail;
mod signals;
mod witnesses;

pub use arithmetic::{Check, Totals};
pub use reward_detail::{RewardDetail, RewardPattern};
pub use witnesses::{AbilityRule, RespawnEvidence};

use super::{
    Builder as BalanceBuilder, Change, Origin, Position, Step, orbs,
    rewards::{self, Role},
};
use crate::{
    ReplayEvent, ReplaySummary,
    gameplay::{
        MatchSummary, RoundPhase, abilities, classes::Agent, combat, lives, review::Context,
    },
};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Bomb,
    Swiftplay,
}

/// Scoped rule input. Unrecognized versions and modes remain unpriced.
#[must_use]
pub fn modeled_cost(branch: &str, mode: Option<Mode>, agent: Agent) -> Option<i32> {
    mode?;
    let version = vrf_decode::measured_version(branch)?;
    let version = version.strip_prefix("china-").unwrap_or(version);
    use Agent::*;
    Some(match agent {
        Breach if version < "11.08" => 9,
        Vampire if version < "12.02" => 6,
        Phoenix if version < "13.02" => 6,
        Cashew | Killjoy | Pandemic => 9,
        Cable | Gumshoe | Mage | Phoenix | Pine | Rift | Sequoia | Thorne | Vampire | Wraith => 7,
        Aggrobot | BountyHunter | Breach | Clay | Deadeye | Grenadier | Guide | Hunter | Iris
        | Nox | Paprika | Sarge | Smonk | Sprinter | Stealth | Terra | Wushu => 8,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Action {
    pub player: u32,
    pub role: Role,
    pub time_ms: u32,
    pub native_event: Option<u64>,
    /// First row of the complete witness. Death uses the full damage RPC,
    /// kill uses the exact KillData parent. The final row is inclusive.
    pub witness: Position,
    pub last_row: u64,
    pub indirect: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signal {
    Statistic {
        role: Role,
        value: i32,
        previous: Option<i32>,
    },
    Respawn {
        value: i32,
        previous: Option<i32>,
    },
    /// A dynamic component can lack a registered outer.
    Penalty(bool),
    TemporaryCharge(bool),
    CooldownStart,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Marker {
    /// The ability can clear its owner before a temporary flag turns off.
    pub player: Option<u32>,
    pub position: Position,
    pub signal: Signal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Return {
    pub player: u32,
    pub form: Position,
    pub body: Position,
    pub controller: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cast {
    pub player: u32,
    pub round_number: u32,
    pub first: Position,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Life {
    pub player: u32,
    pub body: u32,
    pub position: Position,
    pub last_row: u64,
    /// Absent for a reset. A resurrection requires both prior reciprocal bodies.
    pub caster: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UseGroup {
    pub player: u32,
    pub time_ms: u32,
    /// Original native event ordinals sharing the exact byte payload.
    pub events: Vec<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Active {
    pub player: u32,
    pub start: Position,
    pub end: Option<Position>,
    /// Indices into [`History::use_groups`], including a lead of at most
    /// 50 ms and the closing boundary. The active interval is half-open.
    pub uses: Vec<usize>,
}

impl Active {
    #[must_use]
    pub fn contains(&self, ms: u32) -> bool {
        self.start.source.time_ms <= ms && self.end.is_none_or(|p| ms < p.source.time_ms)
    }
}

/// Step indices are in physical order across players. A comparison retains
/// every positive, unmixed candidate in the forward 500 ms interval.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Comparison {
    pub prior: Option<usize>,
    /// Cost modeled at the physical reward edit or first orb call.
    pub cost: Option<i32>,
    pub at_cap: Option<bool>,
    pub candidates: Vec<usize>,
    /// Only the first candidate can qualify, and only for an equal amount.
    pub first: Option<usize>,
    pub delay_ms: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pulse {
    /// Index in the selected [`rewards::History::edits`].
    pub edit: usize,
    pub prior_slot: Option<rewards::SlotWitness>,
    pub player: Option<u32>,
    pub amount: u32,
    pub role: Option<Role>,
    pub position: Position,
    pub comparison: Comparison,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pickup {
    /// Index in the selected [`orbs::History::receipts`].
    pub receipt: usize,
    pub comparison: Comparison,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Boundary {
    Half,
    Overtime,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reset {
    pub kind: Boundary,
    pub switch_event: u64,
    pub switch_ms: u32,
    pub transition_row: u64,
    pub prior_starts: usize,
    pub next_start: Option<u64>,
    pub reward: Position,
    pub missing_player: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Grant {
    Action(Role),
    DoubleKill,
    BothKillDeath,
    Later(Role),
    LaterDeathKill,
    /// Several near native events, one same-ms reward and replication witness.
    Overlap(Role),
    /// A death reward and removal share a balance step.
    MixedDeath,
    /// A reward and death statistic match separately from the native event.
    DelayedDeathReward,
    /// Respawn increment only, without a complete possession chain.
    Respawn,
    /// Balance reaches the modeled cost with no action or reward witness.
    BalanceFill,
    ReturnBuy,
    ReturnLive,
    SwiftOpening,
    TemporaryOn,
    TemporaryOff,
    Overtime,
    /// Phase and reward are explicit but there is no corroborating switch.
    OvertimeReward,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Debit {
    Half,
    Overtime,
    OvertimeReward,
    Recast,
    NearUse,
    FlagEnd,
    FlagStart,
    OtherUse,
    CrossEnd,
    /// The prior flag ends exactly on reset and the debit on the next buy phase.
    ResetThenBuy,
    OtherReset,
    CastOnly,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Gate {
    pub role: Role,
    /// True when the corresponding combat statistic also needs a zero baseline.
    pub initial_stat: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Entry {
    pub player: u32,
    pub first: Position,
    /// The ordinary first-write step, including independent H and A omissions.
    pub step: Step,
    /// Whether a measured comparison can be made from verified operands.
    pub status: Check,
    /// Evaluated independently because an initial unequal pair cannot
    /// establish a zero-origin change.
    pub conditional_status: Check,
    /// Explicitly separate assumed-zero arithmetic for a complete baseline.
    pub conditional: Option<Change>,
    pub phase: Option<RoundPhase>,
    pub round_number: Option<u32>,
    pub cost: Option<i32>,
    pub reset: Option<Reset>,
    pub possession: Option<usize>,
    /// Indices into the corresponding histories. All unfiltered alternatives survive.
    pub actions: Vec<usize>,
    pub pulses: Vec<usize>,
    pub markers: Vec<usize>,
    pub life: Vec<usize>,
    pub near_uses: Vec<usize>,
    pub active: Vec<usize>,
    /// Index of a prior active span ending at the reset just before this buy.
    pub reset_span: Option<usize>,
    pub casts: Vec<usize>,
    pub grant_pattern: Option<Grant>,
    /// Classification from the point step and same-round evidence.
    pub debit_pattern: Option<Debit>,
    pub action_gate: Option<Gate>,
}

impl Entry {
    #[must_use]
    pub fn measured(&self) -> Option<Change> {
        self.step.change.filter(|_| self.status == Check::Compared)
    }

    /// Refine an otherwise unclassified debit when a prior span ended on the
    /// immediately preceding reset. This does not change the measured amount.
    #[must_use]
    pub fn debit_with_reset(&self) -> Option<Debit> {
        match (self.debit_pattern, self.reset_span) {
            (Some(Debit::Other), Some(_)) => Some(Debit::ResetThenBuy),
            (pattern, _) => pattern,
        }
    }

    #[must_use]
    pub fn measured_gate(&self) -> Option<Gate> {
        self.measured().and(self.action_gate)
    }
}

#[derive(Debug, PartialEq)]
#[non_exhaustive]
pub struct History {
    pub balances: Result<super::History, super::Error>,
    pub mode: Option<Mode>,
    pub steps: Vec<Entry>,
    pub pulses: Vec<Pulse>,
    pub pickups: Vec<Pickup>,
    pub actions: Vec<Action>,
    pub markers: Vec<Marker>,
    pub returns: Vec<Return>,
    /// Game-wide writes on the measured Bomb layout, on their own clock.
    pub ability_rules: Vec<AbilityRule>,
    pub life: Vec<Life>,
    pub casts: Vec<Cast>,
    pub use_groups: Vec<UseGroup>,
    pub spans: Vec<Active>,
    pub refused: Vec<u64>,
    pub combat_checked: bool,
    pub life_error: Option<lives::Error>,
    pub cast_error: Option<abilities::Error>,
}

impl History {
    pub fn for_player(&self, player: u32) -> impl Iterator<Item = &Entry> {
        self.steps.iter().filter(move |s| s.player == player)
    }

    pub fn changes(&self, origin: Origin) -> impl Iterator<Item = (&Entry, Change)> {
        self.steps.iter().filter_map(move |s| {
            Some((
                s,
                match origin {
                    Origin::FirstWrite => s.measured()?,
                    Origin::Zero => s.conditional?,
                },
            ))
        })
    }

    /// Conditional increases without an identified action or reset.
    pub fn unattributed_grants(&self) -> impl Iterator<Item = &Entry> {
        self.steps.iter().filter(|e| {
            e.conditional.is_some_and(|c| c.grant > 0)
                && matches!(
                    e.grant_pattern,
                    None | Some(Grant::Respawn | Grant::BalanceFill)
                )
        })
    }

    pub fn for_round(&self, round: u32) -> impl Iterator<Item = &Entry> {
        self.steps
            .iter()
            .filter(move |s| s.round_number == Some(round))
    }
}

pub(in crate::gameplay) struct Builder {
    balance: Result<BalanceBuilder, super::Error>,
    life: Result<lives::Builder, lives::Error>,
    abilities: Result<abilities::Builder, abilities::Error>,
    signals: signals::Reader,
}

impl Default for Builder {
    fn default() -> Self {
        Self {
            balance: Ok(BalanceBuilder::default()),
            life: Ok(lives::Builder::default()),
            abilities: Ok(abilities::Builder::default()),
            signals: signals::Reader::default(),
        }
    }
}

impl Builder {
    pub fn observe(&mut self, event: &ReplayEvent<'_>, first: Option<u64>, context: &Context) {
        if let Ok(b) = &mut self.balance {
            if let Err(e) = b.observe(event) {
                self.balance = Err(e);
            }
        }
        if let Ok(b) = &mut self.life {
            if let Err(e) = b.observe(event) {
                self.life = Err(e);
            }
        }
        if let Ok(b) = &mut self.abilities {
            if let Err(e) = b.observe(event) {
                self.abilities = Err(e);
            }
        }
        self.signals.observe(event, first, context);
    }

    pub fn finish(
        self,
        replay: &ReplaySummary,
        context: &Context,
        game: Option<&MatchSummary>,
        combat: Option<&combat::History>,
        rewards: &rewards::History,
        orbs: &orbs::History,
    ) -> History {
        let balances = self
            .balance
            .and_then(|b| b.finish(replay, Origin::FirstWrite));
        let life = self.life.and_then(|b| b.finish(replay));
        let casts = self.abilities.and_then(|b| b.finish(replay));
        let mut history = History {
            balances,
            mode: self.signals.mode(),
            steps: Vec::new(),
            pulses: Vec::new(),
            pickups: Vec::new(),
            actions: Vec::new(),
            markers: Vec::new(),
            returns: Vec::new(),
            ability_rules: Vec::new(),
            life: Vec::new(),
            casts: Vec::new(),
            use_groups: Vec::new(),
            spans: Vec::new(),
            refused: Vec::new(),
            combat_checked: combat.is_some(),
            life_error: life.as_ref().err().copied(),
            cast_error: casts.as_ref().err().copied(),
        };
        history.collect_life(life.as_ref().ok(), casts.as_ref().ok());
        let switches = self
            .signals
            .finish(context, &mut history, game, combat, orbs);
        history.account(context, game.map(|g| &g.rounds), &switches, rewards, orbs);
        history
    }
}

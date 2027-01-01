#![forbid(unsafe_code)]

//! Compare observed ultimate balances to independent grant, debit and
//! reset evidence. Zero-origin comparisons never replace measured changes.
mod account;
mod arithmetic;
mod reward_detail;
mod signals;
mod witnesses;
use super::{
    Change, Origin, Position, Step, orbs,
    rewards::{self, Role},
};
use crate::{MatchSummary, RoundPhase, abilities, classes::Agent, combat, context::Context, lives};
pub use arithmetic::{Check, Totals};
pub use reward_detail::{RewardDetail, RewardPattern};
use vrf_engine::{ReplayEvent, ReplaySummary};
pub use witnesses::{AbilityRule, RespawnEvidence};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Bomb,
    Swiftplay,
}
/// A cost model is available only for a measured build and known mode.
pub fn modeled_cost(branch: &str, mode: Option<Mode>, agent: Agent) -> Option<i32> {
    use Agent::*;
    mode?;
    let version = vrf_decode::measured_version(branch)?.trim_start_matches("china-");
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
    Penalty(bool),
    TemporaryCharge(bool),
    CooldownStart,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Marker {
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
    pub caster: Option<u32>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UseGroup {
    pub player: u32,
    pub time_ms: u32,
    pub events: Vec<u64>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Active {
    pub player: u32,
    pub start: Position,
    pub end: Option<Position>,
    pub uses: Vec<usize>,
}
impl Active {
    pub fn contains(&self, ms: u32) -> bool {
        ms >= self.start.source.time_ms && self.end.is_none_or(|p| ms < p.source.time_ms)
    }
}
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Comparison {
    pub prior: Option<usize>,
    pub cost: Option<i32>,
    pub at_cap: Option<bool>,
    pub candidates: Vec<usize>,
    pub first: Option<usize>,
    pub delay_ms: Option<u32>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pulse {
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
    Overlap(Role),
    MixedDeath,
    DelayedDeathReward,
    Respawn,
    BalanceFill,
    ReturnBuy,
    ReturnLive,
    SwiftOpening,
    TemporaryOn,
    TemporaryOff,
    Overtime,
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
    ResetThenBuy,
    OtherReset,
    CastOnly,
    Other,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Gate {
    pub role: Role,
    pub initial_stat: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Entry {
    pub player: u32,
    pub first: Position,
    pub step: Step,
    pub status: Check,
    pub conditional_status: Check,
    pub conditional: Option<Change>,
    pub phase: Option<RoundPhase>,
    pub round_number: Option<u32>,
    pub cost: Option<i32>,
    pub reset: Option<Reset>,
    pub possession: Option<usize>,
    pub actions: Vec<usize>,
    pub pulses: Vec<usize>,
    pub markers: Vec<usize>,
    pub life: Vec<usize>,
    pub near_uses: Vec<usize>,
    pub active: Vec<usize>,
    pub reset_span: Option<usize>,
    pub casts: Vec<usize>,
    pub grant_pattern: Option<Grant>,
    pub debit_pattern: Option<Debit>,
    pub action_gate: Option<Gate>,
}
impl Entry {
    pub fn measured(&self) -> Option<Change> {
        self.step.change.filter(|_| self.status == Check::Compared)
    }
    pub fn debit_with_reset(&self) -> Option<Debit> {
        match self.debit_pattern {
            Some(Debit::Other) if self.reset_span.is_some() => Some(Debit::ResetThenBuy),
            pattern => pattern,
        }
    }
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
        self.steps.iter().filter(move |e| e.player == player)
    }
    pub fn for_round(&self, round: u32) -> impl Iterator<Item = &Entry> {
        self.steps
            .iter()
            .filter(move |e| e.round_number == Some(round))
    }
    pub fn changes(&self, origin: Origin) -> impl Iterator<Item = (&Entry, Change)> {
        self.steps
            .iter()
            .filter_map(move |e| e.change(origin).map(|c| (e, c)))
    }
    pub fn unattributed_grants(&self) -> impl Iterator<Item = &Entry> {
        self.steps.iter().filter(|e| {
            e.conditional.is_some_and(|c| c.grant > 0)
                && matches!(
                    e.grant_pattern,
                    None | Some(Grant::Respawn | Grant::BalanceFill)
                )
        })
    }
}

#[derive(Default)]
pub(crate) struct Builder {
    balance: super::Builder,
    life: lives::Builder,
    casts: abilities::Builder,
    signals: signals::Reader,
}
impl Builder {
    pub fn observe(&mut self, event: &ReplayEvent<'_>, base: Option<u64>, ctx: &Context) {
        // These projections retain their first error independently.
        let _ = self.balance.observe(event);
        let _ = self.life.observe(event);
        let _ = self.casts.observe(event);
        self.signals.observe(event, base, ctx);
    }
    pub fn finish(
        self,
        replay: &ReplaySummary,
        ctx: &Context,
        game: Option<&MatchSummary>,
        combat: Option<&combat::History>,
        rewards: &rewards::History,
        orbs: &orbs::History,
    ) -> History {
        let life = self.life.finish(replay);
        let casts = self.casts.finish(replay);
        let mut history = History {
            balances: self.balance.finish(replay, Origin::FirstWrite),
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
        let switches = self.signals.finish(ctx, &mut history, game, combat, orbs);
        history.account(ctx, game.map(|g| &g.rounds), &switches, rewards, orbs);
        history
    }
}

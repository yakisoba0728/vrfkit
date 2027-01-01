#![forbid(unsafe_code)]

//! Evidence for weapon ownership, drop proxies, purchases, storage and lifts.
//! Actor generations are local to one stream. A transfer becomes a receipt
//! only after an independently bound inventory slot confirms the new owner.
mod book;
mod capture;
mod declarations;
mod ledger;
mod lifts;
mod queries;
mod requests;
mod view;
pub use crate::counters::Position;
use crate::{InputSummary, InputTimelineError, RoundPhase, lives};
pub(crate) use capture::{Builder, TargetCollector};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Generation {
    pub guid: u32,
    pub opening: u64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub enum Member {
    Owner,
    Instigator,
    Attachment,
    Restriction,
    Persistent,
    MoveToStorage,
    Purchaseable,
    Buyer,
    Session,
    TransactionSource,
    ItemSlot(u8),
    Contents,
    Hand,
    LegacyHand,
    FlightItem,
    GroundItem,
    LastOwner,
    Silent,
    Creator,
    Pulled,
    UsableTarget,
    Pickup,
    Team,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Write {
    pub position: Position,
    pub member: Member,
    pub value: Option<u32>,
}
impl Write {
    pub const fn time_ms(self) -> u32 {
        self.position.source.time_ms
    }
    pub const fn row(self) -> u64 {
        self.position.field_row_ordinal
    }
    pub const fn actor(self) -> u32 {
        self.position.source.actor_net_guid
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Slot {
    pub body: u32,
    pub index: u8,
    pub binding: Write,
    pub contents: Write,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pickup {
    pub first: Write,
    pub last_row: u64,
    pub dropped: Option<bool>,
    pub player: Option<u32>,
}
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct UnconfirmedEvidence<'a> {
    pub call: &'a Pickup,
    pub relaunch: Option<&'a Edge>,
    pub lift_at_close: Option<&'a Lift>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Input {
    pub position: Position,
    pub player: u32,
    pub body: u32,
    pub action: InputAction,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputAction {
    Relinquish(u32),
    ButtonSixPressed,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Money {
    pub position: Position,
    pub previous: Position,
    pub delta: i64,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Purchase {
    pub buyer: u32,
    pub asset: u32,
    pub component: u32,
    pub registered: bool,
    pub buyer_row: u64,
    pub asset_row: u64,
    pub session: Option<bool>,
    pub transaction_source: Option<u8>,
    pub payer: Option<u32>,
    pub fulfillment: Option<Position>,
    pub net: Option<Money>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Holder {
    pub body: u32,
    pub player: u32,
    pub slot: Slot,
    pub hand: Option<Write>,
}
impl Holder {
    pub fn in_hand(self, item: Generation) -> Option<bool> {
        self.hand?.value.map(|v| v == item.guid)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Death {
    pub event_row: u64,
    pub time_ms: u32,
    pub hit_row: u64,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    pub item: Generation,
    pub owner: Write,
    pub sender: Holder,
    pub phase: Option<RoundPhase>,
    pub target: Kind,
    pub restriction: Write,
    pub outgoing_slot: Slot,
    pub death: Option<Death>,
    pub inputs: Vec<Input>,
}
impl Release {
    pub fn relinquish(&self) -> impl Iterator<Item = &Input> {
        self.inputs.iter().filter(|v| {
            v.position.source.time_ms == self.owner.time_ms()
                && v.action == InputAction::Relinquish(self.item.guid)
        })
    }
    pub fn button(&self) -> bool {
        self.inputs
            .iter()
            .any(|v| v.action == InputAction::ButtonSixPressed)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Proxy {
    pub actor: Generation,
    pub kind: Kind,
    pub reference: Write,
    pub last_owner: Option<Write>,
    pub silent: Option<Write>,
    pub closed_ms: Option<u32>,
    pub close_row: Option<u64>,
    pub relaunch_call: Option<Pickup>,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Origin {
    pub position: Position,
    pub location: [f64; 3],
}
#[derive(Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct SavedTargets {
    pub usable_targets: Vec<Write>,
    pub origins: Vec<Origin>,
    pub pulled_writes: Vec<Write>,
    pub refused: Vec<u64>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum LiftKind {
    Gun,
    Spike,
}
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub struct Lift {
    pub ability: Generation,
    pub item: Generation,
    pub kind: LiftKind,
    pub body: u32,
    pub player: u32,
    pub owner: Write,
    pub instigator: Write,
    pub creator: Write,
    pub start: Write,
    pub origin: Option<Origin>,
    pub target: Option<Write>,
    pub clear: Option<Write>,
    pub pickup: Option<Pickup>,
    pub closed_ms: Option<u32>,
    pub close_row: Option<u64>,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pull {
    pub item: Generation,
    pub ability: Generation,
    pub ground: Generation,
    pub body: u32,
    pub player: u32,
    pub start: Write,
    pub origin: Option<Origin>,
    pub target: Option<Write>,
    pub clear: Option<Write>,
    pub receipt_row: Option<u64>,
    pub ended_ms: Option<u32>,
    pub relaunch: Option<Generation>,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Storage {
    pub item: Generation,
    pub start: Write,
    pub marker: Write,
    pub flag: Write,
    pub previous: Holder,
    pub end: Option<Write>,
    pub returned: Option<Holder>,
    pub rounds_later: Option<u32>,
    pub prior_death: Option<Death>,
    pub revival_rows: Vec<u64>,
    pub departure: Option<Slot>,
}
impl Storage {
    pub fn complete(&self) -> bool {
        self.departure.is_some() && self.returned.is_some()
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    Ground,
    Air,
    Direct,
    Reland,
    Pull,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Relation {
    Same,
    Ally,
    Enemy,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Replacement {
    None,
    Explicit,
    Unmarked,
    OldClose,
    Unconfirmed,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Receipt {
    pub item: Generation,
    pub route: Route,
    pub release: usize,
    pub pickup: Pickup,
    pub holder: Holder,
    pub owner: Write,
    pub source: Write,
    pub attachment: Write,
    pub proxies: Vec<Proxy>,
    pub pull: Option<Pull>,
    pub phase: Option<RoundPhase>,
    pub relation: Option<Relation>,
    pub previous_item: Option<u32>,
    pub replacement: Replacement,
    pub same_class_slot: bool,
    pub same_class_ground: usize,
    pub equip_within_50: Option<Write>,
    pub restriction: Option<Write>,
    pub revival_rows: Vec<u64>,
}
impl Receipt {
    pub fn confirmed_ms(&self) -> u32 {
        self.holder.slot.contents.time_ms()
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Unseen,
    Body,
    Flight,
    Ground,
    Zero,
    Pull,
    Unknown,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Issue {
    Transition,
    Lifetime,
    Sender,
    Clear,
    Release,
    Proxy,
    ProxyLinks,
    LastOwner,
    Holder,
    Origin,
    Return,
    Receipt,
    ProxyClose,
    Interrupted,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edge {
    pub item: Generation,
    pub position: Write,
    pub previous: Option<Write>,
    pub before: Kind,
    pub after: Kind,
    pub holder: Option<Holder>,
    pub proxy: Option<Proxy>,
    pub failures: Vec<Issue>,
}
impl Edge {
    pub fn verified(&self) -> bool {
        self.failures.is_empty()
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Interval {
    pub item: Generation,
    pub kind: Kind,
    pub start_ms: u32,
    pub end_ms: Option<u32>,
    pub start_row: u64,
    pub end_row: Option<u64>,
    pub holder: Option<Holder>,
    pub proxy: Option<Proxy>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Terminal {
    pub kind: Kind,
    pub close_row: Option<u64>,
    pub time_ms: Option<u32>,
    pub phase: Option<RoundPhase>,
    pub buy_close: bool,
    pub money: Option<Money>,
    pub opening_reversal: Option<bool>,
}
impl Terminal {
    pub fn censored(self) -> bool {
        self.close_row.is_none()
    }
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub generation: Generation,
    pub weapon: &'static str,
    pub slot: u8,
    pub origin: Option<Holder>,
    pub purchase: Option<Purchase>,
    pub edges: Vec<Edge>,
    pub intervals: Vec<Interval>,
    pub terminal: Terminal,
    pub writes: Vec<Write>,
}
impl Item {
    pub fn at(&self, time_ms: u32) -> Option<&Interval> {
        let i = self.intervals.partition_point(|s| s.start_ms <= time_ms);
        self.intervals[..i]
            .last()
            .filter(|v| v.end_ms.is_none_or(|t| t > time_ms))
    }
}

#[derive(Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct History {
    pub items: Vec<Item>,
    pub pickups: Vec<Pickup>,
    pub releases: Vec<Release>,
    pub receipts: Vec<Receipt>,
    pub storage: Vec<Storage>,
    pub lifts: Vec<Lift>,
    pub pulls: Vec<Pull>,
    pub inputs: Vec<Input>,
    pub usable_targets: Vec<Write>,
    pub pulled_writes: Vec<Write>,
    pub origins: Vec<Origin>,
    pub hand_writes: Vec<Write>,
    pub refused: Vec<u64>,
    pub decoys: Vec<Generation>,
    pub gun_calls: usize,
    pub positive_slots: usize,
    pub departures: usize,
    pub input_coverage: Option<Result<InputSummary, InputTimelineError>>,
    pub life_error: Option<lives::Error>,
    pub combat_checked: bool,
}

//! Main-stream primary and sidearm custody. Query by the physical actor
//! generation, including through proxy changes and storage. Receipt, buyer,
//! payer, input and hand observations have independent evidence.
//!
//! Select [`crate::gameplay::review::Selection::items`] for the item ledger.
//! Add `item_inputs` for controller calls and `combat` for fatal release joins.
//! No item analytics are attached to the default match or economy readers.

mod capture;
mod index;
mod ledger;
mod lifts;
mod requests;
#[cfg(test)]
mod tests;

pub use super::counters::Position;
use super::{InputSummary, InputTimelineError, RoundPhase, lives};
pub(in crate::gameplay) use capture::{Builder, TargetCollector};

/// Opening and closing ordinals belong to the actor table. All other ordinals
/// refer to main fields except the explicitly named native event ordinal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Generation {
    pub guid: u32,
    pub opening: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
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

/// A missing write differs from a refused value. Zero is a valid explicit
/// reference clear or false flag. A storage marker has the value one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Write {
    pub position: Position,
    pub member: Member,
    pub value: Option<u32>,
}

impl Write {
    #[must_use]
    pub fn time_ms(self) -> u32 {
        self.position.source.time_ms
    }

    #[must_use]
    pub fn row(self) -> u64 {
        self.position.field_row_ordinal
    }

    #[must_use]
    pub fn actor(self) -> u32 {
        self.position.source.actor_net_guid
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Slot {
    pub body: u32,
    /// Zero is primary, one is sidearm.
    pub index: u8,
    pub binding: Write,
    pub contents: Write,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Pickup {
    pub first: Write,
    pub last_row: u64,
    /// Never default an omitted argument to false.
    pub dropped: Option<bool>,
    pub player: Option<u32>,
}

/// Separate witnesses for a gun call without a reciprocal slot receipt.
/// An absent or ambiguous witness stays unknown. Neither grants custody.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct UnconfirmedEvidence<'a> {
    pub call: &'a Pickup,
    /// Verified ground-to-flight transition with this exact call and restriction.
    pub relaunch: Option<&'a Edge>,
    /// The gun closed at the same millisecond as the lift clear and call.
    pub lift_at_close: Option<&'a Lift>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Input {
    pub position: Position,
    pub player: u32,
    pub body: u32,
    pub action: InputAction,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputAction {
    Relinquish(u32),
    ButtonSixPressed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Money {
    pub position: Position,
    pub previous: Position,
    /// Whole-component movement across two writes, never an item price.
    pub delta: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Purchase {
    pub buyer: u32,
    pub asset: u32,
    pub component: u32,
    pub registered: bool,
    pub buyer_row: u64,
    pub asset_row: u64,
    pub session: Option<bool>,
    pub transaction_source: Option<u8>,
    /// Only a unique teammate request can supply this separate link.
    pub payer: Option<u32>,
    pub fulfillment: Option<Position>,
    pub net: Option<Money>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Holder {
    pub body: u32,
    pub player: u32,
    pub slot: Slot,
    pub hand: Option<Write>,
}

impl Holder {
    #[must_use]
    pub fn in_hand(self, item: Generation) -> Option<bool> {
        Some(self.hand?.value? == item.guid)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Death {
    pub event_row: u64,
    pub time_ms: u32,
    pub hit_row: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub item: Generation,
    pub owner: Write,
    pub sender: Holder,
    pub phase: Option<RoundPhase>,
    pub target: Kind,
    pub restriction: Write,
    pub outgoing_slot: Slot,
    pub death: Option<Death>,
    /// Both repeated tag-8 calls are retained. A button is only a timing hint.
    pub inputs: Vec<Input>,
}

impl Release {
    pub fn relinquish(&self) -> impl Iterator<Item = &Input> {
        self.inputs.iter().filter(|i| {
            i.action == InputAction::Relinquish(self.item.guid)
                && i.position.source.time_ms == self.owner.time_ms()
        })
    }

    #[must_use]
    pub fn button(&self) -> bool {
        self.inputs
            .iter()
            .any(|i| i.action == InputAction::ButtonSixPressed)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Proxy {
    pub actor: Generation,
    pub kind: Kind,
    pub reference: Write,
    pub last_owner: Option<Write>,
    pub silent: Option<Write>,
    pub closed_ms: Option<u32>,
    pub close_row: Option<u64>,
    /// A pickup call without reciprocal body custody during a relaunch.
    pub relaunch_call: Option<Pickup>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Origin {
    pub position: Position,
    pub location: [f64; 3],
}

/// Independent passive fields in a checkpoint. A location can accompany
/// a null item. These observations cannot establish a lift or receipt.
#[derive(Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct SavedTargets {
    pub usable_targets: Vec<Write>,
    pub origins: Vec<Origin>,
    pub pulled_writes: Vec<Write>,
    pub refused: Vec<u64>,
}

/// Class of the live target of a checked telekinesis reference.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum LiftKind {
    Gun,
    Spike,
}

/// An ability's positive target write plus prior source and target evidence.
/// A pickup call at clear is a separate witness. Only a validated gun and
/// recipient slot can yield a [`Receipt`] via [`History::receipt_for_lift`].
#[derive(Debug, Clone, Copy, PartialEq)]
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
    /// Earlier, unique start vector in this exact packet. Never carried over.
    pub origin: Option<Origin>,
    pub target: Option<Write>,
    pub clear: Option<Write>,
    pub pickup: Option<Pickup>,
    /// Item lifetime end, separate from the passive's later clear.
    pub closed_ms: Option<u32>,
    pub close_row: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pull {
    pub item: Generation,
    pub ability: Generation,
    pub ground: Generation,
    pub body: u32,
    pub player: u32,
    pub start: Write,
    /// The transmitted start location, independent of the recipient.
    pub origin: Option<Origin>,
    pub target: Option<Write>,
    pub clear: Option<Write>,
    pub receipt_row: Option<u64>,
    pub ended_ms: Option<u32>,
    /// Independently verified flight after an interrupted pull. The passive
    /// may clear later within this flight. Does not imply a body interval.
    pub relaunch: Option<Generation>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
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
    /// Absence leaves the storage cycle incomplete even with a witnessed return.
    pub departure: Option<Slot>,
}

impl Storage {
    #[must_use]
    pub fn complete(&self) -> bool {
        self.departure.is_some() && self.returned.is_some()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    Ground,
    Air,
    Direct,
    Reland,
    Pull,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Relation {
    Same,
    Ally,
    Enemy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Replacement {
    None,
    Explicit,
    Unmarked,
    OldClose,
    Unconfirmed,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Receipt {
    pub item: Generation,
    pub route: Route,
    /// Index in [`History::releases`].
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
    /// Time at which ownership and the independent slot witness both exist.
    #[must_use]
    pub fn confirmed_ms(&self) -> u32 {
        self.holder.slot.contents.time_ms()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Unseen,
    Body,
    Flight,
    Ground,
    Zero,
    Pull,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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

#[derive(Debug, Clone, PartialEq, Eq)]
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
    #[must_use]
    pub fn verified(&self) -> bool {
        self.failures.is_empty()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Interval {
    pub item: Generation,
    pub kind: Kind,
    pub start_ms: u32,
    pub end_ms: Option<u32>,
    pub start_row: u64,
    /// A field row on a transition or an actor row on closure.
    pub end_row: Option<u64>,
    pub holder: Option<Holder>,
    pub proxy: Option<Proxy>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Terminal {
    /// Historical last Owner, even when a proxy was collected earlier.
    pub kind: Kind,
    pub close_row: Option<u64>,
    pub time_ms: Option<u32>,
    pub phase: Option<RoundPhase>,
    pub buy_close: bool,
    pub money: Option<Money>,
    /// A net credit equals the earlier net debit. No transaction is inferred.
    pub opening_reversal: Option<bool>,
}

impl Terminal {
    #[must_use]
    pub fn censored(self) -> bool {
        self.close_row.is_none()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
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
    /// Through-ms ownership in a half-open interval. A live pull spans the
    /// gap after ground close. A censored interval has no inferred endpoint.
    #[must_use]
    pub fn at(&self, time_ms: u32) -> Option<&Interval> {
        let stop = self.intervals.partition_point(|s| s.start_ms <= time_ms);
        self.intervals
            .get(stop.checked_sub(1)?)
            .filter(|s| s.end_ms.is_none_or(|t| time_ms < t))
    }
}

#[derive(Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct History {
    pub items: Vec<Item>,
    /// Includes non-gun calls. Only fully verified transfers reach receipts.
    pub pickups: Vec<Pickup>,
    pub releases: Vec<Release>,
    pub receipts: Vec<Receipt>,
    pub storage: Vec<Storage>,
    /// Live gun and Spike targets in physical order.
    pub lifts: Vec<Lift>,
    /// Gun lifts with independent ground and attachment evidence.
    pub pulls: Vec<Pull>,
    pub inputs: Vec<Input>,
    /// Includes independently targeted map objects, with no receipt implied.
    pub usable_targets: Vec<Write>,
    /// All passive references, including clears and non-gun targets.
    pub pulled_writes: Vec<Write>,
    /// All checked start locations, independent of a subsequent handoff.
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

impl History {
    #[must_use]
    pub fn item(&self, generation: Generation) -> Option<&Item> {
        self.items.iter().find(|s| s.generation == generation)
    }

    pub fn for_player(&self, player: u32) -> impl Iterator<Item = &Receipt> {
        self.receipts
            .iter()
            .filter(move |p| p.holder.player == player)
    }

    pub fn for_item(&self, generation: Generation) -> impl Iterator<Item = &Receipt> {
        self.receipts.iter().filter(move |p| p.item == generation)
    }

    /// Items recording this purchasing player. This includes starts and
    /// grants where no monetary debit can be established.
    pub fn by_buyer(&self, player: u32) -> impl Iterator<Item = &Item> {
        self.items
            .iter()
            .filter(move |s| s.purchase.is_some_and(|p| p.buyer == player))
    }

    /// Only independently matched teammate requests name a payer.
    pub fn by_request_payer(&self, player: u32) -> impl Iterator<Item = &Item> {
        self.items
            .iter()
            .filter(move |s| s.purchase.is_some_and(|p| p.payer == Some(player)))
    }

    /// Includes releases followed by no verified pickup.
    pub fn releases_by(&self, player: u32) -> impl Iterator<Item = &Release> {
        self.releases
            .iter()
            .filter(move |r| r.sender.player == player)
    }

    /// Outgoing item from the recipient's slot. The incoming item's
    /// release remains independently accessible through `receipt.release`.
    #[must_use]
    pub fn replacement_release(&self, receipt: &Receipt) -> Option<&Release> {
        let old = receipt.previous_item?;
        if !matches!(
            receipt.replacement,
            Replacement::Explicit | Replacement::Unmarked
        ) || !self.receipts.contains(receipt)
        {
            return None;
        }
        let holder = receipt.holder;
        index::one(self.releases_by(holder.player).filter(|r| {
            r.item.guid == old
                && r.owner.time_ms() == receipt.owner.time_ms()
                && r.sender.body == holder.body
                && r.sender.slot.index == holder.slot.index
                && r.outgoing_slot.binding == holder.slot.binding
        }))
    }

    pub fn held_at(&self, player: u32, ms: u32) -> impl Iterator<Item = &Item> {
        self.items.iter().filter(move |s| {
            s.at(ms)
                .and_then(|v| v.holder)
                .is_some_and(|h| h.player == player)
        })
    }

    /// Last transmitted hand field through the given millisecond.
    #[must_use]
    pub fn hand_evidence(&self, body: u32, ms: u32) -> Option<Write> {
        let end = self.hand_writes.partition_point(|w| w.time_ms() <= ms);
        let mut legacy = None;
        for &w in self.hand_writes[..end]
            .iter()
            .rev()
            .filter(|w| w.actor() == body)
        {
            if w.member == Member::Hand {
                return Some(w);
            }
            legacy.get_or_insert(w);
        }
        legacy
    }

    pub fn equipped_at(&self, player: u32, ms: u32) -> impl Iterator<Item = &Item> {
        self.held_at(player, ms).filter(move |item| {
            item.at(ms)
                .and_then(|s| s.holder)
                .and_then(|h| self.hand_evidence(h.body, ms))
                .and_then(|w| w.value)
                == Some(item.generation.guid)
        })
    }

    /// Each positive reference with a verified prior reciprocal caster.
    pub fn lifts_by(&self, player: u32) -> impl Iterator<Item = &Lift> {
        self.lifts.iter().filter(move |p| p.player == player)
    }

    /// A matching pickup call alone is insufficient for gun custody.
    #[must_use]
    pub fn receipt_for_lift(&self, lift: &Lift) -> Option<&Receipt> {
        if lift.kind != LiftKind::Gun {
            return None;
        }
        index::one(self.for_item(lift.item).filter(|r| {
            r.pull
                .is_some_and(|p| p.start == lift.start && p.ability == lift.ability)
                && r.holder.player == lift.player
                && r.holder.body == lift.body
        }))
    }

    pub fn complete_storage(&self) -> impl Iterator<Item = &Storage> {
        self.storage.iter().filter(|s| s.complete())
    }

    pub fn unconfirmed(&self) -> impl Iterator<Item = &Pickup> {
        let guns = self
            .items
            .iter()
            .map(|s| s.generation.guid)
            .collect::<std::collections::BTreeSet<_>>();
        let called = self
            .receipts
            .iter()
            .map(|s| s.pickup.first.row())
            .collect::<std::collections::BTreeSet<_>>();
        self.pickups.iter().filter(move |p| {
            p.first.value.is_some_and(|g| guns.contains(&g)) && !called.contains(&p.first.row())
        })
    }

    /// Explain calls in [`Self::unconfirmed`] order. Never assign the evidence
    /// of a later receipt on the same item to the earlier call.
    pub fn unconfirmed_evidence(&self) -> impl Iterator<Item = UnconfirmedEvidence<'_>> {
        use std::collections::BTreeMap;

        let mut flights = BTreeMap::new();
        let mut closing = BTreeMap::new();
        for item in &self.items {
            if let (Some(row), Some(ms)) = (item.terminal.close_row, item.terminal.time_ms) {
                closing.insert(item.generation, (row, ms));
            }
            for edge in &item.edges {
                let Some(call) = edge.proxy.and_then(|p| p.relaunch_call) else {
                    continue;
                };
                if edge.verified()
                    && edge.item == item.generation
                    && call.first.value == Some(edge.item.guid)
                    && edge.before == Kind::Ground
                    && edge.after == Kind::Flight
                {
                    flights
                        .entry(call.first.row())
                        .and_modify(|v| *v = None)
                        .or_insert(Some(edge));
                }
            }
        }
        let mut lifts = BTreeMap::new();
        for lift in &self.lifts {
            let (Some(call), Some(clear), Some(row)) = (lift.pickup, lift.clear, lift.close_row)
            else {
                continue;
            };
            let ms = call.first.time_ms();
            if lift.kind == LiftKind::Gun
                && call.first.value == Some(lift.item.guid)
                && clear.time_ms() == ms
                && lift.closed_ms == Some(ms)
                && closing.get(&lift.item) == Some(&(row, ms))
            {
                lifts
                    .entry(call.first.row())
                    .and_modify(|v| *v = None)
                    .or_insert(Some(lift));
            }
        }
        self.unconfirmed().map(move |call| {
            let row = call.first.row();
            UnconfirmedEvidence {
                call,
                relaunch: flights
                    .get(&row)
                    .copied()
                    .flatten()
                    .filter(|e| e.proxy.and_then(|p| p.relaunch_call).as_ref() == Some(call)),
                lift_at_close: lifts
                    .get(&row)
                    .copied()
                    .flatten()
                    .filter(|l| l.pickup.as_ref() == Some(call)),
            }
        })
    }
}

//! Spike ownership, proxy changes and positive inventory evidence. Actor
//! events and fields share a packet key, but no common row order within it.

use std::collections::BTreeMap;
use std::sync::Arc;

use super::{MatchError, Roster, RoundStart};
use crate::gameplay::{BodyClaim, identity::checked_guid};
use crate::groups::ARES_INVENTORY;
use crate::{ActorRecord, FieldRecord};

const BOMB: &str = "/Game/Equippables/Bomb/BombEquippable.BombEquippable_C";
const GROUND: &str = "/Game/Weapons/WeaponPickups/EquippableGroundPickup.EquippableGroundPickup_C";
const PROJECTILE: &str =
    "/Game/Weapons/WeaponPickups/EquippablePickupProjectile.EquippablePickupProjectile_C";
const PROXY: &str =
    "/Game/Characters/AggroBot/S0/Ability_Q/Pawn_Aggrobot_SeekerNade.Pawn_Aggrobot_SeekerNade_C";

/// A pawn with one identified PlayerState in the whole-match roster.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct SpikeCarrier {
    pub pawn_net_guid: u32,
    pub player_state_net_guid: u32,
    /// True when a later nonzero SpawnedCharacter replaced this body.
    pub earlier_body: bool,
}

/// What the replicated Owner establishes at the start of an interval.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum SpikeHolder {
    Player(SpikeCarrier),
    /// The measured proxy's latest actor-level Instigator identifies a pawn.
    Proxy {
        carrier: SpikeCarrier,
        instigator_field_row: u64,
    },
    /// A ground pickup or a pickup projectile.
    Loose,
    Unknown,
}

impl SpikeHolder {
    /// Identified carrier, direct or via the proxy.
    #[must_use]
    pub const fn carrier(self) -> Option<SpikeCarrier> {
        match self {
            Self::Player(carrier) | Self::Proxy { carrier, .. } => Some(carrier),
            Self::Loose | Self::Unknown => None,
        }
    }
}

/// Observation that starts an interval. Each value is a physical row ordinal
/// in fields (Owner and Instigator) or actors (open and close).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum CustodySource {
    Owner(u64),
    Instigator(u64),
    ActorOpen(u64),
    ActorClose(u64),
}

/// One Owner write or a change to its proxy's carrier. Intervals retain
/// timestamp ties, including zero durations. An absent end stays open.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct CustodyInterval {
    pub bomb_net_guid: u32,
    pub owner_net_guid: u32,
    pub owner_field_row: u64,
    /// Class path observed anywhere in the actor stream. A later frame's
    /// class alone cannot establish a loose pickup at this interval's start.
    pub owner_class: Option<Arc<str>>,
    pub holder: SpikeHolder,
    pub source: CustodySource,
    pub packet_id: u32,
    pub from_ms: u32,
    pub to_ms: Option<u32>,
    /// Latest native roundStarted at or before the start, with ties in file order.
    pub round_number: Option<u32>,
    /// An explicit CurrentEquippable or NewCurrentEquippable write on the
    /// owner names this Spike within the inclusive millisecond interval.
    /// False means no such observation, even if the Spike may have been held.
    pub in_hand: bool,
    /// A selection inside the half-open interval in packet and field
    /// order, or the last selection earlier in the opening millisecond if
    /// still current. Clears and other items supersede earlier selections.
    /// This independent witness leaves the v1 `in_hand` flag unchanged.
    pub selection_field_row: Option<u64>,
}

impl CustodyInterval {
    /// Whether this interval has an [ordered inventory witness](Self::selection_field_row).
    #[must_use]
    pub const fn ordered_in_hand(&self) -> bool {
        self.selection_field_row.is_some()
    }
}

/// Main-stream ownership, sorted by start time then Spike actor GUID.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct SpikeCustody {
    pub intervals: Vec<CustodyInterval>,
    pub owner_writes: u64,
    /// Inventory writes naming a Spike with an observed Owner write.
    pub inventory_writes: u64,
}

impl SpikeCustody {
    /// Look up a carrier at an Event timestamp. Both sides of a transition
    /// must agree on the Spike, owner and pawn. A terminal close at the same
    /// time is ambiguous. Repeated identical ownership returns the last row.
    #[must_use]
    pub fn carrier_at(&self, time_ms: u32) -> Option<&CustodyInterval> {
        self.carrier_index_at(time_ms).map(|i| &self.intervals[i])
    }

    pub(crate) fn carrier_index_at(&self, time_ms: u32) -> Option<usize> {
        let mut key = None;
        let mut last = None;
        for (i, row) in self.intervals.iter().enumerate() {
            if row.from_ms > time_ms {
                break;
            }
            if row.to_ms.is_some_and(|end| end < time_ms) {
                continue;
            }
            let current = (row.bomb_net_guid, row.owner_net_guid, row.holder.carrier()?);
            if *key.get_or_insert(current) != current {
                return None;
            }
            last = (row.to_ms != Some(time_ms)).then_some(i);
        }
        last
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Position {
    time: u32,
    packet: u32,
    rank: u8,
    row: u64,
}

#[derive(Clone, Copy)]
struct Change {
    time_ms: u32,
    packet: u32,
    source: CustodySource,
    target: u32,
}

impl Change {
    // Actor opens precede fields in their packet. Closes follow them.
    fn order(&self) -> Position {
        let (rank, row) = match self.source {
            CustodySource::ActorOpen(row) => (0, row),
            CustodySource::Owner(row) | CustodySource::Instigator(row) => (1, row),
            CustodySource::ActorClose(row) => (2, row),
        };
        Position {
            time: self.time_ms,
            packet: self.packet,
            rank,
            row,
        }
    }
}

struct Equip {
    at: Position,
    next: Option<Position>,
}

fn inventory_evidence(
    held: &[Equip],
    from: Position,
    end: Option<Position>,
) -> (bool, Option<u64>) {
    let first_ms = held.partition_point(|w| w.at.time < from.time);
    let inclusive = held
        .get(first_ms)
        .is_some_and(|w| end.is_none_or(|e| w.at.time <= e.time));

    let first = held.partition_point(|w| w.at < from);
    let prior = held[..first]
        .last()
        .filter(|w| w.at.time == from.time && w.next.is_none_or(|p| p >= from));
    let witness = prior.or_else(|| held.get(first).filter(|w| end.is_none_or(|e| w.at < e)));
    (inclusive, witness.map(|w| w.at.row))
}

struct ActorEvent {
    actor: u32,
    class: Option<Arc<str>>,
    event: &'static str,
    channel: u32,
    packet: u32,
    time_ms: u32,
    ordinal: u64,
}

#[derive(Default)]
pub(super) struct Builder {
    pub(super) fold_wakes: bool,
    owners: BTreeMap<u32, Vec<Change>>,
    proxies: BTreeMap<u32, Vec<Change>>,
    actors: Vec<ActorEvent>,
    inventory: BTreeMap<u32, Vec<(Position, u32)>>,
}

fn reference(field: &FieldRecord, declared: bool) -> Result<u32, MatchError> {
    if !declared || field.actor_net_guid == 0 || field.actor_net_guid & 1 != 0 {
        return Err(MatchError::Custody);
    }
    checked_guid(field)
        .ok()
        .filter(|&id| {
            id & 1 == 0 && id != field.actor_net_guid && Some(id) != field.object_net_guid
        })
        .ok_or(MatchError::Custody)
}

impl Builder {
    pub fn actor(&mut self, row: &ActorRecord, ordinal: u64) {
        self.actors.push(ActorEvent {
            actor: row.actor_net_guid,
            class: row.class_path.clone(),
            event: row.event,
            channel: row.channel_index,
            packet: row.packet_id,
            time_ms: row.time_ms,
            ordinal,
        });
    }

    pub fn field(&mut self, field: &FieldRecord, ordinal: u64) -> Result<(), MatchError> {
        let actor = field.actor_net_guid;
        let crc = field.compatible_checksum;
        let (log, source, declared) = match (field.group_path.as_ref(), field.field_name.as_deref())
        {
            (BOMB, Some("Owner")) => (
                &mut self.owners,
                CustodySource::Owner(ordinal),
                field.handle == 11 && crc == Some(1_022_089_157),
            ),
            (PROXY, Some("Instigator")) => (
                &mut self.proxies,
                CustodySource::Instigator(ordinal),
                field.handle == 13 && crc == Some(220_456_479),
            ),
            (ARES_INVENTORY, Some(name @ ("CurrentEquippable" | "NewCurrentEquippable"))) => {
                let valid = matches!(
                    (name, field.handle, crc),
                    ("CurrentEquippable", 28..=30, Some(1_729_235_497))
                        | ("NewCurrentEquippable", 21..=22, Some(3_387_035_138))
                ) && field
                    .object_net_guid
                    .is_some_and(|id| id != 0 && id & 1 == 0 && id != actor);
                let item = reference(field, valid)?;
                let at = Position {
                    time: field.time_ms,
                    packet: field.packet_id,
                    rank: 1,
                    row: ordinal,
                };
                self.inventory.entry(actor).or_default().push((at, item));
                return Ok(());
            }
            _ => return Ok(()),
        };
        let target = reference(field, declared && field.object_net_guid.is_none())?;
        log.entry(actor).or_default().push(Change {
            time_ms: field.time_ms,
            packet: field.packet_id,
            source,
            target,
        });
        Ok(())
    }

    pub fn finish(
        self,
        roster: &Roster,
        starts: &[RoundStart],
    ) -> Result<SpikeCustody, MatchError> {
        let mut custody = SpikeCustody::default();
        if self.owners.is_empty() {
            return Ok(custody);
        }
        let actors = related_actors(&self.owners, self.actors, self.proxies, self.fold_wakes)?;
        let mut inventory = BTreeMap::<_, Vec<_>>::new();
        for (actor, mut writes) in self.inventory {
            writes.sort_unstable_by_key(|&(at, _)| at);
            for (i, &(at, item)) in writes.iter().enumerate() {
                if self.owners.contains_key(&item) {
                    let next = writes.get(i + 1).map(|&(at, _)| at);
                    inventory
                        .entry((item, actor))
                        .or_default()
                        .push(Equip { at, next });
                    custody.inventory_writes += 1;
                }
            }
        }
        for (bomb, mut log) in self.owners {
            log.sort_unstable_by_key(Change::order);
            let close = actors[&bomb].bomb_close(&log)?;
            custody.owner_writes += log.len() as u64;
            for (i, &owner) in log.iter().enumerate() {
                let held = inventory
                    .get(&(bomb, owner.target))
                    .map_or(&[][..], Vec::as_slice);
                let mut span = Span {
                    intervals: &mut custody.intervals,
                    owner,
                    bomb,
                    actor: &actors[&owner.target],
                    starts,
                    held,
                };
                span.append(roster, log.get(i + 1), close);
            }
        }
        custody
            .intervals
            .sort_by_key(|row| (row.from_ms, row.bomb_net_guid));
        Ok(custody)
    }
}

#[derive(Default)]
struct Actor {
    class: Option<Arc<str>>,
    first_named_open: Option<Position>,
    changes: Vec<Change>,
    lifetime: Lifetime,
}

#[derive(Default)]
struct Lifetime {
    channel: Option<u32>,
    dormant: bool,
    last: Option<(u32, u32)>,
}

impl Lifetime {
    // Only a wake can continue the lifetime on a different channel.
    fn is_wake(&mut self, e: &ActorEvent) -> Result<bool, MatchError> {
        if self
            .last
            .is_some_and(|(ms, packet)| e.time_ms < ms || e.packet < packet)
        {
            return Err(MatchError::Custody);
        }
        self.last = Some((e.time_ms, e.packet));
        let mut wake = false;
        match e.event {
            "open" if self.channel.is_none() || self.dormant => {
                if e.class.as_deref().is_none_or(str::is_empty) {
                    return Err(MatchError::Custody);
                }
                wake = self.dormant;
                self.channel = Some(e.channel);
                self.dormant = false;
            }
            "dormant" if !self.dormant && self.channel == Some(e.channel) => self.dormant = true,
            "close" if self.channel == Some(e.channel) => {
                self.channel = None;
                self.dormant = false;
            }
            _ => return Err(MatchError::Custody),
        }
        Ok(wake)
    }
}

// Actor and inventory observations can precede the first Owner. Index
// only the GUIDs used by this replay's ownership chains.
fn related_actors(
    owners: &BTreeMap<u32, Vec<Change>>,
    events: Vec<ActorEvent>,
    mut proxies: BTreeMap<u32, Vec<Change>>,
    fold_wakes: bool,
) -> Result<BTreeMap<u32, Actor>, MatchError> {
    let mut actors = BTreeMap::new();
    for (&bomb, log) in owners {
        actors.entry(bomb).or_insert_with(Actor::default);
        for owner in log {
            if owners.contains_key(&owner.target) {
                return Err(MatchError::Custody);
            }
            actors.entry(owner.target).or_default();
        }
    }
    for event in events {
        if let Some(actor) = actors.get_mut(&event.actor) {
            actor.record(event, fold_wakes)?;
        }
    }
    for (&id, actor) in &mut actors {
        if let Some(writes) = proxies.remove(&id) {
            actor.add_instigators(writes)?;
        } else if actor.class.as_deref() == Some(PROXY) {
            // Opens and closes alone never establish a carrier.
            actor.changes.clear();
        }
    }
    Ok(actors)
}

impl Actor {
    fn record(&mut self, event: ActorEvent, fold_wakes: bool) -> Result<(), MatchError> {
        let named = event.class.as_ref().filter(|s| !s.is_empty());
        if let Some(class) = named {
            if self.class.as_ref().is_some_and(|c| c != class) {
                return Err(MatchError::Custody);
            }
            self.class.get_or_insert_with(|| Arc::clone(class));
        }
        if fold_wakes
            && matches!(self.class.as_deref(), Some(BOMB | PROXY))
            && self.lifetime.is_wake(&event)?
        {
            return Ok(());
        }
        let source = match event.event {
            "open" => CustodySource::ActorOpen(event.ordinal),
            "close" => CustodySource::ActorClose(event.ordinal),
            _ => return Ok(()),
        };
        let change = Change {
            time_ms: event.time_ms,
            packet: event.packet,
            source,
            target: 0,
        };
        if named.is_some() && event.event == "open" {
            self.first_named_open.get_or_insert_with(|| change.order());
        }
        self.changes.push(change);
        Ok(())
    }

    fn pickup_known_at(&self, owner: Change) -> bool {
        let Some(open) = self.first_named_open else {
            return false;
        };
        if open.time <= owner.time_ms && open.packet <= owner.packet {
            return true;
        }
        // One later open in this frame can identify the pickup class.
        open.time == owner.time_ms
            && self.changes.first().is_some_and(|c| c.order() == open)
            && self.changes.get(1).is_none_or(|c| c.time_ms > open.time)
    }

    // Every measured Spike has one actor lifetime. It may still be open
    // at end of stream. Do not combine writes from recycled GUIDs.
    fn bomb_close(&self, log: &[Change]) -> Result<Option<Change>, MatchError> {
        let (open, rest) = self.changes.split_first().ok_or(MatchError::Custody)?;
        if self.class.as_deref() != Some(BOMB)
            || !matches!(open.source, CustodySource::ActorOpen(_))
            || log.first().is_none_or(|c| c.order() <= open.order())
        {
            return Err(MatchError::Custody);
        }
        match rest {
            [] => Ok(None),
            [close]
                if matches!(close.source, CustodySource::ActorClose(_))
                    && log.last().is_some_and(|c| c.order() < close.order()) =>
            {
                Ok(Some(*close))
            }
            _ => Err(MatchError::Custody),
        }
    }

    fn add_instigators(&mut self, writes: Vec<Change>) -> Result<(), MatchError> {
        if self.class.as_deref() != Some(PROXY) {
            return Err(MatchError::Custody);
        }
        self.changes.extend(writes);
        self.changes.sort_unstable_by_key(Change::order);
        let mut open = false;
        for change in &self.changes {
            match change.source {
                CustodySource::ActorOpen(_) => open = true,
                CustodySource::ActorClose(_) => open = false,
                CustodySource::Instigator(_) if open => {}
                _ => return Err(MatchError::Custody),
            }
        }
        Ok(())
    }
}

fn carrier(roster: &Roster, pawn_net_guid: u32) -> Option<SpikeCarrier> {
    let (state, earlier_body) = match roster.body(pawn_net_guid) {
        BodyClaim::Earlier(p) => (p, true),
        BodyClaim::LastNonzero(p) => (p, false),
        _ => return None,
    };
    Some(SpikeCarrier {
        pawn_net_guid,
        player_state_net_guid: state.player_state_net_guid,
        earlier_body,
    })
}

fn proxy_holder(roster: &Roster, update: &Change) -> SpikeHolder {
    if let CustodySource::Instigator(row) = update.source {
        if let Some(carrier) = carrier(roster, update.target) {
            return SpikeHolder::Proxy {
                carrier,
                instigator_field_row: row,
            };
        }
    }
    SpikeHolder::Unknown
}

struct Span<'a> {
    intervals: &'a mut Vec<CustodyInterval>,
    bomb: u32,
    owner: Change,
    actor: &'a Actor,
    starts: &'a [RoundStart],
    held: &'a [Equip],
}

impl Span<'_> {
    fn append(&mut self, roster: &Roster, next: Option<&Change>, close: Option<Change>) {
        let changes = &self.actor.changes;
        let mut from = self.owner;
        let mut holder = SpikeHolder::Unknown;
        match self.actor.class.as_deref() {
            Some(GROUND | PROJECTILE) => {
                if self.actor.pickup_known_at(self.owner) {
                    holder = SpikeHolder::Loose;
                }
            }
            Some(PROXY) => {
                let i = changes.partition_point(|c| c.order() <= self.owner.order());
                if let Some(latest) = changes[..i].last() {
                    holder = proxy_holder(roster, latest);
                }
                for change in &changes[i..] {
                    if next.is_some_and(|n| change.order() >= n.order())
                        || close.is_some_and(|c| {
                            (change.time_ms, change.packet) > (c.time_ms, c.packet)
                        })
                    {
                        break;
                    }
                    let updated = proxy_holder(roster, change);
                    if updated.carrier() != holder.carrier() {
                        self.push(from, holder, Some(*change));
                        from = *change;
                        holder = updated;
                    }
                }
            }
            _ => {
                if let Some(player) = carrier(roster, self.owner.target) {
                    holder = SpikeHolder::Player(player);
                }
            }
        }
        self.push(from, holder, next.copied().or(close));
    }

    fn push(&mut self, from: Change, holder: SpikeHolder, end: Option<Change>) {
        let t = from.time_ms;
        let i = self.starts.partition_point(|s| s.time_ms <= t);
        let (in_hand, selection_field_row) =
            inventory_evidence(self.held, from.order(), end.map(|c| c.order()));
        let CustodySource::Owner(owner_field_row) = self.owner.source else {
            unreachable!("the ownership log contains only Owner writes");
        };
        self.intervals.push(CustodyInterval {
            bomb_net_guid: self.bomb,
            owner_net_guid: self.owner.target,
            owner_field_row,
            owner_class: self.actor.class.clone(),
            holder,
            source: from.source,
            packet_id: from.packet,
            from_ms: t,
            to_ms: end.map(|c| c.time_ms),
            round_number: self.starts[..i].last().map(|s| s.round_number),
            in_hand,
            selection_field_row,
        });
    }
}

#[cfg(test)]
mod tests;

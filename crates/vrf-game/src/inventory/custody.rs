#![forbid(unsafe_code)]

//! Spike custody is a sequence of half-open intervals. Owner rows determine
//! the outer spans. Changes in the proxy's instigator can split a span.
use crate::{
    BodyClaim, MatchError, Roster, RoundStart,
    groups::INVENTORY,
    identity::checked_guid,
    ledger::{ActorChange, Edge},
};
use MatchError::Custody as Invalid;
use std::{collections::BTreeMap, sync::Arc};
use vrf_records::{FieldRecord, FxHashMap};

pub(crate) const EQUIPPABLE: &str = "/Game/Equippables/Bomb/BombEquippable.BombEquippable_C";
pub(crate) const GROUND: &str =
    "/Game/Weapons/WeaponPickups/EquippableGroundPickup.EquippableGroundPickup_C";
pub(crate) const PROJECTILE: &str =
    "/Game/Weapons/WeaponPickups/EquippablePickupProjectile.EquippablePickupProjectile_C";
pub(crate) const PROXY: &str =
    "/Game/Characters/AggroBot/S0/Ability_Q/Pawn_Aggrobot_SeekerNade.Pawn_Aggrobot_SeekerNade_C";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct SpikeCarrier {
    pub pawn_net_guid: u32,
    pub player_state_net_guid: u32,
    pub earlier_body: bool,
}

impl SpikeCarrier {
    fn resolve(roster: &Roster, pawn_net_guid: u32) -> Option<Self> {
        let (player, earlier_body) = match roster.body(pawn_net_guid) {
            BodyClaim::Earlier(p) => (p, true),
            BodyClaim::LastNonzero(p) => (p, false),
            _ => return None,
        };
        Some(Self {
            pawn_net_guid,
            player_state_net_guid: player.player_state_net_guid,
            earlier_body,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum SpikeHolder {
    Player(SpikeCarrier),
    Proxy {
        carrier: SpikeCarrier,
        instigator_field_row: u64,
    },
    Loose,
    Unknown,
}

impl SpikeHolder {
    pub const fn carrier(self) -> Option<SpikeCarrier> {
        match self {
            Self::Player(value) | Self::Proxy { carrier: value, .. } => Some(value),
            _ => None,
        }
    }

    fn proxy(roster: &Roster, change: Change) -> Self {
        match change.source {
            CustodySource::Instigator(instigator_field_row) => {
                SpikeCarrier::resolve(roster, change.target).map_or(Self::Unknown, |carrier| {
                    Self::Proxy {
                        carrier,
                        instigator_field_row,
                    }
                })
            }
            _ => Self::Unknown,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum CustodySource {
    Owner(u64),
    Instigator(u64),
    ActorOpen(u64),
    ActorClose(u64),
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct CustodyInterval {
    pub bomb_net_guid: u32,
    pub owner_net_guid: u32,
    pub owner_field_row: u64,
    pub owner_class: Option<Arc<str>>,
    pub holder: SpikeHolder,
    pub source: CustodySource,
    pub packet_id: u32,
    pub from_ms: u32,
    pub to_ms: Option<u32>,
    pub round_number: Option<u32>,
    pub in_hand: bool,
    pub selection_field_row: Option<u64>,
}

impl CustodyInterval {
    pub const fn ordered_in_hand(&self) -> bool {
        self.selection_field_row.is_some()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct SpikeCustody {
    pub intervals: Vec<CustodyInterval>,
    pub owner_writes: u64,
    pub inventory_writes: u64,
}

impl SpikeCustody {
    pub fn carrier_at(&self, time_ms: u32) -> Option<&CustodyInterval> {
        self.intervals.get(self.carrier_index_at(time_ms)?)
    }

    /// A boundary touching two different holders cannot identify one carrier.
    pub fn carrier_index_at(&self, time_ms: u32) -> Option<usize> {
        let mut agreement = None;
        let mut result = None;
        for (i, span) in self
            .intervals
            .iter()
            .enumerate()
            .take_while(|(_, s)| s.from_ms <= time_ms)
        {
            if span.to_ms.is_some_and(|end| end < time_ms) {
                continue;
            }
            let key = (
                span.bomb_net_guid,
                span.owner_net_guid,
                span.holder.carrier()?,
            );
            if agreement.replace(key).is_some_and(|old| old != key) {
                return None;
            }
            result = (span.to_ms != Some(time_ms)).then_some(i);
        }
        result
    }
}

// Rank orders actor opens, field writes, then actor closes in one packet.
#[derive(Clone, Copy, PartialOrd, Ord, PartialEq, Eq)]
struct At {
    time: u32,
    packet: u32,
    rank: u8,
    row: u64,
}

// A selection is always a field write. Keep its rank implicit until a
// selected Spike (or its successor) needs an interval boundary.
#[derive(Clone, Copy, PartialOrd, Ord, PartialEq, Eq)]
struct Selection {
    time: u32,
    packet: u32,
    row: u64,
    item: u32,
}

impl Selection {
    fn at(&self) -> At {
        At {
            time: self.time,
            packet: self.packet,
            row: self.row,
            rank: 1,
        }
    }
}

#[derive(Clone, Copy)]
struct Change {
    at: At,
    source: CustodySource,
    target: u32,
}

fn reference(row: &FieldRecord) -> Result<u32, MatchError> {
    let guid = checked_guid(row).map_err(|_| Invalid)?;
    if row.actor_net_guid == 0
        || row.actor_net_guid % 2 != 0
        || guid % 2 != 0
        || guid == row.actor_net_guid
        || row.object_net_guid == Some(guid)
    {
        return Err(Invalid);
    }
    Ok(guid)
}

#[derive(Default)]
pub(crate) struct Possession {
    pub fold_wakes: bool,
    owners: BTreeMap<u32, Vec<Change>>,
    instigators: BTreeMap<u32, Vec<Change>>,
    selections: FxHashMap<u32, Vec<Selection>>,
}

impl Possession {
    pub fn field(&mut self, row: &FieldRecord, ordinal: u64) -> Result<(), MatchError> {
        let id = row.actor_net_guid;
        let at = At {
            time: row.time_ms,
            packet: row.packet_id,
            rank: 1,
            row: ordinal,
        };
        let key = (row.handle, row.compatible_checksum);
        let (table, source, expected) = match (row.group_path.as_ref(), row.field_name.as_deref()) {
            (EQUIPPABLE, Some("Owner")) => (
                &mut self.owners,
                CustodySource::Owner(ordinal),
                (11, Some(1022089157)),
            ),
            (PROXY, Some("Instigator")) => (
                &mut self.instigators,
                CustodySource::Instigator(ordinal),
                (13, Some(220456479)),
            ),
            (INVENTORY, Some(name @ ("CurrentEquippable" | "NewCurrentEquippable"))) => {
                if !matches!(
                    (name, key),
                    ("CurrentEquippable", (28..=30, Some(1729235497)))
                        | ("NewCurrentEquippable", (21..=22, Some(3387035138)))
                ) || !row
                    .object_net_guid
                    .is_some_and(|obj| obj != 0 && obj % 2 == 0 && obj != id)
                {
                    return Err(Invalid);
                }
                self.selections.entry(id).or_default().push(Selection {
                    time: at.time,
                    packet: at.packet,
                    row: ordinal,
                    item: reference(row)?,
                });
                return Ok(());
            }
            _ => return Ok(()),
        };
        if row.object_net_guid.is_some() || key != expected {
            return Err(Invalid);
        }
        table.entry(id).or_default().push(Change {
            at,
            source,
            target: reference(row)?,
        });
        Ok(())
    }

    pub fn finish(
        self,
        log: &[ActorChange],
        roster: &Roster,
        starts: &[RoundStart],
    ) -> Result<SpikeCustody, MatchError> {
        let mut result = SpikeCustody::default();
        if self.owners.is_empty() {
            return Ok(result);
        }
        let mut relevant = FxHashMap::<u32, Actor>::default();
        for (&bomb, changes) in &self.owners {
            relevant.entry(bomb).or_default();
            for change in changes {
                if self.owners.contains_key(&change.target) {
                    return Err(Invalid);
                }
                relevant.entry(change.target).or_default();
            }
        }
        for (ordinal, row) in log.iter().enumerate() {
            if let Some(actor) = relevant.get_mut(&row.id) {
                actor.apply(row, ordinal as u64, self.fold_wakes)?;
            }
        }
        let mut instigators = self.instigators;
        for (&id, actor) in &mut relevant {
            actor.merge(instigators.remove(&id))?;
        }
        let mut selected = FxHashMap::<_, Vec<Equip>>::default();
        for (id, mut writes) in self.selections {
            writes.sort_unstable();
            for (i, write) in writes.iter().enumerate() {
                if self.owners.contains_key(&write.item) {
                    selected.entry((write.item, id)).or_default().push(Equip {
                        at: write.at(),
                        until: writes.get(i + 1).map(Selection::at),
                    });
                    result.inventory_writes += 1;
                }
            }
        }
        for (bomb, mut owners) in self.owners {
            owners.sort_unstable_by_key(|c| c.at);
            let close = relevant[&bomb].end(&owners)?;
            result.owner_writes += owners.len() as u64;
            for (i, &owner) in owners.iter().enumerate() {
                let held = selected
                    .get(&(bomb, owner.target))
                    .map_or(&[][..], Vec::as_slice);
                let context = Context {
                    bomb,
                    owner,
                    actor: &relevant[&owner.target],
                    held,
                    starts,
                    roster,
                };
                context.split(&mut result.intervals, owners.get(i + 1).copied(), close);
            }
        }
        result
            .intervals
            .sort_by_key(|row| (row.from_ms, row.bomb_net_guid));
        Ok(result)
    }
}

#[derive(Default)]
struct Actor {
    class: Option<Arc<str>>,
    first: Option<At>,
    changes: Vec<Change>,
    last: Option<(u32, u32)>,
    channel: Option<u32>,
    asleep: bool,
}

impl Actor {
    fn apply(&mut self, row: &ActorChange, ordinal: u64, fold: bool) -> Result<(), MatchError> {
        let named = row.class.as_ref().filter(|s| !s.is_empty());
        if let Some(class) = named {
            if self.class.get_or_insert_with(|| class.clone()) != class {
                return Err(Invalid);
            }
        }
        let (time, packet) = row.point;
        if fold && matches!(self.class.as_deref(), Some(EQUIPPABLE | PROXY)) {
            if self
                .last
                .replace(row.point)
                .is_some_and(|(t, p)| time < t || packet < p)
            {
                return Err(Invalid);
            }
            match row.edge {
                Edge::Open if named.is_some() && (self.channel.is_none() || self.asleep) => {
                    self.channel = Some(row.channel);
                    if std::mem::take(&mut self.asleep) {
                        return Ok(());
                    }
                }
                Edge::Dormant if self.channel == Some(row.channel) && !self.asleep => {
                    self.asleep = true
                }
                Edge::Close if self.channel == Some(row.channel) => {
                    self.channel = None;
                    self.asleep = false;
                }
                _ => return Err(Invalid),
            }
        }
        let (rank, source) = match row.edge {
            Edge::Open => (0, CustodySource::ActorOpen(ordinal)),
            Edge::Close => (2, CustodySource::ActorClose(ordinal)),
            Edge::Dormant => return Ok(()),
        };
        let at = At {
            time,
            packet,
            rank,
            row: ordinal,
        };
        if named.is_some() && rank == 0 {
            self.first.get_or_insert(at);
        }
        self.changes.push(Change {
            at,
            source,
            target: 0,
        });
        Ok(())
    }

    fn end(&self, owners: &[Change]) -> Result<Option<Change>, MatchError> {
        let (open, rest) = self.changes.split_first().ok_or(Invalid)?;
        if self.class.as_deref() != Some(EQUIPPABLE)
            || !matches!(open.source, CustodySource::ActorOpen(_))
            || owners.first().is_none_or(|c| c.at <= open.at)
        {
            return Err(Invalid);
        }
        match rest {
            [] => Ok(None),
            [last]
                if matches!(last.source, CustodySource::ActorClose(_))
                    && owners.last().is_some_and(|c| c.at < last.at) =>
            {
                Ok(Some(*last))
            }
            _ => Err(Invalid),
        }
    }

    fn known(&self, at: At) -> bool {
        self.first.is_some_and(|first| {
            (first.time <= at.time && first.packet <= at.packet)
                || first.time == at.time
                    && self.changes.first().is_some_and(|c| c.at == first)
                    && self.changes.get(1).is_none_or(|c| c.at.time > at.time)
        })
    }

    fn merge(&mut self, writes: Option<Vec<Change>>) -> Result<(), MatchError> {
        let proxy = self.class.as_deref() == Some(PROXY);
        let Some(writes) = writes else {
            if proxy {
                self.changes.clear();
            }
            return Ok(());
        };
        if !proxy {
            return Err(Invalid);
        }
        self.changes.extend(writes);
        self.changes.sort_unstable_by_key(|e| e.at);
        let mut active = false;
        for change in &self.changes {
            match change.source {
                CustodySource::ActorOpen(_) => active = true,
                CustodySource::ActorClose(_) => active = false,
                CustodySource::Instigator(_) if active => {}
                _ => return Err(Invalid),
            }
        }
        Ok(())
    }
}

struct Equip {
    at: At,
    until: Option<At>,
}

fn evidence(items: &[Equip], from: At, end: Option<At>) -> (bool, Option<u64>) {
    let index = items.partition_point(|s| s.at.time < from.time);
    let inclusive = items
        .get(index)
        .is_some_and(|s| end.is_none_or(|to| s.at.time <= to.time));
    let i = items.partition_point(|s| s.at < from);
    let at_start = items[..i]
        .last()
        .filter(|s| s.at.time == from.time && s.until.is_none_or(|next| next >= from));
    let inside = items.get(i).filter(|s| end.is_none_or(|to| s.at < to));
    (inclusive, at_start.or(inside).map(|s| s.at.row))
}

struct Context<'a> {
    bomb: u32,
    owner: Change,
    actor: &'a Actor,
    held: &'a [Equip],
    starts: &'a [RoundStart],
    roster: &'a Roster,
}

impl Context<'_> {
    fn split(&self, spans: &mut Vec<CustodyInterval>, next: Option<Change>, close: Option<Change>) {
        let mut from = self.owner;
        let holder = match self.actor.class.as_deref() {
            Some(GROUND | PROJECTILE) => {
                if self.actor.known(from.at) {
                    SpikeHolder::Loose
                } else {
                    SpikeHolder::Unknown
                }
            }
            Some(PROXY) => {
                let changes = &self.actor.changes;
                let i = changes.partition_point(|c| c.at <= from.at);
                let mut current = changes[..i].last().map_or(SpikeHolder::Unknown, |c| {
                    SpikeHolder::proxy(self.roster, *c)
                });
                for &change in &changes[i..] {
                    let at = change.at;
                    if next.is_some_and(|n| n.at <= at)
                        || close.is_some_and(|c| (c.at.time, c.at.packet) < (at.time, at.packet))
                    {
                        break;
                    }
                    let new = SpikeHolder::proxy(self.roster, change);
                    if new.carrier() != current.carrier() {
                        spans.push(self.span(from, current, Some(change)));
                        current = new;
                        from = change;
                    }
                }
                current
            }
            _ => SpikeCarrier::resolve(self.roster, from.target)
                .map_or(SpikeHolder::Unknown, SpikeHolder::Player),
        };
        spans.push(self.span(from, holder, next.or(close)));
    }

    fn span(&self, from: Change, holder: SpikeHolder, end: Option<Change>) -> CustodyInterval {
        let at = from.at;
        let i = self.starts.partition_point(|s| s.time_ms <= at.time);
        let (in_hand, selection_field_row) = evidence(self.held, at, end.map(|c| c.at));
        CustodyInterval {
            bomb_net_guid: self.bomb,
            owner_net_guid: self.owner.target,
            owner_field_row: self.owner.at.row,
            owner_class: self.actor.class.clone(),
            holder,
            source: from.source,
            packet_id: at.packet,
            from_ms: at.time,
            to_ms: end.map(|c| c.at.time),
            round_number: self.starts[..i].last().map(|s| s.round_number),
            in_hand,
            selection_field_row,
        }
    }
}

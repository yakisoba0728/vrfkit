//! Reconcile original array bits, expanded fields, roster identities and
//! sparse writes. Only an owner view can contribute a vote.

use std::collections::BTreeMap;

use vrf_decode::connection_status::{self as wire, Delta};

use super::source::{ARRAY, Identities, MEMBERS, Update};
use super::{Change, Coverage, Error, History, OwnerWrite, Pair, State, Vote};
use crate::FieldRecord;
use crate::gameplay::{identity::checked_unique, records::split_index};

fn decode(row: &FieldRecord, ids: &Identities<'_>, branch: &str) -> Result<Delta, Error> {
    let raw = row.raw_bits.as_deref().ok_or(Error::Window)?;
    let bits = row.bit_count;
    let handle = row.handle;
    let delta = if let Some(observer) = ids.observer {
        wire::decode_with_observer(raw, bits, handle, branch, observer)
    } else if ids.players.len() == 11 {
        wire::decode_with_roster(raw, bits, handle, branch, &ids.players)
    } else {
        wire::decode(raw, bits, handle)
    }
    .map_err(|_| Error::Window)?;
    if branch != "++Ares-Core+release-13.05"
        && delta
            .changes
            .iter()
            .any(|c| c.subject.is_some() && c.afk.is_some() && c.status.is_none())
    {
        return Err(Error::Window);
    }
    Ok(delta)
}

// The sink emits child rows only for the handle-47 route. The source
// already checked contiguity, parent, packet, actor, channel and time.
fn check_children(children: &[FieldRecord], delta: &Delta) -> Result<(), Error> {
    let mut rows = children.iter();
    for change in &delta.changes {
        let mut take = |offset: usize, bits| {
            let row = rows.next().ok_or(Error::Children)?;
            let path = row
                .field_name
                .as_deref()
                .and_then(|name| name.strip_prefix(ARRAY))
                .and_then(split_index);
            if row.handle != 47 + offset as u32
                || row.compatible_checksum.is_some()
                || row.bit_count != bits
                || path != Some((usize::from(change.index), MEMBERS[offset].0))
            {
                return Err(Error::Children);
            }
            Ok(row)
        };
        if let Some(subject) = &change.subject {
            let id = checked_unique(take(1, 408)?).ok_or(Error::Children)?;
            if id.subject() != subject.as_str() {
                return Err(Error::Children);
            }
        }
        if let Some(afk) = change.afk {
            let row = take(2, 1)?;
            if row.raw_bits.as_deref() != Some(&[u8::from(afk)][..])
                || !(row.value.is_none() || row.value_bool() == Some(afk))
            {
                return Err(Error::Children);
            }
        }
        if let Some(code) = change.status {
            let row = take(3, 3)?;
            if row.raw_bits.as_deref() != Some(&[code][..])
                || !(row.value.is_none() || row.value_i64() == Some(i64::from(code)))
            {
                return Err(Error::Children);
            }
        }
    }
    if rows.next().is_some() {
        return Err(Error::Children);
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Written<T> {
    value: T,
    ordinal: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Slot {
    player: Written<u32>,
    afk: Written<bool>,
    status: Written<u8>,
}

impl Slot {
    fn pair(self) -> Pair {
        Pair {
            afk: self.afk.value,
            status: self.status.value,
        }
    }
}

fn member<T>(
    count: &mut Coverage,
    old: Option<Written<T>>,
    value: Option<T>,
    ordinal: u64,
) -> Result<Written<T>, Error> {
    match value {
        Some(value) => {
            count.leaves += 1;
            Ok(Written { value, ordinal })
        }
        None => old.ok_or(Error::Slots),
    }
}

fn apply(
    slots: &mut Vec<Slot>,
    delta: Delta,
    ordinal: u64,
    ids: &Identities<'_>,
    count: &mut Coverage,
) -> Result<(), Error> {
    count.changed_slots += delta.changes.len() as u64;
    for edit in delta.changes {
        let index = usize::from(edit.index);
        if index > slots.len() {
            return Err(Error::Slots);
        }
        let old = slots.get(index).copied();
        let player = edit
            .subject
            .map(|s| ids.actors.get(s.as_str()).copied().ok_or(Error::Identity))
            .transpose()?;
        let slot = Slot {
            player: member(count, old.map(|s| s.player), player, ordinal)?,
            afk: member(count, old.map(|s| s.afk), edit.afk, ordinal)?,
            status: member(count, old.map(|s| s.status), edit.status, ordinal)?,
        };
        if let Some(previous) = old {
            count.replacements += u64::from(previous.player.value != slot.player.value);
            slots[index] = slot;
        } else {
            slots.push(slot);
        }
    }
    // Check after the entire update so simultaneous slot swaps stay legal.
    if slots.len() != usize::from(delta.capacity)
        || slots
            .iter()
            .enumerate()
            .any(|(i, s)| slots[..i].iter().any(|p| p.player.value == s.player.value))
    {
        return Err(Error::Slots);
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Snapshot {
    time_ms: u32,
    ordinal: u64,
    slots: Vec<Slot>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(super) struct View {
    pub(super) owners: Vec<OwnerWrite>,
    arrays: Vec<Snapshot>,
}

fn verify_viewer(
    owner: OwnerWrite,
    slots: Option<&[Slot]>,
    viewers: &BTreeMap<u32, u32>,
) -> Result<(), Error> {
    if owner.controller_net_guid != 0 {
        let viewer = viewers
            .get(&owner.controller_net_guid)
            .ok_or(Error::Owner)?;
        if slots.is_some_and(|slots| !slots.iter().any(|s| s.player.value == *viewer)) {
            return Err(Error::Owner);
        }
    }
    Ok(())
}

impl View {
    pub fn owner_at(&self, time: u32) -> Option<OwnerWrite> {
        let n = self.owners.partition_point(|o| o.source.time_ms <= time);
        self.owners[..n].last().copied()
    }

    fn active(&self, time: u32) -> Option<(OwnerWrite, &Snapshot)> {
        let owner = self.owner_at(time).filter(|o| o.controller_net_guid != 0)?;
        let n = self.arrays.partition_point(|a| a.time_ms <= time);
        Some((owner, self.arrays[..n].last()?))
    }

    pub fn vote(&self, player: u32, time: u32) -> Option<Vote> {
        let (owner, array) = self.active(time)?;
        let (index, slot) = array
            .slots
            .iter()
            .enumerate()
            .find(|(_, s)| s.player.value == player)?;
        Some(Vote {
            owner,
            array_row_ordinal: array.ordinal,
            array_time_ms: array.time_ms,
            index: index as u8,
            pair: slot.pair(),
            subject_row_ordinal: slot.player.ordinal,
            afk_row_ordinal: slot.afk.ordinal,
            status_row_ordinal: slot.status.ordinal,
        })
    }
}

impl History {
    pub(super) fn fold(
        &mut self,
        updates: Vec<Update>,
        ids: &Identities<'_>,
        build: &str,
        viewers: &BTreeMap<u32, u32>,
    ) -> Result<(), Error> {
        let mut base = BTreeMap::new();
        self.coverage.players = ids.players.len() as u64;
        self.coverage.observers = u64::from(ids.observer.is_some());
        for update in updates {
            match update {
                Update::ViewOwner(owner) => {
                    let view = self.views.entry(owner.source.actor_net_guid).or_default();
                    verify_viewer(
                        owner,
                        view.arrays.last().map(|s| s.slots.as_slice()),
                        viewers,
                    )?;
                    view.owners.push(owner);
                    self.times.push(owner.source.time_ms);
                }
                Update::Array { ordinal, rows } => {
                    let (row, children) = rows.split_last().ok_or(Error::Window)?;
                    let delta = decode(row, ids, build)?;
                    self.coverage.bits += u64::from(row.bit_count);
                    if row.handle == 47 {
                        check_children(children, &delta)?;
                        self.coverage.expanded += children.len() as u64;
                    }
                    if matches!(row.handle, 26 | 29) {
                        let slots = base.entry(row.actor_net_guid).or_insert_with(Vec::new);
                        apply(slots, delta, ordinal, ids, &mut self.coverage)?;
                        self.coverage.base_arrays += 1;
                    } else {
                        self.add_snapshot(row, ordinal, delta, ids, viewers)?;
                    }
                }
            }
        }
        self.times.sort_unstable();
        self.times.dedup();
        self.record_changes();
        Ok(())
    }

    fn add_snapshot(
        &mut self,
        row: &FieldRecord,
        ordinal: u64,
        delta: Delta,
        ids: &Identities<'_>,
        viewers: &BTreeMap<u32, u32>,
    ) -> Result<(), Error> {
        let view = self.views.entry(row.actor_net_guid).or_default();
        let mut slots = view
            .arrays
            .last()
            .map(|s| s.slots.clone())
            .unwrap_or_default();
        apply(&mut slots, delta, ordinal, ids, &mut self.coverage)?;
        let mut codes = slots
            .iter()
            .filter_map(|s| self.teams.get(&s.player.value).map(|t| t.code));
        let team = codes.next().ok_or(Error::Team)?;
        if codes.any(|code| code != team) {
            return Err(Error::Team);
        }
        match view.owners.last().copied() {
            None => self.coverage.without_owner += 1,
            Some(owner) if owner.controller_net_guid == 0 => self.coverage.null_owner += 1,
            Some(owner) => {
                verify_viewer(owner, Some(&slots), viewers)?;
                self.coverage.with_owner += 1;
            }
        }
        self.coverage.owner_arrays += 1;
        self.times.push(row.time_ms);
        view.arrays.push(Snapshot {
            time_ms: row.time_ms,
            ordinal,
            slots,
        });
        Ok(())
    }

    fn record_changes(&mut self) {
        // A byte represents all eight possible (AFK, status) pairs. Count
        // changes in that set, including conflict-to-conflict transitions.
        let mut players: BTreeMap<_, _> = self.teams.keys().map(|&p| (p, (0u8, 0u8))).collect();
        for &time_ms in &self.times {
            for (_, array) in self.views.values().filter_map(|v| v.active(time_ms)) {
                for slot in &array.slots {
                    if let Some((_, mask)) = players.get_mut(&slot.player.value) {
                        *mask |= 1 << (slot.status.value - 1 + u8::from(slot.afk.value) * 4);
                    }
                }
            }
            for (&player_state_net_guid, (prior, current)) in &mut players {
                let observed = std::mem::take(current);
                if *prior == observed {
                    continue;
                }
                *prior = observed;
                let state = match observed.count_ones() {
                    0 => State::Missing,
                    1 => State::Consensus(Pair {
                        afk: observed >= 16,
                        status: observed.trailing_zeros() as u8 % 4 + 1,
                    }),
                    _ => State::Conflict,
                };
                self.changes.push(Change {
                    player_state_net_guid,
                    time_ms,
                    state,
                });
            }
        }
    }
}

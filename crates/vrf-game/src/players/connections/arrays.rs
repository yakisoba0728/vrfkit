#![forbid(unsafe_code)]

//! Each slot has three independent last-write ordinals, including through
//! subject replacement. View changes are compared at the end of each time.
use super::{
    Change, Coverage, Error, History, OwnerWrite, Pair, State, Vote,
    source::{ARRAY, Identities, MEMBERS, Update},
};
use crate::{identity::checked_unique, records::split_index};
use std::collections::BTreeMap;
use vrf_decode::connection_status::{self as wire, Delta};
use vrf_records::FieldRecord;

fn decode(row: &FieldRecord, ids: &Identities<'_>, branch: &str) -> Result<Delta, Error> {
    let raw = row.raw_bits.as_deref().ok_or(Error::Window)?;
    let (bits, h) = (row.bit_count, row.handle);
    let value = match ids.observer {
        Some(id) => wire::decode_with_observer(raw, bits, h, branch, id),
        None if ids.players.len() == 11 => {
            wire::decode_with_roster(raw, bits, h, branch, &ids.players)
        }
        None => wire::decode(raw, bits, h),
    }
    .map_err(|_| Error::Window)?;
    if branch != "++Ares-Core+release-13.05"
        && value
            .changes
            .iter()
            .any(|c| c.subject.is_some() && c.afk.is_some() && c.status.is_none())
    {
        return Err(Error::Window);
    }
    Ok(value)
}

fn children(rows: &[FieldRecord], delta: &Delta) -> Result<(), Error> {
    let mut projected = rows.iter();
    for change in &delta.changes {
        let mut take = |offset: usize, bits| {
            let row = projected.next().ok_or(Error::Children)?;
            let path = row
                .field_name
                .as_deref()
                .and_then(|s| s.strip_prefix(ARRAY))
                .and_then(split_index);
            if row.handle != 47 + offset as u32
                || row.compatible_checksum.is_some()
                || row.bit_count != bits
                || path != Some((change.index.into(), MEMBERS[offset].0))
            {
                return Err(Error::Children);
            }
            Ok(row)
        };
        if let Some(id) = &change.subject {
            if checked_unique(take(1, 408)?).is_none_or(|v| v.subject() != id.as_str()) {
                return Err(Error::Children);
            }
        }
        if let Some(flag) = change.afk {
            let row = take(2, 1)?;
            if row.raw_bits.as_deref() != Some(&[flag.into()])
                || !row.value.is_none() && row.value_bool() != Some(flag)
            {
                return Err(Error::Children);
            }
        }
        if let Some(code) = change.status {
            if crate::rpc::raw_byte(take(3, 3)?, 3) != Some(code) {
                return Err(Error::Children);
            }
        }
    }
    if projected.next().is_some() {
        return Err(Error::Children);
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Write<T> {
    value: T,
    ordinal: u64,
}
impl<T> Write<T> {
    fn update(
        value: Option<T>,
        old: Option<Self>,
        ordinal: u64,
        counts: &mut Coverage,
    ) -> Result<Self, Error> {
        let Some(value) = value else {
            return old.ok_or(Error::Slots);
        };
        counts.leaves += 1;
        Ok(Self { value, ordinal })
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Slot {
    player: Write<u32>,
    afk: Write<bool>,
    status: Write<u8>,
}
impl Slot {
    fn pair(&self) -> Pair {
        Pair {
            afk: self.afk.value,
            status: self.status.value,
        }
    }
    fn mask(&self) -> u8 {
        let bit = self.status.value - 1 + u8::from(self.afk.value) * 4;
        1 << bit
    }
}

fn apply(
    slots: &mut Vec<Slot>,
    delta: Delta,
    at: u64,
    ids: &Identities<'_>,
    counts: &mut Coverage,
) -> Result<(), Error> {
    counts.changed_slots += delta.changes.len() as u64;
    for change in delta.changes {
        let i = usize::from(change.index);
        if i > slots.len() {
            return Err(Error::Slots);
        }
        let old = slots.get(i);
        let player = change
            .subject
            .map(|s| ids.actors.get(s.as_str()).copied().ok_or(Error::Identity))
            .transpose()?;
        let slot = Slot {
            player: Write::update(player, old.map(|v| v.player), at, counts)?,
            afk: Write::update(change.afk, old.map(|v| v.afk), at, counts)?,
            status: Write::update(change.status, old.map(|v| v.status), at, counts)?,
        };
        if let Some(previous) = old {
            counts.replacements += u64::from(previous.player.value != slot.player.value);
            slots[i] = slot;
        } else {
            slots.push(slot)
        }
    }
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
    ms: u32,
    ordinal: u64,
    slots: Vec<Slot>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(super) struct View {
    pub owners: Vec<OwnerWrite>,
    arrays: Vec<Snapshot>,
}
impl View {
    pub fn owner_at(&self, t: u32) -> Option<OwnerWrite> {
        let n = self.owners.partition_point(|p| p.source.time_ms <= t);
        self.owners[..n].last().copied()
    }
    fn active(&self, t: u32) -> Option<(OwnerWrite, &Snapshot)> {
        let owner = self.owner_at(t).filter(|o| o.controller_net_guid != 0)?;
        let n = self.arrays.partition_point(|s| s.ms <= t);
        Some((owner, self.arrays[..n].last()?))
    }
    pub fn vote(&self, id: u32, t: u32) -> Option<Vote> {
        let (owner, frame) = self.active(t)?;
        let index = frame.slots.iter().position(|s| s.player.value == id)?;
        let slot = &frame.slots[index];
        Some(Vote {
            owner,
            array_time_ms: frame.ms,
            array_row_ordinal: frame.ordinal,
            index: index as u8,
            pair: slot.pair(),
            subject_row_ordinal: slot.player.ordinal,
            afk_row_ordinal: slot.afk.ordinal,
            status_row_ordinal: slot.status.ordinal,
        })
    }
}

fn verify(
    owner: OwnerWrite,
    slots: Option<&[Slot]>,
    viewers: &BTreeMap<u32, u32>,
) -> Result<(), Error> {
    if owner.controller_net_guid == 0 {
        return Ok(());
    }
    let id = *viewers
        .get(&owner.controller_net_guid)
        .ok_or(Error::Owner)?;
    if slots.is_some_and(|list| !list.iter().any(|s| s.player.value == id)) {
        return Err(Error::Owner);
    }
    Ok(())
}

impl History {
    pub(super) fn fold(
        &mut self,
        updates: Vec<Update>,
        ids: &Identities<'_>,
        branch: &str,
        viewers: &BTreeMap<u32, u32>,
    ) -> Result<(), Error> {
        let mut base = BTreeMap::<u32, Vec<Slot>>::new();
        self.coverage.players = ids.players.len() as u64;
        self.coverage.observers = u64::from(ids.observer.is_some());
        for update in updates {
            match update {
                Update::Owner(owner) => {
                    let view = self.views.entry(owner.source.actor_net_guid).or_default();
                    verify(
                        owner,
                        view.arrays.last().map(|s| s.slots.as_slice()),
                        viewers,
                    )?;
                    view.owners.push(owner);
                    self.times.push(owner.source.time_ms);
                }
                Update::Array(ordinal, block) => {
                    let (row, projected) = block.split_last().ok_or(Error::Window)?;
                    let patch = decode(row, ids, branch)?;
                    self.coverage.bits += u64::from(row.bit_count);
                    if row.handle == 47 {
                        children(projected, &patch)?;
                        self.coverage.expanded += projected.len() as u64;
                    }
                    if matches!(row.handle, 26 | 29) {
                        apply(
                            base.entry(row.actor_net_guid).or_default(),
                            patch,
                            ordinal,
                            ids,
                            &mut self.coverage,
                        )?;
                        self.coverage.base_arrays += 1;
                    } else {
                        self.snapshot(row, ordinal, patch, ids, viewers)?;
                    }
                }
            }
        }
        self.times.sort_unstable();
        self.times.dedup();
        self.consensus();
        Ok(())
    }
    fn snapshot(
        &mut self,
        row: &FieldRecord,
        ordinal: u64,
        patch: Delta,
        ids: &Identities<'_>,
        viewers: &BTreeMap<u32, u32>,
    ) -> Result<(), Error> {
        let view = self.views.entry(row.actor_net_guid).or_default();
        let mut slots = view
            .arrays
            .last()
            .map(|s| s.slots.clone())
            .unwrap_or_default();
        apply(&mut slots, patch, ordinal, ids, &mut self.coverage)?;
        let mut teams = slots
            .iter()
            .filter_map(|s| self.teams.get(&s.player.value).map(|t| t.code));
        let team = teams.next().ok_or(Error::Team)?;
        if teams.any(|v| v != team) {
            return Err(Error::Team);
        }
        match view.owners.last() {
            None => self.coverage.without_owner += 1,
            Some(o) if o.controller_net_guid == 0 => self.coverage.null_owner += 1,
            Some(&o) => {
                verify(o, Some(&slots), viewers)?;
                self.coverage.with_owner += 1;
            }
        }
        self.coverage.owner_arrays += 1;
        self.times.push(row.time_ms);
        view.arrays.push(Snapshot {
            ms: row.time_ms,
            ordinal,
            slots,
        });
        Ok(())
    }

    fn consensus(&mut self) {
        let mut tally: BTreeMap<_, _> = self.teams.keys().map(|&p| (p, (0u8, 0u8))).collect();
        for &time_ms in &self.times {
            for view in self.views.values() {
                let Some((_, array)) = view.active(time_ms) else {
                    continue;
                };
                for s in &array.slots {
                    if let Some((_, mask)) = tally.get_mut(&s.player.value) {
                        *mask |= s.mask()
                    }
                }
            }
            for (&player_state_net_guid, (old, next)) in &mut tally {
                let mask = std::mem::take(next);
                if std::mem::replace(old, mask) == mask {
                    continue;
                }
                let state = match mask.count_ones() {
                    0 => State::Missing,
                    1 => State::Consensus(Pair {
                        afk: mask >= 16,
                        status: mask.trailing_zeros() as u8 % 4 + 1,
                    }),
                    _ => State::Conflict,
                };
                self.changes.push(Change {
                    time_ms,
                    player_state_net_guid,
                    state,
                });
            }
        }
    }
}

#![forbid(unsafe_code)]

//! Sparse array edits and explicit resizes.

use super::{
    Error, Result, RevealLayout, dynamic, end, exact, fixed, guid, packed, small, sparse, window,
};
use crate::{FTextTree, ftext};
use vrf_base::Cursor;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrackedRewards {
    pub capacity: u8,
    pub writes: Vec<RewardWrite>,
    pub trailing_zero: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RewardWrite {
    pub index: u8,
    pub words: [Option<[u8; 4]>; 9],
    pub name: Option<String>,
    pub localized_name: Option<FTextTree>,
    pub instances: Option<i32>,
    pub grant_strategy: Option<u8>,
    pub source: Option<u8>,
}

impl RewardWrite {
    pub fn word_writes(&self) -> impl DoubleEndedIterator<Item = (usize, u32)> + '_ {
        self.words
            .iter()
            .enumerate()
            .filter_map(|(i, w)| w.map(|b| (i, u32::from_le_bytes(b))))
    }

    pub fn leaf_count(&self) -> usize {
        self.word_writes().count()
            + [
                self.name.is_some(),
                self.localized_name.is_some(),
                self.instances.is_some(),
                self.grant_strategy.is_some(),
                self.source.is_some(),
            ]
            .into_iter()
            .filter(|v| *v)
            .count()
    }

    fn read(r: &mut Cursor<'_>, parent: u32, index: u8) -> Result<Self> {
        let mut item = Self {
            index,
            ..Self::default()
        };
        let mut last = parent;
        while let Some(h) = packed(r)?.checked_sub(1) {
            if h <= last {
                return Err(Error::Layout);
            }
            last = h;
            let width = packed(r)?;
            let mut payload = r.sub_reader(width.into())?;
            match (h - parent, width) {
                (n @ 1..=9, 32) => {
                    item.words[n as usize - 1] = Some(payload.read_u32()?.to_le_bytes())
                }
                (10, _) => {
                    if payload.read_bit()? {
                        return Err(Error::Value);
                    }
                    let text = payload.read_terminated_fstring(65536)?;
                    if text.is_empty() || payload.read_i32()? != 0 {
                        return Err(Error::Value);
                    }
                    item.name = Some(text);
                }
                (11, _) => {
                    let tree = ftext::read_tree(&mut payload)?;
                    if !matches!(
                        tree,
                        FTextTree::Format { .. } | FTextTree::StringTable { .. }
                    ) {
                        return Err(Error::Value);
                    }
                    item.localized_name = Some(tree);
                }
                (12, 32) => item.instances = Some(payload.read_i32()?),
                (13, 2) => item.grant_strategy = Some(payload.read_bits(2)? as u8),
                (14, 3) => item.source = Some(payload.read_bits(3)? as u8),
                _ => return Err(Error::Layout),
            }
            end(&payload)?;
        }
        if last == parent {
            return Err(Error::Layout);
        }
        if item.instances.is_some_and(|v| v < 0)
            || item.grant_strategy > Some(1)
            || item.source > Some(3)
        {
            return Err(Error::Value);
        }
        Ok(item)
    }
}

pub fn tracked_rewards(raw: &[u8], bits: u32, parent: u32) -> Result<TrackedRewards> {
    if !matches!(parent, 18 | 21) {
        return Err(Error::Scope);
    }
    let mut r = window(raw, bits)?;
    let (capacity, writes) = sparse(&mut r, 7, |r, i| RewardWrite::read(r, parent, i))?;
    let trailing_zero =
        capacity == 1 && writes.is_empty() && r.remaining() == 8 && r.clone().read_u8()? == 0;
    if trailing_zero {
        r.skip_remaining();
    }
    end(&r)?;
    if !trailing_zero && capacity > 0 && writes.is_empty() {
        return Err(Error::Layout);
    }
    Ok(TrackedRewards {
        capacity,
        writes,
        trailing_zero,
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReferenceList {
    capacity: u8,
    writes: Vec<(u8, u32)>,
}

impl ReferenceList {
    fn actor(r: &mut Cursor<'_>, h: u32) -> Result<u32> {
        let id = guid(r, h, &[8, 16, 24])?;
        if (1..128).contains(&id) {
            return Err(Error::Value);
        }
        small(r, 0)?;
        Ok(id)
    }

    pub fn actors(raw: &[u8], bits: u32, parent: u32) -> Result<Self> {
        if parent > 1 {
            return Err(Error::Scope);
        }
        let mut r = window(raw, bits)?;
        let (capacity, writes) = sparse(&mut r, 14, |r, i| Ok((i, Self::actor(r, parent + 1)?)))?;
        let result = Self { capacity, writes };
        if result.extra_zero() {
            small(&mut r, 0)?;
        }
        end(&r)?;
        Ok(result)
    }

    pub fn requested_ignore_actors(raw: &[u8], bits: u32) -> Result<Self> {
        let mut r = window(raw, bits)?;
        let (capacity, writes) = sparse(&mut r, 87, |r, i| {
            let id = Self::actor(r, 5)?;
            (id & 1 == 0).then_some((i, id)).ok_or(Error::Value)
        })?;
        end(&r)?;
        let n = writes.len();
        if n == 0
            || (n != capacity as usize && (n > 2 || writes[0].0 as usize + n != capacity as usize))
        {
            return Err(Error::Layout);
        }
        Ok(Self { capacity, writes })
    }

    pub fn capacity(&self) -> u8 {
        self.capacity
    }
    pub fn writes(&self) -> &[(u8, u32)] {
        &self.writes
    }
    pub fn is_complete(&self) -> bool {
        usize::from(self.capacity) == self.writes.len()
    }
    pub fn extra_zero(&self) -> bool {
        self.capacity > 0 && self.writes.is_empty()
    }
    pub fn apply(&self, slots: &mut Vec<Option<u32>>) {
        slots.resize(usize::from(self.capacity), None);
        for &(i, id) in &self.writes {
            slots[i as usize] = Some(id);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RiftTimer<T> {
    pub recharge_end_time: T,
    pub recharge_seconds: T,
}

impl RiftTimer<f64> {
    pub fn arguments(end: [u8; 8], seconds: [u8; 8]) -> Result<Self> {
        let time = Self {
            recharge_end_time: f64::from_le_bytes(end),
            recharge_seconds: f64::from_le_bytes(seconds),
        };
        time.replicated().checked()?;
        Ok(time)
    }
    pub fn replicated(self) -> RiftTimer<f32> {
        RiftTimer {
            recharge_end_time: self.recharge_end_time as f32,
            recharge_seconds: self.recharge_seconds as f32,
        }
    }
}

impl RiftTimer<f32> {
    fn checked(self) -> Result<Self> {
        [self.recharge_end_time, self.recharge_seconds]
            .into_iter()
            .all(|f| f.is_finite() && f > 0.)
            .then_some(self)
            .ok_or(Error::Value)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RiftUpdate {
    Clear,
    Append { index: u8, timer: RiftTimer<f32> },
}

impl RiftUpdate {
    pub fn decode(raw: &[u8], bits: u32) -> Result<Self> {
        let mut input = window(raw, bits)?;
        let update = match packed(&mut input)? {
            0 => Self::Clear,
            n @ 1..=5 => {
                small(&mut input, n)?;
                fixed(&mut input, 3, 32)?;
                let recharge_end_time = input.read_f32()?;
                fixed(&mut input, 4, 32)?;
                let recharge_seconds = input.read_f32()?;
                small(&mut input, 0)?;
                Self::Append {
                    index: (n - 1) as u8,
                    timer: RiftTimer {
                        recharge_end_time,
                        recharge_seconds,
                    }
                    .checked()?,
                }
            }
            _ => return Err(Error::Layout),
        };
        small(&mut input, 0)?;
        end(&input)?;
        Ok(update)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct RevealDelta {
    capacity: u8,
    writes: Vec<RevealWrite>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RevealWrite {
    pub index: u8,
    pub actor_net_guid: u32,
    pub duration: Option<RevealDuration>,
    pub instigator_team_net_guid: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RevealDuration {
    pub expected_end_time: f32,
    pub infinite: bool,
}

impl RevealWrite {
    pub fn leaf_count(&self) -> u32 {
        1 + 2 * u32::from(self.duration.is_some())
            + u32::from(self.instigator_team_net_guid.is_some())
    }
}

impl RevealDelta {
    pub fn capacity(&self) -> u8 {
        self.capacity
    }
    pub fn writes(&self) -> &[RevealWrite] {
        &self.writes
    }
    pub fn apply(&self, targets: &mut Vec<Option<u32>>) {
        targets.resize(self.capacity.into(), None);
        for update in &self.writes {
            targets[usize::from(update.index)] = Some(update.actor_net_guid);
        }
    }

    pub fn decode(raw: &[u8], bits: u32, layout: RevealLayout) -> Result<Self> {
        let chars = layout == RevealLayout::Characters;
        let mut input = window(raw, bits)?;
        let (capacity, writes) = sparse(&mut input, if chars { 4 } else { 5 }, |r, index| {
            let actor_net_guid = dynamic(r, 3)?;
            if chars && actor_net_guid >= 16384 {
                return Err(Error::Layout);
            }
            let mut next = packed(r)?;
            let mut duration = None;
            let mut instigator_team_net_guid = None;
            if next == 5 && !chars {
                small(r, 32)?;
                let expected_end_time = r.read_f32()?;
                fixed(r, 5, 1)?;
                let infinite = r.read_bit()?;
                if expected_end_time.to_bits() != 0 || !infinite {
                    return Err(Error::Value);
                }
                duration = Some(RevealDuration {
                    expected_end_time,
                    infinite,
                });
                next = packed(r)?;
            }
            if next == 7 && layout == RevealLayout::ActorsWithTeam {
                let width = packed(r)?;
                if !matches!(width, 8 | 16) {
                    return Err(Error::Layout);
                }
                let team = exact(r.sub_reader(width.into())?)?;
                if team == 0 || team & 1 != 0 || team == actor_net_guid {
                    return Err(Error::Value);
                }
                instigator_team_net_guid = Some(team);
                next = packed(r)?;
            }
            if next != 0 {
                return Err(Error::Layout);
            }
            Ok(RevealWrite {
                index,
                actor_net_guid,
                duration,
                instigator_team_net_guid,
            })
        })?;
        end(&input)?;
        let start = writes.first().map_or(0, |w| w.index);
        if usize::from(start) + writes.len() != usize::from(capacity) {
            return Err(Error::Layout);
        }
        for (i, entry) in writes.iter().enumerate() {
            if writes[..i]
                .iter()
                .any(|w| w.actor_net_guid == entry.actor_net_guid)
            {
                return Err(Error::Value);
            }
        }
        Ok(Self { capacity, writes })
    }
}

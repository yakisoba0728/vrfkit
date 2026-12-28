use super::{Error, Result, expect, member, sparse_reader, wire};

/// One ordered delta to an actor reference list. Repeated references and
/// explicit nulls have their own positions. A positive value does not prove
/// that an actor opened in the same population.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReferenceList {
    capacity: u8,
    writes: Vec<(u8, u32)>,
}

impl ReferenceList {
    /// The `Actors` property of an ActorListTransitionContext. The caller
    /// verifies parent slot 0 on 11.06 or slot 1 on later measured branches.
    pub fn actors(raw: &[u8], bits: u32, parent: u32) -> Result<Self> {
        if parent > 1 {
            return Err(Error::Scope);
        }
        let mut r = wire::window(raw, bits, Error::Window)?;
        let (capacity, writes) = sparse_reader(&mut r, 14, |r, index| {
            let id = actor(r, parent as u8 + 1)?;
            Ok((index, id))
        })?;
        let delta = Self { capacity, writes };
        if delta.extra_zero() {
            expect(&mut r, 0)?;
        }
        r.at_end().then_some(delta).ok_or(Error::Window)
    }

    /// The projectile movement component's `RequestedIgnoreActors`.
    /// A complete list or an append of one or two final slots.
    pub fn requested_ignore_actors(raw: &[u8], bits: u32) -> Result<Self> {
        let (capacity, writes) = super::sparse(raw, bits, 87, |r, index| {
            let id = actor(r, 5)?;
            (id & 1 == 0).then_some((index, id)).ok_or(Error::Value)
        })?;
        let delta = Self { capacity, writes };
        let n = delta.writes.len();
        if n == 0
            || (!delta.is_complete()
                && (n > 2 || delta.writes[0].0 as usize + n != capacity as usize))
        {
            return Err(Error::Layout);
        }
        Ok(delta)
    }

    /// Announced number of positions after applying this delta.
    #[must_use]
    pub fn capacity(&self) -> u8 {
        self.capacity
    }

    /// Zero-based indices and NetGUIDs in wire order.
    #[must_use]
    pub fn writes(&self) -> &[(u8, u32)] {
        &self.writes
    }

    /// A complete replacement, including a clear, needs no prior state.
    #[must_use]
    pub fn is_complete(&self) -> bool {
        self.writes.len() == usize::from(self.capacity)
    }

    /// The extra packed zero following a nonempty list with no edits.
    #[must_use]
    pub fn extra_zero(&self) -> bool {
        self.capacity != 0 && self.writes.is_empty()
    }

    /// Use one vector per (actor, component) in one population. Truncation
    /// drops the suffix. Newly announced, unwritten slots remain `None`,
    /// distinct from a transmitted null (`Some(0)`).
    pub fn apply(&self, slots: &mut Vec<Option<u32>>) {
        slots.resize(self.capacity.into(), None);
        for &(index, guid) in &self.writes {
            slots[usize::from(index)] = Some(guid);
        }
    }
}

fn actor(r: &mut vrf_bitio::BitReader<'_>, handle: u8) -> Result<u32> {
    let field = member(r, handle)?;
    let bits = field.bits_remaining();
    if !matches!(bits, 8 | 16 | 24) {
        return Err(Error::Layout);
    }
    let id = wire::exact_packed(field, Error::Window)?;
    if bits == 8 && id != 0 {
        return Err(Error::Value);
    }
    expect(r, 0)?;
    Ok(id)
}

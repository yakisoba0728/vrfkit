//! Exact ServerActiveEffects arrays. The three nested lists are dense and
//! fully terminated, even when empty. A checkpoint may omit item members.

use super::{EffectSource, Error, Layout, wire};
use vrf_bitio::BitReader;

#[cfg(test)]
mod tests;

type Result<T> = std::result::Result<T, Error>;

/// Checkpoints start a new observation, not a continuation of the main array.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnapshotScope {
    Main,
    Checkpoint,
}

/// One complete pair in a nested list. Tag indices are local to the pass.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tagged<T> {
    pub tag_index: u32,
    pub value: T,
}

/// Preserve the FName form of a transmitted socket separately from omission.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum EffectSocket {
    IndexedZero,
    Inline(String),
}

/// One transmitted effect. Optional members, including empty arrays, have
/// no fallback to other items, earlier commands or other checkpoints.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct ActiveEffect {
    pub effect_id: i64,
    pub source_id: Option<EffectSource>,
    pub local: Option<bool>,
    pub transient: Option<bool>,
    /// EffectType is a class reference, distinct from the effect ID.
    pub effect_type_net_guid: u32,
    pub wait_on_actor_net_guid: Option<u32>,
    pub floats: Option<Vec<Tagged<f32>>>,
    pub vectors: Option<Vec<Tagged<[f64; 3]>>>,
    pub objects: Option<Vec<Tagged<u32>>>,
    /// The export names this vector "249". Its meaning is unresolved.
    pub vector_249: Option<[f64; 3]>,
    pub translation: Option<[f64; 3]>,
    pub scale_3d: Option<[f64; 3]>,
    pub socket: Option<EffectSocket>,
    pub start_time_stamp: f32,
    pub alliance_filter: Option<u8>,
    members: u64,
}

impl ActiveEffect {
    /// Original member handles in order, excluding children of tagged lists.
    pub fn handles(&self) -> impl Iterator<Item = u32> {
        (3..=34).filter(|&slot| self.members & (1 << slot) != 0)
    }

    /// Number of transmitted top-level members in this item.
    #[must_use]
    pub fn leaf_count(&self) -> u32 {
        self.members.count_ones()
    }
}

pub(super) fn member<'a>(r: &mut BitReader<'a>, slot: u32) -> Result<BitReader<'a>> {
    let bits = wire::field_width(r, slot, Error::Framing, |_| Error::Framing)?;
    Ok(r.sub_reader(bits.into())?)
}

pub(super) fn guid(r: BitReader<'_>) -> Result<u32> {
    wire::exact_packed(r, Error::Framing)
}

pub(super) fn float(mut r: BitReader<'_>) -> Result<f32> {
    let x = r.read_f32()?;
    (r.at_end() && x.is_finite())
        .then_some(x)
        .ok_or(Error::Value)
}

pub(super) fn vector(mut r: BitReader<'_>) -> Result<[f64; 3]> {
    let vector = crate::FVector::read_doubles(&mut r)?;
    (r.at_end() && vector.is_finite())
        .then_some(vector.to_array())
        .ok_or(Error::Value)
}

fn flag(mut r: BitReader<'_>) -> Result<bool> {
    let value = r.read_bit()?;
    r.at_end().then_some(value).ok_or(Error::Framing)
}

fn socket(mut r: BitReader<'_>) -> Result<EffectSocket> {
    let value = if r.read_bit()? {
        wire::expect_small(&mut r, 0, Error::Value)?;
        EffectSocket::IndexedZero
    } else {
        if !matches!(r.clone().read_i32()?, 5 | 12 | 17) {
            return Err(Error::Value);
        }
        let name = r.read_terminated_fstring(17)?;
        if r.read_i32()? != 0 || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            return Err(Error::Value);
        }
        EffectSocket::Inline(name)
    };
    r.at_end().then_some(value).ok_or(Error::Framing)
}

pub(super) fn pairs<T>(
    r: BitReader<'_>,
    (slot, max): (u32, u8),
    checkpoint: bool,
    read: fn(BitReader<'_>) -> Result<T>,
) -> Result<Vec<Tagged<T>>> {
    wire::small_array_reader(
        r,
        u8::from(!checkpoint)..=max,
        Error::Framing,
        Error::Framing,
        |r, prior: &[Tagged<T>], _| {
            let tag_index = guid(member(r, slot + 1)?)?;
            if prior.iter().any(|p| p.tag_index == tag_index) {
                return Err(Error::Value);
            }
            let value = read(member(r, slot + 2)?)?;
            wire::expect_small(r, 0, Error::Framing)?;
            Ok(Tagged { tag_index, value })
        },
    )
}

impl Layout {
    /// Decode a complete array, including the declared count, all member
    /// slots and both levels of terminators. The caller checks the effect
    /// manager, branch, live member declarations, tags and class references.
    /// Bounds are the observed maxima of 6 main or 33 checkpoint items and
    /// 3 floats, 1 vector and 2 objects per item.
    pub fn decode_active(
        self,
        raw: &[u8],
        bits: u32,
        scope: SnapshotScope,
    ) -> Result<Vec<ActiveEffect>> {
        let checkpoint = scope == SnapshotScope::Checkpoint;
        wire::small_array(
            raw,
            bits,
            if checkpoint { 0..=33 } else { 1..=6 },
            Error::Framing,
            Error::Framing,
            |r, prior, _| self.item(r, checkpoint, prior.is_empty()),
        )
    }

    fn ids(
        self,
        a: Option<BitReader<'_>>,
        b: Option<BitReader<'_>>,
        checkpoint: bool,
    ) -> Result<(i64, Option<EffectSource>)> {
        let (id, source) = if self.source_first { (b, a) } else { (a, b) };
        let mut id = id.ok_or(Error::Framing)?;
        let effect_id = id.read_u64()? as i64;
        if !id.at_end() || effect_id <= 0 {
            return Err(Error::Value);
        }
        let source_id = source
            .map(|mut field| {
                let expected = if checkpoint && effect_id == 1 {
                    EffectSource::IndexedZero
                } else {
                    self.source
                };
                expected.read(&mut field)?;
                field.at_end().then_some(expected).ok_or(Error::Framing)
            })
            .transpose()?;
        Ok((effect_id, source_id))
    }

    fn valid_first(self, members: u64, checkpoint: bool) -> bool {
        let has = |slot: u32| members & (1 << slot) != 0;
        let full = [3, 4, 5, 6, 7, 8, 29, 30, 31, 32, 33, 34]
            .into_iter()
            .all(has);
        // The sparse first item in 13.04 still sends both tagged arrays.
        let sparse = checkpoint
            && self.sparse_first
            && members.count_ones() == 7
            && [3, 4, 7, 9, 17, 33, 34].into_iter().all(has);
        full || sparse
    }

    fn item(self, r: &mut BitReader<'_>, checkpoint: bool, first: bool) -> Result<ActiveEffect> {
        // Peek only for the next legal one-group handle. Any other header,
        // including a duplicate or overlong handle, fails at the terminator.
        let mut members = 0_u64;
        let mut next = |slot: u32| -> Result<Option<BitReader<'_>>> {
            if u32::from(r.clone().read_u8()?) != (slot + 1) << 1 {
                return Ok(None);
            }
            members |= 1 << slot;
            Ok(Some(member(r, slot)?))
        };
        let (effect_id, source_id) = self.ids(next(3)?, next(4)?, checkpoint)?;
        let local = next(5)?.map(flag).transpose()?;
        let transient = next(6)?.map(flag).transpose()?;
        let class = next(7)?.ok_or(Error::Framing)?;
        if class.bits_remaining() != 16 {
            return Err(Error::Framing);
        }
        let effect_type_net_guid = guid(class)?;
        let wait_on_actor_net_guid = next(8)?.map(guid).transpose()?;
        let floats = next(9)?
            .map(|v| pairs(v, (9, 3), checkpoint, float))
            .transpose()?;
        let vectors = next(13)?
            .map(|v| pairs(v, (13, 1), checkpoint, vector))
            .transpose()?;
        let objects = next(17)?
            .map(|v| pairs(v, (17, 2), checkpoint, guid))
            .transpose()?;
        let vector_249 = next(29)?.map(vector).transpose()?;
        let translation = next(30)?.map(vector).transpose()?;
        let scale_3d = next(31)?.map(vector).transpose()?;
        let socket = next(32)?.map(socket).transpose()?;
        let start_time_stamp = float(next(33)?.ok_or(Error::Framing)?)?;
        let alliance_filter = next(34)?
            .map(|mut v| {
                let code = v.read_bits(3)? as u8;
                (v.at_end() && matches!(code, 0 | 3))
                    .then_some(code)
                    .ok_or(Error::Value)
            })
            .transpose()?;
        wire::expect_small(r, 0, Error::Framing)?;

        if (!checkpoint || first) && !self.valid_first(members, checkpoint) {
            return Err(Error::Framing);
        }
        if start_time_stamp <= 0.0
            || effect_type_net_guid & 1 == 0
            || transient == Some(true)
            || wait_on_actor_net_guid.is_some_and(|v| v != 0)
        {
            return Err(Error::Value);
        }
        Ok(ActiveEffect {
            effect_id,
            source_id,
            local,
            transient,
            effect_type_net_guid,
            wait_on_actor_net_guid,
            floats,
            vectors,
            objects,
            vector_249,
            translation,
            scale_3d,
            socket,
            start_time_stamp,
            alliance_filter,
            members,
        })
    }
}

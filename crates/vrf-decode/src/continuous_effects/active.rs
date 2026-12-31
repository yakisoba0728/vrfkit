#![forbid(unsafe_code)]

//! The first item of a checkpoint has stronger completeness requirements
//! than the following entries. Measured omissions remain explicit.

use super::{
    EffectSource, Error, Layout, Result, Tagged, field, float, guid, pairs, strict, vector,
};
use vrf_base::Cursor;
pub use vrf_data::Scope as SnapshotScope;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EffectSocket {
    IndexedZero,
    Inline(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct ActiveEffect {
    pub effect_id: i64,
    pub source_id: Option<EffectSource>,
    pub local: Option<bool>,
    pub transient: Option<bool>,
    pub effect_type_net_guid: u32,
    pub wait_on_actor_net_guid: Option<u32>,
    pub floats: Option<Vec<Tagged<f32>>>,
    pub vectors: Option<Vec<Tagged<[f64; 3]>>>,
    pub objects: Option<Vec<Tagged<u32>>>,
    pub vector_249: Option<[f64; 3]>,
    pub translation: Option<[f64; 3]>,
    pub scale_3d: Option<[f64; 3]>,
    pub socket: Option<EffectSocket>,
    pub start_time_stamp: f32,
    pub alliance_filter: Option<u8>,
    members: u64,
}

impl ActiveEffect {
    pub fn handles(&self) -> impl Iterator<Item = u32> + '_ {
        (3..=34).filter(|h| self.members & (1 << h) != 0)
    }
    pub fn leaf_count(&self) -> u32 {
        self.members.count_ones()
    }
}

fn flag(mut r: Cursor<'_>) -> Result<bool> {
    let b = r.read_bit()?;
    r.at_end().then_some(b).ok_or(Error::Framing)
}

fn socket(mut r: Cursor<'_>) -> Result<EffectSocket> {
    let name = if r.read_bit()? {
        strict::small(&mut r, 0, Error::Value)?;
        EffectSocket::IndexedZero
    } else {
        if !matches!(r.clone().read_i32()?, 5 | 12 | 17) {
            return Err(Error::Value);
        }
        let text = r.read_terminated_fstring(17)?;
        if r.read_i32()? != 0
            || text
                .bytes()
                .any(|b| !b.is_ascii_alphanumeric() && b != b'_')
        {
            return Err(Error::Value);
        }
        EffectSocket::Inline(text)
    };
    r.at_end().then_some(name).ok_or(Error::Framing)
}

fn alliance(mut r: Cursor<'_>) -> Result<u8> {
    let n = r.read_bits(3)? as u8;
    (r.at_end() && matches!(n, 0 | 3))
        .then_some(n)
        .ok_or(Error::Value)
}

const fn mask(slots: &[u32]) -> u64 {
    let mut i = 0;
    let mut bits = 0;
    while i < slots.len() {
        bits |= 1 << slots[i];
        i += 1;
    }
    bits
}

const FULL: u64 = mask(&[3, 4, 5, 6, 7, 8, 29, 30, 31, 32, 33, 34]);
const SPARSE: u64 = mask(&[3, 4, 7, 9, 17, 33, 34]);

impl Layout {
    pub fn decode_active(
        self,
        raw: &[u8],
        bits: u32,
        scope: SnapshotScope,
    ) -> Result<Vec<ActiveEffect>> {
        let input = strict::window(raw, bits, Error::Framing)?;
        let checkpoint = scope == SnapshotScope::Checkpoint;
        let range = if checkpoint { 0..=33 } else { 1..=6 };
        strict::array(
            input,
            range,
            Error::Framing,
            Error::Framing,
            |r, seen, _| self.active(r, checkpoint, seen.is_empty()),
        )
    }

    fn active(self, r: &mut Cursor<'_>, checkpoint: bool, first: bool) -> Result<ActiveEffect> {
        let mut members = 0u64;
        let mut take = |h: u32| -> Result<Option<Cursor<'_>>> {
            if u32::from(r.clone().read_u8()?) != 2 * (h + 1) {
                return Ok(None);
            }
            members |= 1 << h;
            field(r, h).map(Some)
        };
        let (a, b) = (take(3)?, take(4)?);
        let (id, source) = if self.source_first() { (b, a) } else { (a, b) };
        let mut number = id.ok_or(Error::Framing)?;
        let effect_id = number.read_u64()? as i64;
        if effect_id <= 0 || !number.at_end() {
            return Err(Error::Value);
        }
        let source_id = if let Some(mut input) = source {
            let expected = if checkpoint && effect_id == 1 {
                EffectSource::IndexedZero
            } else {
                self.source_id()
            };
            expected.read(&mut input)?;
            if !input.at_end() {
                return Err(Error::Framing);
            }
            Some(expected)
        } else {
            None
        };
        let local = take(5)?.map(flag).transpose()?;
        let transient = take(6)?.map(flag).transpose()?;
        let class = take(7)?
            .filter(|v| v.remaining() == 16)
            .ok_or(Error::Framing)?;
        let effect_type_net_guid = guid(class)?;
        let wait_on_actor_net_guid = take(8)?.map(guid).transpose()?;
        let floats = take(9)?
            .map(|b| pairs(b, 9, 3, checkpoint, float))
            .transpose()?;
        let vectors = take(13)?
            .map(|b| pairs(b, 13, 1, checkpoint, vector))
            .transpose()?;
        let objects = take(17)?
            .map(|b| pairs(b, 17, 2, checkpoint, guid))
            .transpose()?;
        let vector_249 = take(29)?.map(vector).transpose()?;
        let translation = take(30)?.map(vector).transpose()?;
        let scale_3d = take(31)?.map(vector).transpose()?;
        let socket = take(32)?.map(socket).transpose()?;
        let start_time_stamp = float(take(33)?.ok_or(Error::Framing)?)?;
        let alliance_filter = take(34)?.map(alliance).transpose()?;
        strict::small(r, 0, Error::Framing)?;
        let sparse = checkpoint && self.0.sparse_first && members == SPARSE;
        if (first || !checkpoint) && members & FULL != FULL && !sparse {
            return Err(Error::Framing);
        }
        if start_time_stamp <= 0.
            || effect_type_net_guid & 1 == 0
            || transient == Some(true)
            || wait_on_actor_net_guid.is_some_and(|id| id != 0)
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

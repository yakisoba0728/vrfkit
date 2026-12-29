#![forbid(unsafe_code)]

//! ActiveGameplayEffects fast-array payloads. ClassNetCache envelopes
//! contain exactly one function body. An unrecognized item rejects the
//! delta while the enclosing record remains available to the caller.

use crate::{
    MAX_ELEMENTS,
    fastarray::{ChecksumMode, Header, read_header},
    strict,
};
use smallvec::SmallVec;
use std::collections::HashSet;
use vrf_base::{Cursor, Fault};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Window {
    Body,
    ClassNetCache,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Delta {
    pub header: Header,
    pub deleted_replication_ids: Vec<i32>,
    pub changed_items: Vec<ActiveGameplayEffect>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ActiveGameplayEffect {
    pub replication_id: i32,
    pub definition_net_guid: u32,
    pub modified_attributes: Vec<ModifiedAttribute>,
    pub duration: f32,
    pub period: f32,
    pub chance_to_apply_to_target: f32,
    pub evaluated_magnitudes: Vec<f32>,
    pub stack_count: i32,
    pub context: EffectContext,
    pub level: f32,
    pub start_server_world_time: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ModifiedAttribute {
    pub name: String,
    pub owner_net_guid: u32,
    pub total_magnitude: f32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EffectContext {
    pub source_net_guid: Option<u32>,
    pub causer_net_guid: Option<u32>,
    pub extra_word: Option<u32>,
    pub associated_net_guid: Option<u32>,
}

#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    Bits(#[from] Fault),
    #[error("invalid ActiveGameplayEffects window or ClassNetCache framing")]
    Window,
    #[error("invalid FastArray header or unsupported struct-delta flag")]
    Header,
    #[error("unexpected member, index or terminator: expected {expected}, got {actual}")]
    Layout { expected: u32, actual: u32 },
    #[error("unconsumed bits in a gameplay-effect window")]
    Residual,
    #[error("non-minimal packed integer")]
    Packed,
    #[error("gameplay-effect element count exceeds the limit")]
    Count,
    #[error("non-finite gameplay-effect value")]
    NonFinite,
    #[error("unmeasured constant, reference or context flags")]
    Unsupported,
    #[error("repeated replication ID within one gameplay-effect delta")]
    DuplicateId,
    #[error("invalid or inconsistent gameplay attribute field path")]
    AttributePath,
}

type Result<T> = std::result::Result<T, Error>;

pub fn decode(payload: &[u8], bits: u32, window: Window) -> Result<Delta> {
    decode_reader(strict::window(payload, bits, Error::Window)?, window)
}

pub fn class_net_cache_body(mut r: Cursor<'_>) -> Result<Cursor<'_>> {
    if r.read_uint(37)? != 1 || u64::from(packed(&mut r)?) != r.remaining() {
        return Err(Error::Window);
    }
    Ok(r)
}

pub fn decode_reader(source: Cursor<'_>, window: Window) -> Result<Delta> {
    let mut r = match window {
        Window::ClassNetCache => class_net_cache_body(source)?,
        Window::Body => source,
    };
    let header = read_header(&mut r, ChecksumMode::Absent).ok_or(Error::Header)?;
    if header.num_deletes.max(header.num_changed) > MAX_ELEMENTS {
        return Err(Error::Count);
    }
    let n = (header.num_deletes + header.num_changed) as usize;
    let mut few = SmallVec::<[i32; 8]>::new();
    let mut many = (n > few.inline_size()).then(|| HashSet::with_capacity(n));
    let mut check = |id| {
        let fresh = match many.as_mut() {
            Some(set) => set.insert(id),
            None if few.contains(&id) => false,
            None => {
                few.push(id);
                true
            }
        };
        fresh.then_some(()).ok_or(Error::DuplicateId)
    };
    let mut deleted_replication_ids = Vec::with_capacity(header.num_deletes as usize);
    for _ in 0..header.num_deletes {
        let n = r.read_i32()?;
        check(n)?;
        deleted_replication_ids.push(n);
    }
    let mut changed_items = Vec::with_capacity(header.num_changed.min(8) as usize);
    for _ in 0..header.num_changed {
        let effect = ActiveGameplayEffect::read(&mut r)?;
        check(effect.replication_id)?;
        changed_items.push(effect);
    }
    if !r.at_end() {
        return Err(Error::Residual);
    }
    Ok(Delta {
        header,
        deleted_replication_ids,
        changed_items,
    })
}

fn packed(r: &mut Cursor<'_>) -> Result<u32> {
    strict::packed(r, Error::Packed)
}
fn key(r: &mut Cursor<'_>, expected: u32) -> Result<()> {
    let actual = packed(r)?;
    (actual == expected)
        .then_some(())
        .ok_or(Error::Layout { expected, actual })
}
fn number(r: &mut Cursor<'_>) -> Result<f32> {
    let f = r.read_f32()?;
    f.is_finite().then_some(f).ok_or(Error::NonFinite)
}
fn constant(r: &mut Cursor<'_>, width: u32, value: u64) -> Result<()> {
    (r.read_bits(width)? == value)
        .then_some(())
        .ok_or(Error::Unsupported)
}

fn field<T>(
    r: &mut Cursor<'_>,
    handle: u32,
    read: impl FnOnce(&mut Cursor<'_>) -> Result<T>,
) -> Result<T> {
    let size = strict::header(r, handle, Error::Packed, |actual| Error::Layout {
        expected: handle + 1,
        actual,
    })?;
    let mut payload = r.sub_reader(size.into())?;
    let value = read(&mut payload)?;
    payload.at_end().then_some(value).ok_or(Error::Residual)
}

fn list<T>(r: &mut Cursor<'_>, read: impl Fn(&mut Cursor<'_>) -> Result<T>) -> Result<Vec<T>> {
    let count = packed(r)?;
    if count > MAX_ELEMENTS {
        return Err(Error::Count);
    }
    let mut result = Vec::with_capacity(count.min(16) as usize);
    for i in 1..=count {
        key(r, i)?;
        result.push(read(r)?);
        key(r, 0)?;
    }
    key(r, 0)?;
    Ok(result)
}

impl ActiveGameplayEffect {
    fn read(r: &mut Cursor<'_>) -> Result<Self> {
        let replication_id = r.read_i32()?;
        let definition_net_guid = field(r, 26, packed)?;
        if definition_net_guid & 1 == 0 {
            return Err(Error::Unsupported);
        }
        let modified_attributes = field(r, 27, |b| list(b, ModifiedAttribute::read))?;
        let duration = field(r, 33, number)?;
        let period = field(r, 34, number)?;
        let chance_to_apply_to_target = field(r, 35, number)?;
        for h in [36, 37] {
            field(r, h, |b| constant(b, 1, 1))?;
        }
        let evaluated_magnitudes = field(r, 38, |b| list(b, |elem| field(elem, 39, number)))?;
        let stack_count = field(r, 41, |b| Ok(b.read_i32()?))?;
        field(r, 42, |b| constant(b, 16, 0))?;
        let context = field(r, 45, EffectContext::read)?;
        let level = field(r, 46, number)?;
        for (h, width) in [(47, 2), (48, 16)] {
            field(r, h, |b| constant(b, width, 0))?;
        }
        let start_server_world_time = field(r, 51, number)?;
        key(r, 0)?;
        Ok(Self {
            replication_id,
            definition_net_guid,
            modified_attributes,
            duration,
            period,
            chance_to_apply_to_target,
            evaluated_magnitudes,
            stack_count,
            context,
            level,
            start_server_world_time,
        })
    }
}

impl ModifiedAttribute {
    fn name(r: &mut Cursor<'_>) -> Result<String> {
        let count = r.clone().read_i32()?;
        let text = r.read_fstring(1024)?;
        if text.is_empty() || text.contains('\0') || count != text.len() as i32 + 1 {
            return Err(Error::AttributePath);
        }
        Ok(text)
    }

    fn read(r: &mut Cursor<'_>) -> Result<Self> {
        let name = field(r, 28, Self::name)?;
        let (segment, owner) = field(r, 29, |v| {
            if v.read_i32()? != 1 || v.read_bit()? {
                return Err(Error::AttributePath);
            }
            let segment = Self::name(v)?;
            if v.read_i32()? != 0 {
                return Err(Error::AttributePath);
            }
            Ok((segment, packed(v)?))
        })?;
        let owner_net_guid = field(r, 30, packed)?;
        if owner_net_guid & 1 == 0 || owner_net_guid != owner || segment != name {
            return Err(Error::AttributePath);
        }
        Ok(Self {
            name,
            owner_net_guid,
            total_magnitude: field(r, 31, number)?,
        })
    }
}

impl EffectContext {
    fn read(r: &mut Cursor<'_>) -> Result<Self> {
        constant(r, 9, 3)?;
        let flags = r.read_bits(7)?;
        if flags > 3 {
            return Err(Error::Unsupported);
        }
        let source_net_guid = (flags & 1 != 0).then(|| packed(r)).transpose()?;
        let causer_net_guid = (flags & 2 != 0).then(|| packed(r)).transpose()?;
        let extra = r.read_bits(2)?;
        let extra_word = (extra & 1 != 0).then(|| r.read_u32()).transpose()?;
        let associated_net_guid = (extra & 2 != 0).then(|| packed(r)).transpose()?;
        let refs = [source_net_guid, causer_net_guid, associated_net_guid];
        if refs.contains(&Some(0)) || (extra != 0 && source_net_guid.is_none()) {
            return Err(Error::Unsupported);
        }
        Ok(Self {
            source_net_guid,
            causer_net_guid,
            extra_word,
            associated_net_guid,
        })
    }
}

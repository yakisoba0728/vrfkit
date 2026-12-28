//! The measured `AresAbilitySystemComponent.ActiveGameplayEffects` FastArray.
//!
//! [`decode`] is opt-in. Supply the original raw window and choose its framing
//! from the source row, never by trying alternatives. The caller establishes
//! the component, declaration and build. The fifteen zero-based member handles,
//! their nested declarations and cross-checks are documented in
//! `docs/GAS_AND_PATCHVOLUME_INVESTIGATION.md`.
//!
//! A changed item can be a repeat or refresh. Its replication ID belongs to
//! one component, not to an actor or an ability. The raw row remains the source
//! for unsupported variants. There is no partial result on error.

use std::collections::HashSet;
use vrf_bitio::{BitError, BitReader};

use crate::fastarray::{ChecksumMode, Header, read_header};
use crate::wire::field_width;

#[cfg(test)]
mod tests;

/// Framing of the supplied bits. Both variants contain exactly one delta.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Window {
    /// `_cnc_h1`, `__vrfkit_chained_cnc_h1__` or the whole named
    /// `ActiveGameplayEffects` body. Do not feed it RPC parameter fragments.
    Body,
    /// Includes the ClassNetCache handle and width prefix. Used for a
    /// preserved RepLayout tail and the wall trap's whole unresolved block.
    ClassNetCache,
}

/// One complete, ordered update. A checkpoint represents its own snapshot.
#[derive(Debug, Clone, PartialEq)]
pub struct Delta {
    pub header: Header,
    pub deleted_replication_ids: Vec<i32>,
    pub changed_items: Vec<ActiveGameplayEffect>,
}

/// The changing fields of one item. DynamicGrantedTags and DynamicAssetTags
/// are accepted only as the measured single set bit, PredictionKey only as
/// two zero bits, and GrantedAbilitySpecs and GrantedAbilityHandles only as
/// empty arrays. No gameplay values are inferred from those constants.
#[derive(Debug, Clone, PartialEq)]
pub struct ActiveGameplayEffect {
    pub replication_id: i32,
    /// `Spec.Def`. Resolve against the same replay stream's NetGUID registry.
    pub definition_net_guid: u32,
    pub modified_attributes: Vec<ModifiedAttribute>,
    pub duration: f32,
    pub period: f32,
    pub chance_to_apply_to_target: f32,
    /// `Spec.Modifiers[].EvaluatedMagnitude`. The two arrays can differ in
    /// length and are never paired by index.
    pub evaluated_magnitudes: Vec<f32>,
    pub stack_count: i32,
    pub context: EffectContext,
    pub level: f32,
    /// Server world clock in seconds. Its origin differs from replay time.
    pub start_server_world_time: f32,
}

/// A modified attribute, with its inline field path checked against the
/// independently serialized attribute name and owner.
#[derive(Debug, Clone, PartialEq)]
pub struct ModifiedAttribute {
    pub name: String,
    pub owner_net_guid: u32,
    pub total_magnitude: f32,
}

/// Optional references in `Spec.EffectContext`, in wire order. Source and
/// causer are associations, never player credit. The last reference often
/// names an equippable. The word preceding it has no established meaning.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EffectContext {
    pub source_net_guid: Option<u32>,
    pub causer_net_guid: Option<u32>,
    pub extra_word: Option<u32>,
    pub associated_net_guid: Option<u32>,
}

/// Why an entire gameplay-effect window was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error(transparent)]
    Bits(#[from] BitError),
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

// Match the array walker's per-array limit even in core-only builds.
const MAX_COUNT: u32 = 4096;
const CNC_SLOTS: u32 = 37;

/// Decode the complete measured item schema, including its two nested arrays.
/// Require exactly `ceil(bit_count / 8)` bytes with zero padding. For a
/// borrowed window sharing its last byte with another field, use [`decode_reader`].
pub fn decode(payload: &[u8], bit_count: u32, window: Window) -> Result<Delta, Error> {
    decode_reader(
        crate::wire::window(payload, bit_count, Error::Window)?,
        window,
    )
}

/// Return the complete body of one measured ClassNetCache window after
/// checking the 37-slot handle and the exact, minimally encoded bit count.
/// A retained child can be compared against these bits before decoding.
pub fn class_net_cache_body(mut r: BitReader<'_>) -> Result<BitReader<'_>, Error> {
    if r.read_serialized_int(CNC_SLOTS)? != 1 || u64::from(packed(&mut r)?) != r.bits_remaining() {
        return Err(Error::Window);
    }
    Ok(r)
}

/// Decode exactly the remaining bits, including an optional ClassNetCache
/// prefix selected from the source. The window may start inside a byte.
pub fn decode_reader(mut r: BitReader<'_>, window: Window) -> Result<Delta, Error> {
    if window == Window::ClassNetCache {
        r = class_net_cache_body(r)?;
    }
    let header = read_header(&mut r, ChecksumMode::Absent).ok_or(Error::Header)?;
    if header.num_changed > MAX_COUNT || header.num_deletes > MAX_COUNT {
        return Err(Error::Count);
    }
    // Most deltas contain only one or two IDs. Use one set across both
    // lists, with a bounded linear scan for small deltas and hashing above it.
    let total = (header.num_changed + header.num_deletes) as usize;
    let mut small = [0; 8];
    let mut used = 0;
    let mut large = (total > small.len()).then(|| HashSet::with_capacity(total));
    let mut insert = |id| {
        if let Some(ids) = &mut large {
            return ids.insert(id);
        }
        if small[..used].contains(&id) {
            return false;
        }
        small[used] = id;
        used += 1;
        true
    };
    let mut deleted_replication_ids = Vec::with_capacity(header.num_deletes as usize);
    for _ in 0..header.num_deletes {
        let id = r.read_i32()?;
        if !insert(id) {
            return Err(Error::DuplicateId);
        }
        deleted_replication_ids.push(id);
    }
    let mut changed_items = Vec::with_capacity(header.num_changed.min(8) as usize);
    for _ in 0..header.num_changed {
        let change = item(&mut r)?;
        if !insert(change.replication_id) {
            return Err(Error::DuplicateId);
        }
        changed_items.push(change);
    }
    end(&r)?;
    Ok(Delta {
        header,
        deleted_replication_ids,
        changed_items,
    })
}

fn end(r: &BitReader<'_>) -> Result<(), Error> {
    if !r.at_end() {
        return Err(Error::Residual);
    }
    Ok(())
}

fn packed(r: &mut BitReader<'_>) -> Result<u32, Error> {
    r.read_minimal_int_packed()?.ok_or(Error::Packed)
}

fn expect(r: &mut BitReader<'_>, expected: u32) -> Result<(), Error> {
    let actual = packed(r)?;
    if actual != expected {
        return Err(Error::Layout { expected, actual });
    }
    Ok(())
}

fn field<T>(
    r: &mut BitReader<'_>,
    handle: u32,
    read: impl FnOnce(&mut BitReader<'_>) -> Result<T, Error>,
) -> Result<T, Error> {
    let width = field_width(r, handle, Error::Packed, |actual| Error::Layout {
        expected: handle + 1,
        actual,
    })?;
    let mut value = r.sub_reader(width.into())?;
    let result = read(&mut value)?;
    end(&value)?;
    Ok(result)
}

// Both measured arrays are complete, ordered snapshots. Sparse or repeated
// indices would make the positions of the returned values ambiguous.
fn array<T>(
    r: &mut BitReader<'_>,
    read: impl Fn(&mut BitReader<'_>) -> Result<T, Error>,
) -> Result<Vec<T>, Error> {
    let count = packed(r)?;
    if count > MAX_COUNT {
        return Err(Error::Count);
    }
    let mut items = Vec::with_capacity(count.min(16) as usize);
    for index in 0..count {
        expect(r, index + 1)?;
        items.push(read(r)?);
        expect(r, 0)?;
    }
    expect(r, 0)?;
    Ok(items)
}

fn float(r: &mut BitReader<'_>) -> Result<f32, Error> {
    let value = r.read_f32()?;
    if !value.is_finite() {
        return Err(Error::NonFinite);
    }
    Ok(value)
}

fn constant(r: &mut BitReader<'_>, width: u32, expected: u64) -> Result<(), Error> {
    if r.read_bits(width)? != expected {
        return Err(Error::Unsupported);
    }
    Ok(())
}

fn item(r: &mut BitReader<'_>) -> Result<ActiveGameplayEffect, Error> {
    let replication_id = r.read_i32()?;
    let definition_net_guid = field(r, 26, packed)?;
    // Every measured Def and attribute owner is a static NetGUID.
    if definition_net_guid & 1 == 0 {
        return Err(Error::Unsupported);
    }
    let modified_attributes = field(r, 27, |v| array(v, attribute))?;
    let duration = field(r, 33, float)?;
    let period = field(r, 34, float)?;
    let chance_to_apply_to_target = field(r, 35, float)?;
    field(r, 36, |v| constant(v, 1, 1))?;
    field(r, 37, |v| constant(v, 1, 1))?;
    let evaluated_magnitudes = field(r, 38, |v| array(v, |e| field(e, 39, float)))?;
    let stack_count = field(r, 41, |v| Ok(v.read_i32()?))?;
    field(r, 42, |v| constant(v, 16, 0))?;
    let context = field(r, 45, context)?;
    let level = field(r, 46, float)?;
    field(r, 47, |v| constant(v, 2, 0))?;
    field(r, 48, |v| constant(v, 16, 0))?;
    let start_server_world_time = field(r, 51, float)?;
    expect(r, 0)?;
    Ok(ActiveGameplayEffect {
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

fn attribute_name(r: &mut BitReader<'_>) -> Result<String, Error> {
    let count = r.clone().read_i32()?;
    let name = r.read_fstring(1024)?;
    // This representation always uses a positive byte count and terminator.
    if name.is_empty() || name.contains('\0') || count != name.len() as i32 + 1 {
        return Err(Error::AttributePath);
    }
    Ok(name)
}

fn attribute(r: &mut BitReader<'_>) -> Result<ModifiedAttribute, Error> {
    let name = field(r, 28, attribute_name)?;
    let (path_name, path_owner) = field(r, 29, |v| {
        // One path segment, literal FName, no instance suffix, then its owner.
        if v.read_i32()? != 1 || v.read_bit()? {
            return Err(Error::AttributePath);
        }
        let segment = attribute_name(v)?;
        if v.read_i32()? != 0 {
            return Err(Error::AttributePath);
        }
        Ok((segment, packed(v)?))
    })?;
    let owner_net_guid = field(r, 30, packed)?;
    if path_name != name || path_owner != owner_net_guid || owner_net_guid & 1 == 0 {
        return Err(Error::AttributePath);
    }
    let total_magnitude = field(r, 31, float)?;
    Ok(ModifiedAttribute {
        name,
        owner_net_guid,
        total_magnitude,
    })
}

fn context(r: &mut BitReader<'_>) -> Result<EffectContext, Error> {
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
    if (source_net_guid.is_none() && extra != 0)
        || [source_net_guid, causer_net_guid, associated_net_guid].contains(&Some(0))
    {
        return Err(Error::Unsupported);
    }
    Ok(EffectContext {
        source_net_guid,
        causer_net_guid,
        extra_word,
        associated_net_guid,
    })
}

//! Exact NetGUID windows and measured sparse or dense property and RPC arrays.
//!
//! The caller verifies the enclosing property or RPC, branch and live
//! declarations before decoding. Handles here are zero-based. A refusal
//! returns no partial rows. Keep the original window and its source identity.
//! Object references are local to their stream or checkpoint.

use crate::wire;
use vrf_bitio::{BitError, BitReader};

#[cfg(feature = "array")]
pub mod delta;
#[cfg(feature = "array")]
pub mod fragments;
mod recon;
mod references;
mod rewards;
mod rift;
mod selection;
pub mod value;
pub use recon::{RevealDelta, RevealDuration, RevealLayout, RevealWrite};
pub use references::ReferenceList;
pub use rewards::{RewardWrite, TrackedRewards, tracked_rewards};
pub use rift::{RiftTimer, RiftUpdate};
pub use selection::{Selection, SelectionAttachment, SelectionLayout};

#[cfg(test)]
mod tests;

/// An error rejects the whole supplied window.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error(transparent)]
    Bits(#[from] BitError),
    #[error(transparent)]
    Text(#[from] crate::FTextTreeError),
    #[error("unmeasured array layout or parent handle")]
    Scope,
    #[error("unexpected array count, index, member, width or terminator")]
    Layout,
    #[error("invalid padding, packed value or residual bits")]
    Window,
    #[error("unmeasured array value or reference")]
    Value,
}

type Result<T> = std::result::Result<T, Error>;

pub(crate) fn expect(r: &mut BitReader<'_>, key: u8) -> Result<()> {
    wire::expect_small(r, key, Error::Layout)
}

pub(crate) fn packed(r: &mut BitReader<'_>) -> Result<u32> {
    r.read_minimal_int_packed()?.ok_or(Error::Window)
}

/// A complete ordered update. Counts, indices, handles and terminators
/// fit one group. A switch string's bit width can require two.
fn dense<T>(
    raw: &[u8],
    bits: u32,
    counts: std::ops::RangeInclusive<u8>,
    mut row: impl FnMut(&mut BitReader<'_>, &[T]) -> Result<T>,
) -> Result<Vec<T>> {
    wire::small_array(
        raw,
        bits,
        counts,
        Error::Layout,
        Error::Window,
        |r, seen, _| {
            let value = row(r, seen)?;
            expect(r, 0)?;
            Ok(value)
        },
    )
}

pub(crate) fn member<'a>(r: &mut BitReader<'a>, handle: u8) -> Result<BitReader<'a>> {
    expect(r, handle + 1)?;
    let bits = packed(r)?;
    Ok(r.sub_reader(bits.into())?)
}

pub(crate) fn fixed(r: &mut BitReader<'_>, handle: u8, bits: u8) -> Result<()> {
    expect(r, handle + 1)?;
    expect(r, bits)
}

/// One complete, minimally packed NetGUID. The caller must first establish
/// the field's type. A null reference and a static reference remain distinct
/// from a dynamic one. This function does not look up the referenced object.
pub fn net_guid(raw: &[u8], bits: u32) -> Result<u32> {
    wire::exact_packed(wire::window(raw, bits, Error::Window)?, Error::Window)
}

/// The dynamic inventory and ally references use two or three groups.
fn reference(r: &mut BitReader<'_>, handle: u8) -> Result<u32> {
    let field = member(r, handle)?;
    if !matches!(field.bits_remaining(), 16 | 24) {
        return Err(Error::Layout);
    }
    let guid = wire::exact_packed(field, Error::Window)?;
    (guid & 1 == 0).then_some(guid).ok_or(Error::Value)
}

/// The four signed Int32 members of a declared FGuid, in A, B, C, D order.
/// No byte-order conversion to an external asset catalogue is implied.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AssetId(pub [i32; 4]);

/// One or two complete AttachmentDataAssetIds for the given parent slot.
pub fn attachments(raw: &[u8], bits: u32, parent: u32) -> Result<Vec<AssetId>> {
    if !matches!(parent, 41 | 47 | 48) {
        return Err(Error::Scope);
    }
    dense(raw, bits, 1..=2, |r, _| {
        let mut words = [0; 4];
        for (i, word) in words.iter_mut().enumerate() {
            fixed(r, parent as u8 + 1 + i as u8, 32)?;
            *word = r.read_i32()?;
        }
        Ok(AssetId(words))
    })
}

/// Which declarations the inventory uses for SlotModifiers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModifierLayout {
    /// Two references to independently replicated components.
    Components,
    /// Inline byte pairs starting at inventory slot 14.
    Inline,
    /// Inline byte pairs starting at inventory slot 15.
    Shifted,
}

impl ModifierLayout {
    /// Select by full branch name. Unknown branches have no default layout.
    pub fn for_branch(branch: &str) -> Option<Self> {
        Some(match wire::measured_version(branch)? {
            "11.06" | "11.07" | "11.08" | "11.09" | "11.10" | "11.11" | "12.00" | "12.01"
            | "12.02" | "12.03" => Self::Components,
            "13.09" | "13.10" | "13.11" | "china-13.11" => Self::Shifted,
            _ => Self::Inline,
        })
    }

    /// Zero-based handle of the SlotModifiers parent.
    pub const fn parent(self) -> u32 {
        match self {
            Self::Shifted => 26,
            _ => 25,
        }
    }
}

/// One inline slot modifier. Both values are transmitted bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SlotModifier {
    pub target_slot: u8,
    pub added_compatibility: u8,
}

/// The two representations contain different information.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlotModifiers {
    Components([u32; 2]),
    Inline([SlotModifier; 2]),
}

/// Two distinct component references or two measured inline pairs.
pub fn slot_modifiers(raw: &[u8], bits: u32, layout: ModifierLayout) -> Result<SlotModifiers> {
    let first = layout.parent() as u8 + 1;
    if layout == ModifierLayout::Components {
        let refs = distinct_pair(raw, bits, first)?;
        return Ok(SlotModifiers::Components(refs));
    }
    let pairs = dense(raw, bits, 2..=2, |r, seen| {
        fixed(r, first, 8)?;
        let target_slot = r.read_u8()?;
        fixed(r, first + 1, 8)?;
        let added_compatibility = r.read_u8()?;
        let start = if layout == ModifierLayout::Shifted {
            15
        } else {
            14
        };
        if target_slot != start + seen.len() as u8 || added_compatibility != seen.len() as u8 {
            return Err(Error::Value);
        }
        Ok(SlotModifier {
            target_slot,
            added_compatibility,
        })
    })?;
    Ok(SlotModifiers::Inline([pairs[0], pairs[1]]))
}

/// One MultiContents delta. Unwritten indices have no value in this update.
/// A new capacity of zero clears all previous contents.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MultiContents {
    pub capacity: u8,
    /// Zero-based wire index and item actor NetGUID for each explicit write.
    pub writes: Vec<(u8, u32)>,
}

/// Ordered array deltas. Each occupied slot advances the one-based index,
/// bounding work and memory even if nothing follows the capacity. As in
/// `small_array`, each callback consumes its own element terminator.
fn sparse<T>(
    raw: &[u8],
    bits: u32,
    max: u8,
    row: impl FnMut(&mut BitReader<'_>, u8) -> Result<T>,
) -> Result<(u8, Vec<T>)> {
    let mut r = wire::window(raw, bits, Error::Window)?;
    let result = sparse_reader(&mut r, max, row)?;
    r.at_end().then_some(result).ok_or(Error::Window)
}

fn sparse_reader<T>(
    r: &mut BitReader<'_>,
    max: u8,
    mut row: impl FnMut(&mut BitReader<'_>, u8) -> Result<T>,
) -> Result<(u8, Vec<T>)> {
    let capacity = packed(r)?;
    if capacity > u32::from(max) {
        return Err(Error::Layout);
    }
    let mut writes = Vec::new();
    let mut next = 0;
    while let Some(index) = packed(r)?.checked_sub(1) {
        if index < next || index >= capacity {
            return Err(Error::Layout);
        }
        next = index + 1;
        writes.push(row(r, index as u8)?);
    }
    Ok((capacity as u8, writes))
}

/// Read the capacity as well as the sparse writes. An append can write only
/// the last item, and a replacement can leave the end of the list unchanged.
pub fn multi_contents(raw: &[u8], bits: u32) -> Result<MultiContents> {
    let (capacity, writes) = sparse(raw, bits, 4, |r, index| {
        let guid = reference(r, 2)?;
        expect(r, 0)?;
        Ok((index, guid))
    })?;
    let full = writes.len() == capacity as usize;
    let prefix = matches!((capacity, writes.len()), (2 | 3, 1) | (3, 2));
    let append = matches!(writes.as_slice(), [(index, _)] if *index + 1 == capacity);
    if !append && (!(full || prefix) || !writes.iter().map(|w| w.0).eq(0..writes.len() as u8)) {
        return Err(Error::Layout);
    }
    Ok(MultiContents { capacity, writes })
}

fn distinct_pair(raw: &[u8], bits: u32, handle: u8) -> Result<[u32; 2]> {
    let ids = dense(raw, bits, 2..=2, |r, _| reference(r, handle))?;
    if ids[0] == ids[1] {
        return Err(Error::Value);
    }
    Ok([ids[0], ids[1]])
}

/// SpecificAllies on TriggerVOLineToTeam. References do not prove playback.
pub fn specific_allies(raw: &[u8], bits: u32, parent: u32) -> Result<[u32; 2]> {
    if !matches!(parent, 16 | 17) {
        return Err(Error::Scope);
    }
    distinct_pair(raw, bits, parent as u8 + 1)
}

/// One transmitted Wwise switch. The single empty pair is explicit data.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VoiceSwitch {
    pub group: String,
    pub state: String,
}

fn switch_text(r: &mut BitReader<'_>, handle: u8) -> Result<String> {
    let mut field = member(r, handle)?;
    if !matches!(field.clone().read_i32()?, 0 | 2..=64) {
        return Err(Error::Value);
    }
    let text = field.read_terminated_fstring(64)?;
    if !field.at_end() {
        return Err(Error::Window);
    }
    Ok(text)
}

/// The one empty pair, or two measured match-state and side switches.
/// Only the team RPC has carried the nonempty layout.
pub fn voice_switches(raw: &[u8], bits: u32, parent: u32, team: bool) -> Result<Vec<VoiceSwitch>> {
    if !matches!(parent, 7 | 8) {
        return Err(Error::Scope);
    }
    let switches = dense(raw, bits, 1..=if team { 2 } else { 1 }, |r, _| {
        Ok(VoiceSwitch {
            group: switch_text(r, parent as u8 + 1)?,
            state: switch_text(r, parent as u8 + 2)?,
        })
    })?;
    let valid = match switches.as_slice() {
        [pair] => pair.group.is_empty() && pair.state.is_empty(),
        [first, second] => {
            first.group == "VOBubbleDownMatchState"
                && matches!(first.state.as_str(), "DoingGreat" | "DoingPoorly" | "Tied")
                && second.group == "VOBubbleDownSide"
                && matches!(second.state.as_str(), "Attacker" | "Defender")
        }
        _ => false,
    };
    valid.then_some(switches).ok_or(Error::Value)
}

/// One predicted force module. NetTimestamp is a separate replicated clock.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PredictedForceModule {
    pub source_net_guid: u32,
    pub module_net_guid: u32,
    pub duration_seconds: f32,
    pub character_net_guid: u32,
    pub net_timestamp: f32,
    pub respawn_number: i32,
    pub context_actor_net_guid: u32,
}

/// Read an explicitly empty or single-entry AuthActivePredictedForceModules.
/// The supplied actor is the owning channel's actor at this update.
pub fn predicted_force_module(
    raw: &[u8],
    bits: u32,
    actor: u32,
) -> Result<Option<PredictedForceModule>> {
    let mut modules = dense(raw, bits, 0..=1, |r, _| {
        let static_ref = |r: &mut BitReader<'_>, h| {
            let field = member(r, h)?;
            if field.bits_remaining() != 16 {
                return Err(Error::Layout);
            }
            let guid = wire::exact_packed(field, Error::Window)?;
            (guid & 1 != 0).then_some(guid).ok_or(Error::Value)
        };
        let source_net_guid = static_ref(r, 3)?;
        let module_net_guid = static_ref(r, 4)?;
        fixed(r, 5, 32)?;
        let duration_seconds = r.read_f32()?;
        let character = member(r, 6)?;
        if !matches!(character.bits_remaining(), 8 | 16 | 24) {
            return Err(Error::Layout);
        }
        let character_net_guid = wire::exact_packed(character, Error::Window)?;
        fixed(r, 7, 32)?;
        let net_timestamp = r.read_f32()?;
        fixed(r, 8, 32)?;
        let respawn_number = r.read_i32()?;
        let context_actor_net_guid = wire::exact_packed(member(r, 9)?, Error::Window)?;
        if actor == 0
            || actor & 1 != 0
            || actor != character_net_guid
            || duration_seconds != 0.
            || context_actor_net_guid != 0
            || respawn_number < 0
            || !net_timestamp.is_finite()
            || net_timestamp <= 0.
            || (f64::from(net_timestamp) * 128.).fract() != 0.
        {
            return Err(Error::Value);
        }
        Ok(PredictedForceModule {
            source_net_guid,
            module_net_guid,
            duration_seconds,
            character_net_guid,
            net_timestamp,
            respawn_number,
            context_actor_net_guid,
        })
    })?;
    Ok(modules.pop())
}

/// One entry in ModulesCleanedUpByServer. The three-bit module type is a
/// code, distinct from the class reference in a predicted force module.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ForceHandle {
    pub handle_number: u32,
    pub module_type: u8,
}

/// One through ten unique handles from NetMulticastEnforceEndOfLifeCleanup.
pub fn force_cleanup(raw: &[u8], bits: u32) -> Result<Vec<ForceHandle>> {
    dense(raw, bits, 1..=10, |r, seen| {
        fixed(r, 1, 32)?;
        let handle_number = r.read_u32()?;
        fixed(r, 2, 3)?;
        let module_type = r.read_bits(3)? as u8;
        if handle_number == 0
            || module_type > 3
            || seen
                .iter()
                .any(|h: &ForceHandle| h.handle_number == handle_number)
        {
            return Err(Error::Value);
        }
        Ok(ForceHandle {
            handle_number,
            module_type,
        })
    })
}

/// Six explicit members of one ReplicatedAbilityTunings element. Keep
/// every value independently. For example, an element with a class
/// reference can also carry a true boolean.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AbilityTuningValues {
    /// Index in the current stream's NetworkGameplayTagNodeIndex group.
    pub tag_index: u32,
    /// The transmitted three-bit code. No type names are inferred.
    pub type_code: u8,
    pub bool_value: bool,
    pub int_value: i32,
    pub float_value: f32,
    /// A static class reference or explicit zero.
    pub class_net_guid: u32,
}

impl AbilityTuningValues {
    // The wire always contains all four value slots. Check the observed
    // combinations, including positive zero bits in an unused float.
    fn measured(self) -> bool {
        match (
            self.type_code,
            self.bool_value,
            self.int_value,
            self.float_value.to_bits(),
            self.class_net_guid,
        ) {
            (0, _, 0, 0, 0) | (1, false, 1.., 0, 0) | (3, false, 0, 0, 0) => true,
            (2, false, 0, _, 0) => {
                self.float_value.is_finite() && self.float_value.is_sign_positive()
            }
            (3, _, 0, 0, guid @ 128..=16383) => guid & 1 == 1,
            _ => false,
        }
    }
}

/// Complete, ordered ReplicatedAbilityTunings. The caller checks the
/// declaring component, the live tag names and any class registrations.
pub fn ability_tunings(raw: &[u8], bits: u32) -> Result<Vec<AbilityTuningValues>> {
    let items = dense(raw, bits, 1..=19, |r, seen: &[AbilityTuningValues]| {
        let tag_index = wire::exact_packed(member(r, 3)?, Error::Window)?;
        fixed(r, 4, 3)?;
        let type_code = r.read_bits(3)? as u8;
        fixed(r, 5, 1)?;
        let bool_value = r.read_bit()?;
        fixed(r, 6, 32)?;
        let int_value = r.read_i32()?;
        fixed(r, 7, 32)?;
        let float_value = r.read_f32()?;
        let class_net_guid = wire::exact_packed(member(r, 8)?, Error::Window)?;
        let item = AbilityTuningValues {
            tag_index,
            type_code,
            bool_value,
            int_value,
            float_value,
            class_net_guid,
        };
        if !(1..=16383).contains(&tag_index)
            || seen.iter().any(|prior| prior.tag_index == tag_index)
            || !item.measured()
        {
            return Err(Error::Value);
        }
        Ok(item)
    })?;
    match items.len() {
        1..=7 | 9 | 10 | 14 | 19 => Ok(items),
        _ => Err(Error::Layout),
    }
}

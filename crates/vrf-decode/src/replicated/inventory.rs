#![forbid(unsafe_code)]

//! Ordered inventory, cosmetics, ability tunings and cleanup calls.

use super::{
    Error, ModifierLayout, Result, SelectionLayout, dense, dynamic, end, exact, field, fixed, guid,
    small, sparse, window,
};
use vrf_base::Cursor;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AssetId(pub [i32; 4]);

fn asset_id(r: &mut Cursor<'_>, first: u32) -> Result<AssetId> {
    let mut id = AssetId([0; 4]);
    for (offset, slot) in id.0.iter_mut().enumerate() {
        fixed(r, first + offset as u32, 32)?;
        *slot = r.read_i32()?;
    }
    Ok(id)
}

pub fn attachments(raw: &[u8], bits: u32, parent: u32) -> Result<Vec<AssetId>> {
    if !matches!(parent, 41 | 47 | 48) {
        return Err(Error::Scope);
    }
    dense(window(raw, bits)?, 1..=2, |r, _| asset_id(r, parent + 1))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlotModifier {
    pub target_slot: u8,
    pub added_compatibility: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotModifiers {
    Components([u32; 2]),
    Inline([SlotModifier; 2]),
}

fn pair(r: Cursor<'_>, h: u32) -> Result<[u32; 2]> {
    let ids = dense(r, 2..=2, |r, _| dynamic(r, h))?;
    if ids[0] == ids[1] {
        return Err(Error::Value);
    }
    Ok([ids[0], ids[1]])
}

pub fn slot_modifiers(raw: &[u8], bits: u32, layout: ModifierLayout) -> Result<SlotModifiers> {
    let input = window(raw, bits)?;
    let base = layout.parent() + 1;
    if layout == ModifierLayout::Components {
        return pair(input, base).map(SlotModifiers::Components);
    }
    let rows = dense(input, 2..=2, |r, prior| {
        fixed(r, base, 8)?;
        let target_slot = r.read_u8()?;
        fixed(r, base + 1, 8)?;
        let added_compatibility = r.read_u8()?;
        let index = prior.len() as u8;
        if target_slot != 14 + u8::from(layout == ModifierLayout::Shifted) + index
            || added_compatibility != index
        {
            return Err(Error::Value);
        }
        Ok(SlotModifier {
            target_slot,
            added_compatibility,
        })
    })?;
    Ok(SlotModifiers::Inline([rows[0], rows[1]]))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MultiContents {
    pub capacity: u8,
    pub writes: Vec<(u8, u32)>,
}

pub fn multi_contents(raw: &[u8], bits: u32) -> Result<MultiContents> {
    let mut input = window(raw, bits)?;
    let (capacity, writes) = sparse(&mut input, 4, |r, i| {
        let id = dynamic(r, 2)?;
        small(r, 0)?;
        Ok((i, id))
    })?;
    end(&input)?;
    let n = writes.len() as u8;
    let append = matches!(writes.as_slice(),[(i,_)] if *i+1==capacity);
    let prefix = matches!((capacity, n), (2 | 3, 1) | (3, 2));
    if !append && (!(prefix || n == capacity) || !writes.iter().map(|w| w.0).eq(0..n)) {
        return Err(Error::Layout);
    }
    Ok(MultiContents { capacity, writes })
}

pub fn specific_allies(raw: &[u8], bits: u32, parent: u32) -> Result<[u32; 2]> {
    if !matches!(parent, 16 | 17) {
        return Err(Error::Scope);
    }
    pair(window(raw, bits)?, parent + 1)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VoiceSwitch {
    pub group: String,
    pub state: String,
}

fn switch(mut value: Cursor<'_>) -> Result<String> {
    if !matches!(value.clone().read_i32()?, 0 | 2..=64) {
        return Err(Error::Value);
    }
    let s = value.read_terminated_fstring(64)?;
    end(&value)?;
    Ok(s)
}

pub fn voice_switches(raw: &[u8], bits: u32, parent: u32, team: bool) -> Result<Vec<VoiceSwitch>> {
    if !matches!(parent, 7 | 8) {
        return Err(Error::Scope);
    }
    let rows = dense(window(raw, bits)?, 1..=1 + u8::from(team), |r, _| {
        Ok(VoiceSwitch {
            group: switch(field(r, parent + 1)?)?,
            state: switch(field(r, parent + 2)?)?,
        })
    })?;
    match rows.as_slice() {
        [one] if one.group.is_empty() && one.state.is_empty() => Ok(rows),
        [a, b]
            if a.group == "VOBubbleDownMatchState"
                && matches!(a.state.as_str(), "DoingGreat" | "DoingPoorly" | "Tied")
                && b.group == "VOBubbleDownSide"
                && matches!(b.state.as_str(), "Attacker" | "Defender") =>
        {
            Ok(rows)
        }
        _ => Err(Error::Value),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Selection {
    pub equippable: u32,
    pub skin: u32,
    pub skin_level: u32,
    pub chroma: u32,
    pub charm: u32,
    pub charm_level: u32,
    pub guid: AssetId,
    pub dynamic_mappings_present: bool,
    pub attachments: Vec<SelectionAttachment>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SelectionAttachment {
    pub socket: u32,
    pub attachment: u32,
}

impl Selection {
    pub fn references(&self) -> impl Iterator<Item = u32> + '_ {
        [
            self.equippable,
            self.skin,
            self.skin_level,
            self.chroma,
            self.charm,
            self.charm_level,
        ]
        .into_iter()
        .chain(
            self.attachments
                .iter()
                .flat_map(|p| [p.socket, p.attachment]),
        )
        .filter(|&v| v != 0)
    }
    pub fn leaf_count(&self) -> usize {
        10 + usize::from(self.dynamic_mappings_present) + 2 * self.attachments.len()
    }
}

fn asset(r: &mut Cursor<'_>, h: u32, nullable: bool) -> Result<u32> {
    let id = guid(r, h, &[8, 16])?;
    (id & 1 == 1 || (nullable && id == 0))
        .then_some(id)
        .ok_or(Error::Value)
}

fn selection_pairs(input: Cursor<'_>, h: u32) -> Result<Vec<SelectionAttachment>> {
    dense(input, 1..=2, |v, _| {
        Ok(SelectionAttachment {
            socket: asset(v, h + 1, false)?,
            attachment: asset(v, h + 2, false)?,
        })
    })
}

/// A standalone SelectedV2 attachment member. Both references are static,
/// minimally packed assets. The old layout has no projected child rows.
pub fn selection_attachments(
    raw: &[u8],
    bits: u32,
    layout: SelectionLayout,
) -> Result<Vec<SelectionAttachment>> {
    if layout != SelectionLayout::Standard {
        return Err(Error::Scope);
    }
    selection_pairs(window(raw, bits)?, layout.attachments())
}

pub fn selected(raw: &[u8], bits: u32, layout: SelectionLayout) -> Result<Vec<Selection>> {
    dense(window(raw, bits)?, 1..=21, |r, _| {
        let equippable = asset(r, 3, false)?;
        let skin = asset(r, 4, false)?;
        let skin_level = asset(r, 5, false)?;
        let chroma = asset(r, 6, false)?;
        let charm = asset(r, 7, true)?;
        let charm_level = asset(r, 8, true)?;
        if (charm == 0) != (charm_level == 0) {
            return Err(Error::Value);
        }
        let guid = asset_id(r, 9)?;
        let dynamic_mappings_present = layout == SelectionLayout::WithMappings;
        if dynamic_mappings_present {
            fixed(r, 13, 0)?;
        }
        let h = layout.attachments();
        let attachments = if r.clone().read_u8()? == 0 {
            Vec::new()
        } else {
            selection_pairs(field(r, h)?, h)?
        };
        Ok(Selection {
            equippable,
            skin,
            skin_level,
            chroma,
            charm,
            charm_level,
            guid,
            dynamic_mappings_present,
            attachments,
        })
    })
}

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

pub fn predicted_force_module(
    raw: &[u8],
    bits: u32,
    actor: u32,
) -> Result<Option<PredictedForceModule>> {
    let mut items = dense(window(raw, bits)?, 0..=1, |r, _| {
        let mut class =
            |h| guid(r, h, &[16]).and_then(|n| (n & 1 != 0).then_some(n).ok_or(Error::Value));
        let source_net_guid = class(3)?;
        let module_net_guid = class(4)?;
        fixed(r, 5, 32)?;
        let duration_seconds = r.read_f32()?;
        let character_net_guid = guid(r, 6, &[8, 16, 24])?;
        fixed(r, 7, 32)?;
        let net_timestamp = r.read_f32()?;
        fixed(r, 8, 32)?;
        let respawn_number = r.read_i32()?;
        let context_actor_net_guid = exact(field(r, 9)?)?;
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
    Ok(items.pop())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ForceHandle {
    pub handle_number: u32,
    pub module_type: u8,
}

pub fn force_cleanup(raw: &[u8], bits: u32) -> Result<Vec<ForceHandle>> {
    dense(window(raw, bits)?, 1..=10, |r, seen: &[ForceHandle]| {
        fixed(r, 1, 32)?;
        let handle_number = r.read_u32()?;
        fixed(r, 2, 3)?;
        let module_type = r.read_bits(3)? as u8;
        if handle_number == 0
            || module_type > 3
            || seen.iter().any(|v| v.handle_number == handle_number)
        {
            return Err(Error::Value);
        }
        Ok(ForceHandle {
            handle_number,
            module_type,
        })
    })
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AbilityTuningValues {
    pub tag_index: u32,
    pub type_code: u8,
    pub bool_value: bool,
    pub int_value: i32,
    pub float_value: f32,
    pub class_net_guid: u32,
}

impl AbilityTuningValues {
    fn supported(&self) -> bool {
        let exact_zero = self.float_value.to_bits() == 0;
        if self.type_code == 2 {
            return self.int_value == 0
                && self.class_net_guid == 0
                && !self.bool_value
                && self.float_value.is_finite()
                && self.float_value.is_sign_positive();
        }
        if !exact_zero {
            return false;
        }
        match self.type_code {
            0 => self.int_value == 0 && self.class_net_guid == 0,
            1 => !self.bool_value && self.int_value > 0 && self.class_net_guid == 0,
            3 => {
                self.int_value == 0
                    && ((!self.bool_value && self.class_net_guid == 0)
                        || ((128..=16383).contains(&self.class_net_guid)
                            && self.class_net_guid & 1 == 1))
            }
            _ => false,
        }
    }
}

pub fn ability_tunings(raw: &[u8], bits: u32) -> Result<Vec<AbilityTuningValues>> {
    let entries = dense(
        window(raw, bits)?,
        1..=19,
        |r, seen: &[AbilityTuningValues]| {
            let tag_index = exact(field(r, 3)?)?;
            fixed(r, 4, 3)?;
            let type_code = r.read_bits(3)? as u8;
            fixed(r, 5, 1)?;
            let bool_value = r.read_bit()?;
            fixed(r, 6, 32)?;
            let int_value = r.read_i32()?;
            fixed(r, 7, 32)?;
            let float_value = r.read_f32()?;
            let class_net_guid = exact(field(r, 8)?)?;
            let value = AbilityTuningValues {
                tag_index,
                type_code,
                bool_value,
                int_value,
                float_value,
                class_net_guid,
            };
            if !value.supported()
                || !(1..=16383).contains(&tag_index)
                || seen.iter().any(|v| v.tag_index == tag_index)
            {
                return Err(Error::Value);
            }
            Ok(value)
        },
    )?;
    matches!(entries.len(), 1..=7 | 9 | 10 | 14 | 19)
        .then_some(entries)
        .ok_or(Error::Layout)
}

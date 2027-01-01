#![forbid(unsafe_code)]

//! Bind the actual property or RPC parameter and every transmitted member.
//! A repeated reward name alone cannot identify one of the nine word slots.

use super::{Budget, Projector};
use crate::{
    enums, is_zero_padded,
    reflection::{Delta, MemberValue, Value},
    replicated,
    wire::{
        checks::{class_package, component},
        same_source,
    },
};
use vrf_base::Cursor;
use vrf_records::{FieldRecord, FieldValue, PacketSchema};

const REWARDS: u32 = 976048801;
const ROUNDS: u32 = 2783881932;
const SPACES: u32 = 3019321445;
const CONTENTS: u32 = 3216223256;
const MODIFIERS: u32 = 94312920;
const ROSTER: u32 = 980191012;
const MATCH_RPC: u32 = 3749552011;
const MATCH_STATE: u32 = 2574452279;

pub(super) fn candidate(crc: u32) -> bool {
    matches!(
        crc,
        REWARDS | ROUNDS | SPACES | CONTENTS | MODIFIERS | ROSTER | MATCH_RPC | MATCH_STATE
    )
}

impl Projector {
    pub(super) fn array(
        &self,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        prior: &mut [FieldRecord],
        budget: &mut Budget,
    ) -> Option<FieldValue> {
        let update = self.decoder.array(schema, row, self.scope)?.ok()?;
        let group = update.binding.field_group();
        let delta = &update.delta;
        let raw = row.raw_bits.as_deref()?;
        match update.binding.compatible_checksum {
            REWARDS => {
                self.actor(row)?;
                // The reward reader also checks the metadata domains and
                // distinguishes the 24-bit resize from the 16-bit clear.
                replicated::tracked_rewards(raw, row.bit_count, row.handle).ok()?;
                let children = reward_children(schema, row, prior, delta)?;
                let value = budget.delta(schema, group, delta)?;
                for (index, word) in children {
                    prior[index].value = FieldValue::I64(word.into());
                }
                return Some(value);
            }
            ROUNDS | MATCH_RPC | MATCH_STATE => self.actor(row)?,
            ROSTER => {
                self.actor(row)?;
                // The roster may explicitly clear a slot. Non-null player
                // states are dynamic and may open later in this timestamp.
                references(delta, |id| id & 1 == 0 && id != row.actor_net_guid)?;
            }
            SPACES => {
                self.open(row)?;
                if !matches!(component(schema, row)?, "Playspace" | "PlayspaceComponent") {
                    return None;
                }
                references(delta, |id| playspace(schema, id))?;
            }
            CONTENTS => {
                // Dynamic multi-item slots have no package-map entry.
                self.open(row)?;
                let slot = row.object_net_guid?;
                if slot == 0
                    || row.actor_net_guid == 0
                    || slot == row.actor_net_guid
                    || (slot | row.actor_net_guid) & 1 != 0
                    || schema.guid(slot).is_some()
                {
                    return None;
                }
                replicated::multi_contents(raw, row.bit_count).ok()?;
            }
            MODIFIERS => {
                self.open(row)?;
                if component(schema, row)? != "InventoryComponent" || row.actor_net_guid & 1 != 0 {
                    return None;
                }
                replicated::slot_modifiers(raw, row.bit_count, self.decoder.build().modifiers())
                    .ok()?;
            }
            _ => return None,
        }
        budget.delta(schema, group, delta)
    }

    // The checkpoint banner precedes the match-point array, even when the
    // latter is omitted. Verify the physical owner and slot count as well as
    // the versioned EAresRoundBannerType signature and observed code.
    pub(super) fn banner(&self, schema: PacketSchema<'_>, row: &FieldRecord) -> Option<FieldValue> {
        self.actor(row)?;
        let adjacent = row.handle.checked_add(1)?;
        if !self
            .decoder
            .array_bindings(MATCH_STATE, self.scope)
            .any(|binding| {
                binding.receiver == row.group_path.as_ref()
                    && binding.handle == adjacent
                    && schema.slot_count(binding.receiver) == Some(binding.slots)
            })
        {
            return None;
        }
        let reader = enums::Decoder::from(self.decoder.build());
        let enums::Update::Direct(code) = reader.decode(schema, row, self.scope)?.ok()? else {
            return None;
        };
        code.observed()
            .then_some(FieldValue::I64(code.value.into()))
    }
}

fn playspace(schema: PacketSchema<'_>, id: u32) -> bool {
    if id & 1 == 0 {
        return false;
    }
    // The native default class and blueprint classes have different outers.
    match schema.guid(id) {
        Some(("DefaultPlayspace", Some(outer))) => {
            outer & 1 == 1 && schema.guid(outer) == Some(("/Script/ShooterGame", None))
        }
        _ => class_package(schema, id).is_some(),
    }
}

fn references(delta: &Delta, valid: impl Fn(u32) -> bool) -> Option<()> {
    for edit in &delta.edits {
        let [member] = edit.members.as_slice() else {
            return None;
        };
        let MemberValue::Scalar(Value::NetGuid(id)) = member.value else {
            return None;
        };
        if !valid(id) {
            return None;
        }
    }
    Some(())
}

// Expansion emits children immediately before their parent. Earlier builds
// have no expansion. Verify the entire run before committing any new words.
fn reward_children(
    schema: PacketSchema<'_>,
    parent: &FieldRecord,
    prior: &[FieldRecord],
    delta: &Delta,
) -> Option<Vec<(usize, u32)>> {
    let belongs = |row: &FieldRecord| {
        same_source(row, parent)
            && row
                .field_name
                .as_deref()
                .is_some_and(|s| s.starts_with("TrackedRewards["))
    };
    let mut words = Vec::new();
    if !prior.last().is_some_and(belongs) {
        return Some(words);
    }
    let count: usize = delta.edits.iter().map(|edit| edit.members.len()).sum();
    let mut i = prior.len().checked_sub(count)?;
    if prior[..i].last().is_some_and(belongs) {
        return None;
    }
    let root = Cursor::with_bit_len(parent.raw_bits.as_deref()?, parent.bit_count.into()).ok()?;
    for edit in &delta.edits {
        for member in &edit.members {
            let child = prior.get(i)?;
            let handle = member.field.handle;
            let (name, _) = schema.field(&parent.group_path, handle)?;
            let label = format!("TrackedRewards[{}].{name}", edit.index);
            let bytes = child.raw_bits.as_deref()?;
            let mut slice = root.clone();
            slice.skip_bits(member.bit_offset.into()).ok()?;
            if !same_source(child, parent)
                || child.compatible_checksum.is_some()
                || child.field_name.as_deref() != Some(&label)
                || child.handle != handle
                || child.bit_count != member.bit_count
                || !is_zero_padded(bytes, child.bit_count)
                || !slice
                    .sub_reader(member.bit_count.into())
                    .ok()?
                    .matches_remaining(bytes, child.bit_count.into())
            {
                return None;
            }
            if let MemberValue::Scalar(Value::Word(word)) = member.value {
                let number = u32::from_le_bytes(word);
                if name != "Rewards" || child.bit_count != 32 || bytes != word {
                    return None;
                }
                if child.value.is_none() {
                    words.push((i, number));
                } else if child.value_i64() != Some(number.into()) {
                    return None;
                }
            }
            i += 1;
        }
    }
    Some(words)
}

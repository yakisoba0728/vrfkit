#![forbid(unsafe_code)]

//! A flattened child has no checksum of its own. Reconcile it against the
//! exact member window of its immediate parent before assigning a value.

use super::{
    Output, eligible,
    reflection::{ArrayUpdate, Member, MemberValue},
};
use crate::wire::same_source;
use vrf_base::Cursor;
use vrf_records::FieldRecord;

fn matches(parent: &FieldRecord, child: &FieldRecord, index: u32, member: &Member) -> Option<()> {
    if member.field.compatible_checksum != 1689463717
        || child.bit_count != member.bit_count
        || child.field_name.as_deref()? != format!("KillData[{index}].AssistingPlayers")
    {
        return None;
    }
    let mut bits =
        Cursor::with_bit_len(parent.raw_bits.as_deref()?, parent.bit_count.into()).ok()?;
    bits.skip_bits(member.bit_offset.into()).ok()?;
    let length = u64::from(member.bit_count);
    bits.sub_reader(length)
        .ok()?
        .matches_remaining(child.raw_bits.as_deref()?, length)
        .then_some(())
}

pub(super) fn assists(
    parent: &FieldRecord,
    prior: &mut [FieldRecord],
    update: &ArrayUpdate,
    out: &mut Output<'_>,
) -> Option<()> {
    if update.binding.compatible_checksum != 1493759848 {
        return None;
    }
    let mut children = prior
        .iter_mut()
        .rev()
        .take_while(|row| {
            row.compatible_checksum.is_none()
                && same_source(row, parent)
                && row
                    .field_name
                    .as_deref()
                    .is_some_and(|label| label.starts_with("KillData["))
        })
        .filter(|row| row.handle == 6);
    let mut verified = Vec::new();
    for edit in update.delta.edits.iter().rev() {
        if let Some(member) = edit.members.iter().find(|m| m.field.handle == 6) {
            let child = children.next()?;
            matches(parent, child, edit.index, member)?;
            let MemberValue::Array(delta) = &member.value else {
                return None;
            };
            if eligible(child) {
                verified.push((child, out.array(update.binding.field_group(), delta)?));
            }
        }
    }
    if children.next().is_some() {
        return None;
    }
    for (child, value) in verified {
        child.value = value;
    }
    Some(())
}

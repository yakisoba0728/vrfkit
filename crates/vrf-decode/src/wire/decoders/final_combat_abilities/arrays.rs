#![forbid(unsafe_code)]

//! Preserve transmitted RepLayout edits, including sparse indices, explicit
//! null references and clears. The physical child rows precede their parent.

use super::{NATIVE_MAP, Projector, Text};
use crate::wire::{
    capture::BOMB,
    checks::component,
    reflection::{Delta, Member, MemberValue, Value},
    same_source,
};
use std::fmt::Write;
use vrf_base::{Cursor, json::ascii};
use vrf_records::{FieldRecord, FieldValue, PacketSchema};

const DAMAGE: &str = "/Script/ShooterGame.DamageableComponent_ClassNetCache";
const ACTORS: &str = "/Script/ShooterGame.ActorListTransitionContext";
const ATTRIBUTES: &str = "/Script/ShooterGame.AresAbilitySystemComponent";
const MISSILE: &str = "/Game/Characters/Cashew/S0/Ability_E/AIPawn_Cashew_E_SeekingTargetMissile.AIPawn_Cashew_E_SeekingTargetMissile_C";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Life,
    TemporaryDeath,
    Actors,
    Attributes,
    Path,
    Click,
}

impl Projector {
    pub(super) fn array(
        &self,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        before: &[FieldRecord],
        out: &mut Text,
    ) -> Option<FieldValue> {
        // The shared checksums alone do not select a receiver. The reflection
        // reader below checks the live function, parameter, slot counts, CRCs,
        // stream, build and each transmitted member against the catalog.
        let kind = match (row.group_path.as_ref(), row.compatible_checksum?) {
            (DAMAGE, 771135212 | 314962236 | 163390906 | 785272984)
                if matches!(
                    component(schema, row),
                    Some("DamageHandlerComponent" | "Damageable")
                ) =>
            {
                Kind::Life
            }
            (BOMB, 1586954979) if self.class(row)? == BOMB.strip_suffix("_ClassNetCache")? => {
                Kind::TemporaryDeath
            }
            (ACTORS, 898531397) if Self::dynamic(schema, row) => Kind::Actors,
            (ATTRIBUTES, 3532347751)
                if matches!(
                    component(schema, row),
                    Some("AbilitiesAndBuffsComponent" | "AresAbilitySystem")
                ) =>
            {
                Kind::Attributes
            }
            (MISSILE, 1988749543) if self.class(row)? == MISSILE => Kind::Path,
            (NATIVE_MAP, 2052180909) if component(schema, row) == Some("MapTargetingState") => {
                Kind::Click
            }
            _ => return None,
        };
        self.open(row.channel_index, row.actor_net_guid)?;
        let update = self.decoder.array(schema, row, self.scope)?.ok()?;
        let delta = &update.delta;
        let root = update.binding.field_handle();
        let group = update.binding.field_group();
        if delta.edits.is_empty() {
            // No transmitted member can corroborate the type of a clear.
            let element = match kind {
                Kind::Actors => "AActor*",
                Kind::Attributes => "UAttributeSet*",
                _ => return None,
            };
            schema
                .group(group)?
                .repeated_array_element(root, element, None)?;
        }
        let names = kind.layout(delta)?;
        // Before the icon addition these temporary-death RPCs did not
        // expand their arrays. Cashew vectors never generate child rows.
        let expanded = kind != Kind::Path
            && (kind != Kind::TemporaryDeath || self.decoder.build().version() >= "13.10");
        let n = if expanded {
            delta.edits.len().checked_mul(names.len())?
        } else {
            0
        };
        let (prior, children) = before.split_at_checked(before.len().checked_sub(n)?)?;
        let prefix = row.field_name.as_deref()?;
        if prior.last().is_some_and(|extra| {
            same_source(extra, row)
                && extra
                    .field_name
                    .as_deref()
                    .and_then(|s| s.strip_prefix(prefix))
                    .is_some_and(|s| s.starts_with('['))
        }) {
            return None;
        }
        let window = Cursor::with_bit_len(row.raw_bits.as_deref()?, row.bit_count.into()).ok()?;
        let mut children = children.iter();
        write!(out, r#"{{"capacity":{},"edits":["#, delta.capacity).ok()?;
        for (i, edit) in delta.edits.iter().enumerate() {
            if edit.members.len() != names.len() {
                return None;
            }
            if i != 0 {
                out.write_char(',').ok()?;
            }
            write!(out, r#"{{"index":{},"members":["#, edit.index).ok()?;
            for (j, (member, name)) in edit.members.iter().zip(names).enumerate() {
                let h = member.field.handle;
                if h != root + j as u32 + 1
                    || schema.field(group, h) != Some((*name, member.field.compatible_checksum))
                {
                    return None;
                }
                let MemberValue::Scalar(value) = &member.value else {
                    return None;
                };
                if expanded {
                    let handle = if matches!(kind, Kind::Attributes | Kind::Actors) {
                        h
                    } else {
                        row.handle
                    };
                    let label = format!("{prefix}[{}].{name}", edit.index);
                    let child = children.next()?;
                    if child.handle != handle
                        || child.field_name.as_deref() != Some(&label)
                        || !agrees(row, child, &window, member, value)
                    {
                        return None;
                    }
                }
                if j != 0 {
                    out.write_char(',').ok()?;
                }
                write!(out, r#"{{"handle":{h},"name":{},"value":"#, ascii(name)).ok()?;
                match value {
                    Value::NetGuid(id) if matches!(member.bit_count, 8 | 16 | 24) => {
                        write!(out, "{id}")
                    }
                    Value::F32(v) => write!(out, "{:?}", f64::from(*v)),
                    Value::Flag(flag) => write!(out, "{flag}"),
                    Value::Vector(v) => out.vector(v.to_array()),
                    _ => return None,
                }
                .ok()?;
                out.write_char('}').ok()?;
            }
            out.write_str("]}").ok()?;
        }
        out.write_str("]}").ok()?;
        Some(out.finish())
    }
}

impl Kind {
    fn layout(self, delta: &Delta) -> Option<&'static [&'static str]> {
        let count = delta.capacity;
        let dense = delta.edits.len() == count as usize;
        match self {
            Self::Life | Self::TemporaryDeath if dense && (1..=4).contains(&count) => Some(&[
                "ChangedComponent",
                "LifeResult",
                "DeltaLife",
                "bAliveAfterChange",
            ]),
            Self::Actors => Some(&["Actors"]),
            Self::Attributes => Some(&["SpawnedAttributes"]),
            Self::Path if dense && count != 0 => Some(&["CurrentPathPoints"]),
            Self::Click if dense && count != 0 => Some(&["WorldLocation"]),
            _ => None,
        }
    }
}

// Compare the raw subwindow even for an already typed child. Equal-looking
// decimal floats alone cannot prove a matching member or the sign of zero.
fn agrees(
    parent: &FieldRecord,
    child: &FieldRecord,
    window: &Cursor<'_>,
    member: &Member,
    value: &Value,
) -> bool {
    let Some(raw) = child.raw_bits.as_deref() else {
        return false;
    };
    if !same_source(parent, child)
        || child.compatible_checksum.is_some()
        || child.bit_count != member.bit_count
        || !crate::is_zero_padded(raw, child.bit_count)
    {
        return false;
    }
    let mut start = window.clone();
    if start.skip_bits(member.bit_offset.into()).is_err()
        || !start
            .sub_reader(member.bit_count.into())
            .is_ok_and(|part| part.matches_remaining(raw, child.bit_count.into()))
    {
        return false;
    }
    match value {
        Value::Flag(v) => child.value_bool() == Some(*v),
        Value::NetGuid(id) => child.value_i64() == Some(i64::from(*id)),
        Value::F32(v) => child.value_f64().map(f64::to_bits) == Some(f64::from(*v).to_bits()),
        Value::Vector(v) => child.value_str() == Some(&v.to_string()),
        _ => false,
    }
}

#![forbid(unsafe_code)]

//! Every nested edit is selected by its immediate parent, relative handle,
//! spelling and checksum. Root-relative offsets disambiguate repeated names.

use super::{
    EFFECTS, REPORT, eligible, same_source,
    text::{self, Text},
};
use crate::{
    Catalog,
    replicated::{
        self,
        delta::{self, Delta, Field, Layout, Resize, Value as MemberValue},
    },
};
use std::fmt::Write;
use vrf_data::reflection::{MEMBERS, spelling};
use vrf_records::{FieldRecord, FieldValue, NetFieldExportGroup};

pub(super) fn read(
    catalog: Catalog,
    group: &NetFieldExportGroup,
    handle: u32,
    row: &FieldRecord,
    before: &mut [FieldRecord],
    free: &mut usize,
) -> Option<FieldValue> {
    let crc = row.compatible_checksum?;
    let root = Field {
        handle,
        compatible_checksum: crc,
    };
    let resize = if crc == 1932044746 && catalog.scope == crate::Scope::Main {
        // InactivePlayerArray can grow without a transmitted member.
        Resize::AllowDoubleZero
    } else {
        catalog.resize(crc)
    };
    let delta = delta::decode(
        row.raw_bits.as_deref()?,
        row.bit_count,
        root,
        resize,
        |parent, h| {
            let f = group.get_field(h).filter(|f| f.handle == h)?;
            let rel = h.checked_sub(parent.handle)?;
            let p = parent.compatible_checksum;
            let c = f.compatible_checksum;
            let spec = catalog.member(crc, p, rel, c, &f.name).or_else(|| {
                // Some cosmetics and infrequent RPC parameters have measured
                // member types but no coverage bit in the global 13.11 column.
                if matches!(crc, 3363157907 | 3301618856 | 1690573007) {
                    return None;
                }
                let mut matches = MEMBERS.iter().filter(|m| {
                    (m.root, m.parent, m.relative_handle, m.compatible_checksum) == (crc, p, rel, c)
                        && spelling(&f.name, m.name, m.spelling_crc)
                });
                let one = matches.next()?;
                matches.next().is_none().then_some(one)
            })?;
            if let Some(ty) = spec.repeated_type {
                if group
                    .repeated_array_element(parent.handle, ty, spec.enum_width)?
                    .handle
                    != h
                {
                    return None;
                }
            }
            let layout = match spec.layout {
                Layout::Array(_) => Layout::Array(catalog.resize(c)),
                Layout::Scalar(kind) => Layout::Scalar(kind),
                _ => return None,
            };
            Some((c, layout))
        },
    )
    .ok()?;
    let value = Text::render(*free, |out| out.delta(group, &delta))?;
    if matches!(row.group_path.as_ref(), REPORT | EFFECTS) {
        let mut left = free.checked_sub(value.as_str()?.len())?;
        let root = replicated::window(row.raw_bits.as_deref()?, row.bit_count).ok()?;
        let mut flat = Children {
            root,
            group,
            parent: row,
            before,
            pending: Vec::new(),
            left,
        };
        let mut path = row.field_name.as_deref()?.to_owned();
        flat.check(&delta, &mut path)?;
        left = flat.left;
        for (child, replacement) in flat.pending {
            child.value = replacement;
        }
        *free = left + value.as_str()?.len();
    }
    Some(value)
}

struct Children<'a, 'b> {
    root: vrf_base::Cursor<'a>,
    group: &'a NetFieldExportGroup,
    parent: &'a FieldRecord,
    before: &'b mut [FieldRecord],
    pending: Vec<(&'b mut FieldRecord, FieldValue)>,
    left: usize,
}

impl Children<'_, '_> {
    // The engine appends the parent last. Walk backwards so identical paths
    // from two consecutive writes in one packet cannot be joined together.
    fn check(&mut self, delta: &Delta, path: &mut String) -> Option<()> {
        for edit in delta.edits.iter().rev() {
            let base = path.len();
            write!(path, "[{}].", edit.index).ok()?;
            let prefix = path.len();
            for m in edit.members.iter().rev() {
                let h = m.field.handle;
                let field = self.group.get_field(h)?;
                path.push_str(match field.name.as_str() {
                    // The flattened schema uses the corrected spelling.
                    "DealtIteractions" => "DealtInteractions",
                    name => name,
                });
                if self.group.path == REPORT {
                    if let MemberValue::Array(nested) = &m.value {
                        self.check(nested, path)?;
                        path.truncate(prefix);
                        continue;
                    }
                }
                let (child, rest) = std::mem::take(&mut self.before).split_last_mut()?;
                self.before = rest;
                let width = u64::from(m.bit_count);
                let mut window = self.root.clone();
                window.skip_bits(m.bit_offset.into()).ok()?;
                let raw = child.raw_bits.as_deref()?;
                if !same_source(child, self.parent)
                    || child.compatible_checksum.is_some()
                    || child.handle != h
                    || child.field_name.as_deref()? != path
                    || child.bit_count != m.bit_count
                    || !crate::is_zero_padded(raw, child.bit_count)
                    || !window.sub_reader(width).ok()?.matches_remaining(raw, width)
                {
                    return None;
                }
                if eligible(child) {
                    let value = match &m.value {
                        MemberValue::Scalar(v) => text::scalar(v)?,
                        MemberValue::Array(d)
                            if h == 13 && d.capacity == 0 && d.edits.is_empty() =>
                        {
                            FieldValue::Str("[]".into())
                        }
                        _ => return None,
                    };
                    self.left = self.left.checked_sub(value.as_str().map_or(0, str::len))?;
                    self.pending.push((child, value));
                }
                path.truncate(prefix);
            }
            path.truncate(base);
        }
        Some(())
    }
}

//! Complete PersonalizationComponent.SelectedV2 tables.

use super::{AssetId, BitReader, Error, Result, dense, expect, fixed, member, wire};

/// The legacy layout inserts a zero-bit DynamicMappings before attachments.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum SelectionLayout {
    WithMappings,
    Standard,
}

impl SelectionLayout {
    #[must_use]
    pub fn for_branch(branch: &str) -> Option<Self> {
        Some(match wire::measured_version(branch)? {
            "11.06" | "11.07" | "11.08" => Self::WithMappings,
            _ => Self::Standard,
        })
    }

    /// Zero-based declaration handle of the nested array.
    #[must_use]
    pub const fn attachments(self) -> u8 {
        match self {
            Self::WithMappings => 14,
            Self::Standard => 13,
        }
    }

    /// Read the entire ordered table. The caller verifies declarations
    /// and resolves the static references in the table's own registry.
    pub fn decode(self, raw: &[u8], bits: u32) -> Result<Vec<Selection>> {
        dense(raw, bits, 1..=21, |r, _| {
            let equippable = asset(r, 3, false)?;
            let skin = asset(r, 4, false)?;
            let skin_level = asset(r, 5, false)?;
            let chroma = asset(r, 6, false)?;
            let charm = asset(r, 7, true)?;
            let charm_level = asset(r, 8, true)?;
            if (charm == 0) != (charm_level == 0) {
                return Err(Error::Value);
            }
            let mut words = [0; 4];
            for (i, word) in words.iter_mut().enumerate() {
                fixed(r, 9 + i as u8, 32)?;
                *word = r.read_i32()?;
            }
            let dynamic_mappings_present = self == Self::WithMappings;
            if dynamic_mappings_present {
                fixed(r, 13, 0)?;
            }
            let attachment_handle = self.attachments();
            let attachments = if r.clone().read_u8()? == 0 {
                Vec::new()
            } else {
                let nested = member(r, attachment_handle)?;
                wire::small_array_reader(nested, 1..=2, Error::Layout, Error::Window, |r, _, _| {
                    let socket = asset(r, attachment_handle + 1, false)?;
                    let attachment = asset(r, attachment_handle + 2, false)?;
                    expect(r, 0)?;
                    Ok(SelectionAttachment { socket, attachment })
                })?
            };
            Ok(Selection {
                equippable,
                skin,
                skin_level,
                chroma,
                charm,
                charm_level,
                guid: AssetId(words),
                dynamic_mappings_present,
                attachments,
            })
        })
    }
}

fn asset(r: &mut BitReader<'_>, handle: u8, nullable: bool) -> Result<u32> {
    let field = member(r, handle)?;
    if !matches!(field.bits_remaining(), 8 | 16) {
        return Err(Error::Layout);
    }
    let id = wire::exact_packed(field, Error::Window)?;
    (id & 1 == 1 || (nullable && id == 0))
        .then_some(id)
        .ok_or(Error::Value)
}

/// One selected item. References are stream-local NetGUIDs. Both charm
/// references are zero for an explicit null pair.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Selection {
    pub equippable: u32,
    pub skin: u32,
    pub skin_level: u32,
    pub chroma: u32,
    pub charm: u32,
    pub charm_level: u32,
    /// Four independent A-D words, observed as zero.
    pub guid: AssetId,
    /// The exact zero-bit member was present on the earlier layout.
    pub dynamic_mappings_present: bool,
    /// Empty if the attachment member was absent. Each transmitted
    /// container has one or two complete pairs in index order.
    pub attachments: Vec<SelectionAttachment>,
}

impl Selection {
    /// All nonzero static references in wire order, including nested pairs.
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
                .flat_map(|item| [item.socket, item.attachment]),
        )
        .filter(|&v| v != 0)
    }

    /// Terminal fields, including the zero-bit mapping when present.
    #[must_use]
    pub fn leaf_count(&self) -> usize {
        10 + usize::from(self.dynamic_mappings_present) + 2 * self.attachments.len()
    }
}

/// The two asset references at one attachment index.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct SelectionAttachment {
    pub socket: u32,
    pub attachment: u32,
}

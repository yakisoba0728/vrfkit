//! TrackedRewards carries sparse element and member updates. The same
//! fourteen declarations move together between the two measured layouts.

use super::{BitReader, Error, Result, packed, sparse};
use crate::{FTextTree, ftext::decode_ftext_tree_from};

/// One delta from OwnerExclusivePlayerInfo. Resize to `capacity` before
/// applying the explicit writes. An unwritten slot has no new value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrackedRewards {
    pub capacity: u8,
    pub writes: Vec<RewardWrite>,
    /// The one-slot window with no writes carries an extra zero byte.
    pub trailing_zero: bool,
}

/// One updated slot. All members are independent. A missing member is
/// unchanged, and can be unknown if the caller has no earlier value.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RewardWrite {
    /// Zero-based index in the resized array.
    pub index: u8,
    /// Original little-endian bytes at each static Rewards index. Neither
    /// a signedness nor a currency or gameplay meaning is implied.
    pub words: [Option<[u8; 4]>; 9],
    pub name: Option<String>,
    pub localized_name: Option<FTextTree>,
    pub instances: Option<i32>,
    /// Two-bit RewardGrantStrategy code.
    pub grant_strategy: Option<u8>,
    /// Three-bit Source code.
    pub source: Option<u8>,
}

impl RewardWrite {
    /// Static index and little-endian bit pattern of each transmitted word.
    /// Omitted slots are skipped. Explicit zero and high bits are preserved.
    pub fn word_writes(&self) -> impl DoubleEndedIterator<Item = (usize, u32)> + '_ {
        self.words
            .iter()
            .enumerate()
            .filter_map(|(index, word)| word.map(|bytes| (index, u32::from_le_bytes(bytes))))
    }

    /// Number of individual member windows present in this write.
    pub fn leaf_count(&self) -> usize {
        self.words.iter().flatten().count()
            + usize::from(self.name.is_some())
            + usize::from(self.localized_name.is_some())
            + usize::from(self.instances.is_some())
            + usize::from(self.grant_strategy.is_some())
            + usize::from(self.source.is_some())
    }

    fn read(r: &mut BitReader<'_>, index: u8, parent: u32) -> Result<Self> {
        let mut write = Self {
            index,
            ..Self::default()
        };
        let mut previous = parent;
        while let Some(handle) = packed(r)?.checked_sub(1) {
            if handle <= previous {
                return Err(Error::Layout);
            }
            previous = handle;
            let width = packed(r)?;
            let mut field = r.sub_reader(width.into())?;
            match (handle - parent, width) {
                (i @ 1..=9, 32) => {
                    write.words[i as usize - 1] = Some(field.read_u32()?.to_le_bytes());
                }
                (10, _) => {
                    // Only inline, unsuffixed reward names have been observed.
                    if field.read_bit()? {
                        return Err(Error::Value);
                    }
                    let name = field.read_terminated_fstring(64 * 1024)?;
                    if name.is_empty() || field.read_i32()? != 0 {
                        return Err(Error::Value);
                    }
                    write.name = Some(name);
                }
                (11, _) => {
                    let tree = decode_ftext_tree_from(&mut field)?;
                    if !matches!(
                        tree,
                        FTextTree::StringTable { .. } | FTextTree::Format { .. }
                    ) {
                        return Err(Error::Value);
                    }
                    write.localized_name = Some(tree);
                }
                (12, 32) => write.instances = Some(field.read_i32()?),
                (13, 2) => write.grant_strategy = Some(field.read_bits(2)? as u8),
                (14, 3) => write.source = Some(field.read_bits(3)? as u8),
                _ => return Err(Error::Layout),
            }
            if !field.at_end() {
                return Err(Error::Window);
            }
        }
        if previous == parent {
            return Err(Error::Layout);
        }
        if write.instances.is_some_and(|n| n < 0)
            || write.grant_strategy.is_some_and(|code| code > 1)
            || write.source.is_some_and(|code| code > 3)
        {
            return Err(Error::Value);
        }
        Ok(write)
    }
}

/// Decode a complete TrackedRewards delta from its parent window. The
/// zero-based parent handle is 21 through 12.03 and 18 from 12.04.
pub fn tracked_rewards(raw: &[u8], bits: u32, parent: u32) -> Result<TrackedRewards> {
    if !matches!(parent, 18 | 21) {
        return Err(Error::Scope);
    }
    if bits == 24 && raw == [2, 0, 0] {
        return Ok(TrackedRewards {
            capacity: 1,
            writes: Vec::new(),
            trailing_zero: true,
        });
    }
    let (capacity, writes) = sparse(raw, bits, 7, |r, index| RewardWrite::read(r, index, parent))?;
    if capacity != 0 && writes.is_empty() {
        return Err(Error::Layout);
    }
    Ok(TrackedRewards {
        capacity,
        writes,
        trailing_zero: false,
    })
}

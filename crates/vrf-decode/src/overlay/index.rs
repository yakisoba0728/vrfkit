//! Overlay indexes. The lookup rules are in docs/OVERLAY_RESOLUTION.md.

use super::{OverlayEntry, OverlayHandleEntry};

/// A zero entry marks a free slot. Occupied slots hold a one-based index
/// and the high hash bits for rejecting unrelated keys before string comparison.
#[derive(Debug, Clone, Copy, Default)]
struct Slot {
    tag: u32,
    entry: u32,
}

/// The fixed table is at most half full, so every linear probe reaches an empty slot.
#[derive(Debug, Clone)]
pub(super) struct SlotTable {
    slots: Box<[Slot]>,
    mask: usize,
}

impl SlotTable {
    fn new(entry_count: usize) -> Self {
        let capacity = entry_count.saturating_mul(2).max(8).next_power_of_two();
        Self {
            slots: vec![Slot::default(); capacity].into_boxed_slice(),
            mask: capacity - 1,
        }
    }

    fn insert(&mut self, hash: u64, entry_index: usize) {
        let mut position = (hash as usize) & self.mask;
        while self.slots[position].entry != 0 {
            position = (position + 1) & self.mask;
        }
        self.slots[position] = Slot {
            tag: (hash >> 32) as u32,
            // Entry counts are bounded by the static tables: no wrap.
            entry: (entry_index as u32) + 1,
        };
    }

    /// The tag filters candidates. Always confirm the original key.
    #[inline]
    pub(super) fn find(&self, hash: u64, mut matches: impl FnMut(usize) -> bool) -> Option<usize> {
        let tag = (hash >> 32) as u32;
        let mut position = (hash as usize) & self.mask;
        loop {
            let slot = self.slots[position];
            if slot.entry == 0 {
                return None;
            }
            if slot.tag == tag {
                let entry_index = (slot.entry - 1) as usize;
                if matches(entry_index) {
                    return Some(entry_index);
                }
            }
            position = (position + 1) & self.mask;
        }
    }
}

/// The fixed entry set and full key comparisons permit a fast unkeyed mixer.
const HASH_SEED: u64 = 0x9E37_79B9_7F4A_7C15;
const HASH_MULT: u64 = 0x517C_C1B7_2722_0A95;

/// Fold eight bytes at a time. The final hash includes the unpadded length.
fn mix_bytes(mut state: u64, bytes: &[u8]) -> u64 {
    let mut chunks = bytes.chunks_exact(8);
    for chunk in &mut chunks {
        let mut word = [0u8; 8];
        word.copy_from_slice(chunk);
        state = (state ^ u64::from_le_bytes(word))
            .rotate_left(23)
            .wrapping_mul(HASH_MULT);
    }
    let tail = chunks.remainder();
    if !tail.is_empty() {
        let mut word = [0u8; 8];
        word[..tail.len()].copy_from_slice(tail);
        state = (state ^ u64::from_le_bytes(word))
            .rotate_left(23)
            .wrapping_mul(HASH_MULT);
    }
    state
}

fn finish(mut state: u64) -> u64 {
    state ^= state >> 33;
    state = state.wrapping_mul(0xFF51_AFD7_ED55_8CCD);
    state ^= state >> 33;
    state = state.wrapping_mul(0xC4CE_B9FE_1A85_EC53);
    state ^ (state >> 33)
}

/// Include both lengths to disambiguate the split and the zero-padded tails.
#[inline]
pub(super) fn name_hash(group_path: &str, field_name: &str) -> u64 {
    name_hash_from_group(group_hash_state(group_path), field_name)
}

#[inline]
pub(super) fn handle_hash(group_path: &str, handle: u32) -> u64 {
    handle_hash_from_group(group_hash_state(group_path), handle)
}

/// Cache this state for the exact group path. Using another path's state can
/// hide a declared type, including Raw or Skip, and let a weaker fallback win.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GroupHashState {
    state: u64,
    group_len: u64,
}

/// Compute the shared part of a field key once per group path.
#[inline]
#[must_use]
pub fn group_hash_state(group_path: &str) -> GroupHashState {
    GroupHashState {
        state: mix_bytes(HASH_SEED, group_path.as_bytes()),
        group_len: group_path.len() as u64,
    }
}

#[inline]
pub(super) fn name_hash_from_group(group: GroupHashState, field_name: &str) -> u64 {
    let state = mix_bytes(group.state, field_name.as_bytes());
    finish(state ^ (group.group_len << 32) ^ (field_name.len() as u64))
}

#[inline]
pub(super) fn handle_hash_from_group(group: GroupHashState, handle: u32) -> u64 {
    finish(group.state ^ (group.group_len << 32) ^ u64::from(handle))
}

#[derive(Debug, Clone)]
pub(super) struct OverlayIndex {
    pub(super) by_name: SlotTable,
    pub(super) by_stripped_name: SlotTable,
    pub(super) by_handle: SlotTable,
}

impl OverlayIndex {
    pub(super) fn build(entries: &[OverlayEntry], handle_entries: &[OverlayHandleEntry]) -> Self {
        let stripped_count = entries
            .iter()
            .filter(|entry| entry.field_name.starts_with('b'))
            .count();

        let mut by_name = SlotTable::new(entries.len());
        let mut by_stripped_name = SlotTable::new(stripped_count);
        for (position, entry) in entries.iter().enumerate() {
            by_name.insert(name_hash(entry.group_path, entry.field_name), position);
            if let Some(stripped) = entry.field_name.strip_prefix('b') {
                // Reuse the direct lookup's hash without allocating a prefixed key.
                by_stripped_name.insert(name_hash(entry.group_path, stripped), position);
            }
        }

        let mut by_handle = SlotTable::new(handle_entries.len());
        for (position, entry) in handle_entries.iter().enumerate() {
            by_handle.insert(handle_hash(entry.group_path, entry.handle), position);
        }

        Self {
            by_name,
            by_stripped_name,
            by_handle,
        }
    }
}

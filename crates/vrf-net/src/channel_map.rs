//! A channel-index table with a dense fast path.
//!
//! Real replays keep their channels below a few hundred (the reference replay
//! peaks at 232 live channels), and the pipeline looks a channel up several
//! times per bunch, so indices under [`DENSE_CHANNELS`] are one vector index
//! away. Higher indices (an `IntPacked` index can be any `u32`) fall back to a
//! hash map. `len` counts both, so a table's population limit means the same
//! thing as it did for a plain hash map.

use vrf_schema::FxHashMap;

/// Channel indices below this live in the dense vector.
const DENSE_CHANNELS: u32 = 512;

pub(crate) struct ChannelMap<T> {
    /// Grown on demand to the highest dense index inserted, never past
    /// [`DENSE_CHANNELS`].
    dense: Vec<Option<T>>,
    overflow: FxHashMap<u32, T>,
    /// Occupied entries in `dense` and `overflow` together.
    len: usize,
}

impl<T> Default for ChannelMap<T> {
    fn default() -> Self {
        Self {
            dense: Vec::new(),
            overflow: FxHashMap::default(),
            len: 0,
        }
    }
}

impl<T> ChannelMap<T> {
    pub fn len(&self) -> usize {
        self.len
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn get(&self, ch_index: u32) -> Option<&T> {
        if ch_index < DENSE_CHANNELS {
            self.dense.get(ch_index as usize)?.as_ref()
        } else {
            self.overflow.get(&ch_index)
        }
    }

    pub fn get_mut(&mut self, ch_index: u32) -> Option<&mut T> {
        if ch_index < DENSE_CHANNELS {
            self.dense.get_mut(ch_index as usize)?.as_mut()
        } else {
            self.overflow.get_mut(&ch_index)
        }
    }

    pub fn contains_key(&self, ch_index: u32) -> bool {
        self.get(ch_index).is_some()
    }

    /// Store `value`, returning the one it replaced.
    pub fn insert(&mut self, ch_index: u32, value: T) -> Option<T> {
        let previous = if ch_index < DENSE_CHANNELS {
            let index = ch_index as usize;
            if index >= self.dense.len() {
                self.dense.resize_with(index + 1, || None);
            }
            self.dense[index].replace(value)
        } else {
            self.overflow.insert(ch_index, value)
        };
        if previous.is_none() {
            self.len += 1;
        }
        previous
    }

    pub fn remove(&mut self, ch_index: u32) -> Option<T> {
        let removed = if ch_index < DENSE_CHANNELS {
            self.dense.get_mut(ch_index as usize)?.take()
        } else {
            self.overflow.remove(&ch_index)
        };
        if removed.is_some() {
            self.len -= 1;
        }
        removed
    }

    /// The entry for `ch_index`, created from `T::default()` when absent.
    pub fn get_or_insert_default(&mut self, ch_index: u32) -> &mut T
    where
        T: Default,
    {
        if ch_index < DENSE_CHANNELS {
            let index = ch_index as usize;
            if index >= self.dense.len() {
                self.dense.resize_with(index + 1, || None);
            }
            let len = &mut self.len;
            self.dense[index].get_or_insert_with(|| {
                *len += 1;
                T::default()
            })
        } else {
            let len = &mut self.len;
            self.overflow.entry(ch_index).or_insert_with(|| {
                *len += 1;
                T::default()
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Both halves of the table answer alike, `len` counts them together, and
    /// the boundary index is the first one that hashes.
    #[test]
    fn dense_and_overflow_indices_behave_alike() {
        for index in [0, 7, DENSE_CHANNELS - 1, DENSE_CHANNELS, 4_000, u32::MAX] {
            let mut map = ChannelMap::<u32>::default();
            assert_eq!(
                (map.get(index), map.len(), map.contains_key(index)),
                (None, 0, false)
            );
            assert_eq!(map.remove(index), None);
            assert_eq!(map.insert(index, 5), None);
            assert_eq!(map.insert(index, 6), Some(5));
            assert_eq!((map.get(index), map.len()), (Some(&6), 1));
            *map.get_mut(index).unwrap() += 1;
            assert_eq!(*map.get_or_insert_default(index), 7);
            assert_eq!(map.len(), 1, "an existing entry is not counted twice");
            assert_eq!(map.remove(index), Some(7));
            assert_eq!((map.get(index), map.len(), map.is_empty()), (None, 0, true));
            assert_eq!(*map.get_or_insert_default(index), 0);
            assert_eq!(map.len(), 1);
        }
    }

    #[test]
    fn len_counts_dense_and_overflow_entries_together() {
        let mut map = ChannelMap::<u8>::default();
        for index in [1, 2, 511, 512, 513, 1 << 20] {
            map.insert(index, 1);
        }
        assert_eq!(map.len(), 6);
        map.remove(2);
        map.remove(512);
        map.remove(3);
        assert_eq!(map.len(), 4);
        assert!(map.get(1).is_some() && map.get(2).is_none() && map.get(513).is_some());
    }
}

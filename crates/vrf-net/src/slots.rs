#![forbid(unsafe_code)]

//! Channel numbers are packed u32s. Only small numbers may grow the direct
//! table. All other keys spend the same admission budget in a sparse table.

use std::collections::hash_map::Entry;
use vrf_base::MAX_ACTIVE_CHANNELS;
use vrf_records::FxHashMap;

const DIRECT: usize = 512;

#[derive(Default)]
pub(crate) struct Slots<T> {
    direct: Vec<Option<T>>,
    sparse: FxHashMap<u32, T>,
    live: usize,
}

impl<T: Default> Slots<T> {
    /// A new key needs a free slot. Hits remain writable even when full.
    #[inline]
    pub(crate) fn admit(&mut self, channel: u32) -> Option<&mut T> {
        let index = channel as usize;
        if index >= DIRECT {
            return self.sparse_slot(channel);
        }
        if index >= self.direct.len() {
            if self.live >= MAX_ACTIVE_CHANNELS {
                return None;
            }
            self.direct.resize_with(index + 1, || None);
        }
        let place = &mut self.direct[index];
        if place.is_none() {
            if self.live >= MAX_ACTIVE_CHANNELS {
                return None;
            }
            *place = Some(T::default());
            self.live += 1;
        }
        place.as_mut()
    }

    fn sparse_slot(&mut self, channel: u32) -> Option<&mut T> {
        // HashMap::entry can reserve before it returns a vacant entry.
        // At the limit, a read-only lookup is sufficient for admission.
        if self.live >= MAX_ACTIVE_CHANNELS {
            return self.sparse.get_mut(&channel);
        }
        match self.sparse.entry(channel) {
            Entry::Occupied(hit) => Some(hit.into_mut()),
            Entry::Vacant(free) => {
                self.live += 1;
                Some(free.insert(T::default()))
            }
        }
    }

    pub(crate) fn get_mut(&mut self, channel: u32) -> Option<&mut T> {
        if channel as usize >= DIRECT {
            self.sparse.get_mut(&channel)
        } else {
            self.direct.get_mut(channel as usize)?.as_mut()
        }
    }

    pub(crate) fn remove(&mut self, channel: u32) -> bool {
        let removed = if channel as usize >= DIRECT {
            self.sparse.remove(&channel)
        } else {
            self.direct.get_mut(channel as usize).and_then(Option::take)
        };
        self.live -= usize::from(removed.is_some());
        removed.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dense_and_sparse_slots_share_one_budget() {
        let mut slots = Slots::<u32>::default();
        for id in 0..MAX_ACTIVE_CHANNELS as u32 {
            *slots.admit(id).unwrap() = id;
        }
        assert!(slots.admit(u32::MAX).is_none());
        assert_eq!(slots.direct.len(), DIRECT);
        let capacity = slots.sparse.capacity();
        for channel in MAX_ACTIVE_CHANNELS as u32..8192 {
            assert!(slots.admit(channel).is_none());
        }
        assert_eq!(slots.sparse.capacity(), capacity);
        for id in [0, 511, 512, 4095] {
            assert_eq!(slots.admit(id).copied(), Some(id));
            slots.remove(id);
            slots.remove(id);
            assert_eq!(slots.admit(u32::MAX).copied(), Some(0));
            assert!(slots.admit(id).is_none());
            slots.remove(u32::MAX);
            assert_eq!(slots.admit(id).copied(), Some(0));
        }
    }
}

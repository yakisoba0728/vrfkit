#![forbid(unsafe_code)]

//! Keep every pose until the roster is final. Most consecutive moves are a
//! few milliseconds and packets apart. For a given body, the horizontal
//! position, elevation and rotation often change independently. Store only
//! the groups whose bits changed.

use super::{Row, Sampling, Track, packed};
use crate::ViewError;
use std::{cmp::Reverse, collections::BinaryHeap};
use vrf_records::MovementRecord;

type Key = (u32, u32);

// A page is independent. A cache collision just causes the next move to
// store any differing values again. Both sides start with all positive zeros.
const SLOTS: usize = 128;
type Previous = [[u32; 5]; SLOTS];

fn slot(body: u32) -> usize {
    // Body GUIDs are normally even.
    (body as usize >> 1) & (SLOTS - 1)
}

// One header word is enough for most moves. The low 16 bits hold the body,
// then seven bits of time, five of packet delta and four payload flags.
// WIDE is followed by three full words for an arbitrary key and GUID.
const WIDE: u32 = u16::MAX as u32;
const MAX_PACKET_DELTA: u32 = packed::KEY >> 23;
const MAX_WORDS: usize = 1 + 3 + 5;

struct Page {
    first: Key,
    last: Key,
    regressed: bool,
    words: Vec<u32>,
    used: usize,
}

impl Page {
    fn new(first: Key, capacity: usize) -> Self {
        Self {
            first,
            last: first,
            regressed: false,
            words: vec![0; capacity],
            used: 0,
        }
    }

    fn full(&self) -> bool {
        self.words.len() - self.used < MAX_WORDS
    }

    #[inline]
    fn push(&mut self, row: Row, previous: &mut Previous) {
        let ms = row.ms.wrapping_sub(self.last.0);
        let packet = row.packet.wrapping_sub(self.last.1);
        self.regressed |= row.key() < self.last;
        self.last = row.key();
        let header = if ms < 128 && packet <= MAX_PACKET_DELTA && row.body < WIDE {
            row.body | (ms << 16) | (packet << 23)
        } else {
            WIDE
        };
        let out = self.words[self.used..]
            .first_chunk_mut::<MAX_WORDS>()
            .expect("reserve one complete move before writing");
        out[0] = header;
        let n = if header & WIDE == WIDE {
            out[1..4].copy_from_slice(&[row.ms, row.packet, row.body]);
            4
        } else {
            1
        };
        self.used += packed::encode(out, n, row.values, &mut previous[slot(row.body)]);
    }

    fn rows(self) -> impl Iterator<Item = Row> {
        let mut previous = [[0; 5]; SLOTS];
        let mut offset = 0;
        let mut key = self.first;
        std::iter::from_fn(move || {
            if offset == self.used {
                return None;
            }
            let input = self.words[offset..]
                .first_chunk::<MAX_WORDS>()
                .expect("one complete move per header");
            let header = input[0];
            let (body, n) = if header & WIDE == WIDE {
                key = (input[1], input[2]);
                (input[3], 4)
            } else {
                key.0 = key.0.wrapping_add((header >> 16) & 127);
                key.1 = key.1.wrapping_add((header >> 23) & MAX_PACKET_DELTA);
                (header & WIDE, 1)
            };
            let values = &mut previous[slot(body)];
            offset += packed::decode(input, n, values);
            Some(Row {
                ms: key.0,
                packet: key.1,
                body,
                values: values.map(f32::from_bits),
            })
        })
    }

    fn sorted(self) -> Self {
        if !self.regressed {
            return self;
        }
        // Expand just the page crossing a clock regression. A stable sort
        // retains physical order for corrections with equal packet keys.
        let size = self.words.len();
        let mut rows: Vec<_> = self.rows().collect();
        rows.sort_by_key(Row::key);
        let mut page = Self::new(rows[0].key(), size);
        let mut previous = [[0; 5]; SLOTS];
        for row in rows {
            // Reordering may introduce new wide keys or different cache hits.
            if page.full() {
                page.words.resize(page.words.len() * 2, 0);
            }
            page.push(row, &mut previous);
        }
        page
    }
}

#[derive(Default)]
pub(crate) struct Motion {
    pages: Vec<Page>,
    previous: Option<Box<Previous>>,
}

impl Motion {
    pub fn record(&mut self, rows: &[MovementRecord]) {
        if rows.is_empty() {
            return;
        }
        let previous = self
            .previous
            .get_or_insert_with(|| Box::new([[0; 5]; SLOTS]));
        let mut remaining = rows;
        while let Some(head) = remaining.first() {
            let last = self.pages.last();
            if last.is_none_or(Page::full) {
                let capacity = packed::next_page(last.map_or(0, |p| p.words.len()));
                previous.fill([0; 5]);
                self.pages
                    .push(Page::new((head.time_ms, head.packet_id), capacity));
            }
            let page = self.pages.last_mut().expect("page just allocated");
            while !remaining.is_empty() && !page.full() {
                page.push(Row::from(&remaining[0]), previous);
                remaining = &remaining[1..];
            }
        }
    }

    fn ordered(
        self,
        mut consume: impl FnMut(Row) -> Result<(), ViewError>,
    ) -> Result<(), ViewError> {
        if self.pages.iter().all(|p| !p.regressed)
            && self
                .pages
                .windows(2)
                .all(|pair| pair[0].last <= pair[1].first)
        {
            for page in self.pages {
                for row in page.rows() {
                    consume(row)?;
                }
            }
            return Ok(());
        }

        self.merge(consume, || {})
    }

    #[cold]
    fn merge(
        self,
        mut consume: impl FnMut(Row) -> Result<(), ViewError>,
        mut allocated: impl FnMut(),
    ) -> Result<(), ViewError> {
        // The iterator holds a 2.5 KiB pose cache. Queue just the first key
        // until the page is reached. Only interleaved pages need to pause.
        enum Run<I> {
            Waiting(Page),
            Paused(Box<Option<I>>),
        }
        drop(self.previous);
        let mut queue = BinaryHeap::with_capacity(self.pages.len());
        let mut pages: Vec<_> = self
            .pages
            .into_iter()
            .enumerate()
            .map(|(index, page)| {
                let page = page.sorted();
                queue.push(Reverse((page.first, index)));
                Some(Run::Waiting(page))
            })
            .collect();
        let mut spare = None;
        while let Some(Reverse((_, index))) = queue.pop() {
            let mut slot = match pages[index].take().expect("one position per active page") {
                Run::Waiting(page) => {
                    let mut slot = spare.take().unwrap_or_else(|| {
                        allocated();
                        Box::new(None)
                    });
                    *slot = Some(page.rows().peekable());
                    slot
                }
                Run::Paused(slot) => slot,
            };
            let page = slot.as_mut().as_mut().expect("active page");
            let next = queue.peek().map(|&Reverse(key)| key);
            while let Some(row) =
                page.next_if(|r| next.is_none_or(|limit| (r.key(), index) < limit))
            {
                consume(row)?;
            }
            if let Some(first) = page.peek() {
                queue.push(Reverse((first.key(), index)));
                pages[index] = Some(Run::Paused(slot));
            } else {
                // Release the page words immediately, retaining one cache
                // allocation for the next page even on a long ordered run.
                *slot = None;
                spare = Some(slot);
            }
        }
        Ok(())
    }

    pub fn project(self, mut sampling: Sampling<'_>) -> Result<Vec<Track>, ViewError> {
        self.ordered(|row| {
            if let Some((p, pose)) = sampling.identify(row) {
                sampling.push(p, pose)?;
            }
            Ok(())
        })?;
        sampling.finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::motion::tests::movement;

    const COLLIDING_BODY: u32 = 2 + 2 * SLOTS as u32;

    #[test]
    fn stationary_moves_take_one_word_and_collisions_preserve_all_groups() {
        let mut page = Page::new((0, 0), 256);
        let mut previous = [[0; 5]; SLOTS];
        let a = [1.0, -0.0, 3.0, 4.0, 5.0];
        let changes = [
            (2, a, 6),
            (2, a, 1),
            (2, [1.0, 0.0, 3.0, 4.0, 5.0], 3),
            (2, [1.0, 0.0, 3.1, 4.0, 5.0], 2),
            (COLLIDING_BODY, [1.0, 0.0, 3.1, 4.0, 0.0], 3),
            (2, a, 6),
        ];
        for (body, values, count) in changes {
            let before = page.used;
            page.push(
                Row {
                    ms: 0,
                    packet: 0,
                    body,
                    values,
                },
                &mut previous,
            );
            assert_eq!(page.used - before, count);
        }
        let mut rows = page.rows();
        for (body, values, _) in changes {
            let row = rows.next().unwrap();
            assert_eq!(row.body, body);
            assert_eq!(row.values.map(f32::to_bits), values.map(f32::to_bits));
        }
        assert!(rows.next().is_none());
    }

    #[test]
    fn compact_and_wide_entries_round_trip_all_keys_and_pose_bits() {
        let keys = [
            (0, 0, 0),
            (127, 31, 65_534),
            (127, 63, 65_534),
            (255, 63, 2),
            (256, 127, 2),
            (256, 255, 65_535),
            (257, 256, u32::MAX),
            (258, 257, 4),
            (u32::MAX, u32::MAX, 2),
            (0, 0, 6),
            (1, 1, 2),
        ];
        let mut page = Page::new((0, 0), MAX_WORDS * keys.len());
        let mut previous = [[0; 5]; SLOTS];
        for (ms, packet, body) in keys {
            let row = movement(ms, packet, body, f32::from_bits(0x7fc0_1234));
            page.push(Row::from(&row), &mut previous);
        }
        let mut rows = page.rows();
        for (ms, packet, body) in keys {
            let row = rows.next().unwrap();
            assert_eq!((row.ms, row.packet, row.body), (ms, packet, body));
            assert_eq!(row.values[0].to_bits(), 0x7fc0_1234);
            assert_eq!(row.values[1].to_bits(), (-0.0_f32).to_bits());
        }
        assert!(rows.next().is_none());
    }

    #[test]
    fn sorting_mixed_pages_preserves_pose_bits_and_physical_ties() {
        let mut seed = 27_u32;
        let mut word = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            seed
        };
        let mut raw = Vec::new();
        let mut row = movement(0, 0, 2, 0.0);
        for i in 0..16_384 {
            if i % 127 == 0 {
                row.time_ms = word();
                row.packet_id = word();
            } else if i % 3 != 0 {
                row.time_ms = row.time_ms.wrapping_add(word() % 130);
                row.packet_id = row.packet_id.wrapping_add(word() % 130);
            }
            row.character_net_guid = match i % 5 {
                0 => word(),
                1 => COLLIDING_BODY,
                _ => 2,
            };
            if i % 2 == 0 {
                row.pos_x = f32::from_bits(word());
                row.pos_y = f32::from_bits(word());
                row.pos_z = f32::from_bits(word());
            }
            if i % 7 == 0 {
                row.yaw = f32::from_bits(word());
                row.pitch = f32::from_bits(word());
            }
            raw.push(row);
        }
        let mut motion = Motion::default();
        for packet in raw.chunks(17) {
            motion.record(packet);
        }
        let mut ordered: Vec<_> = raw.iter().map(Row::from).collect();
        ordered.sort_by_key(Row::key);
        let mut expected = ordered.into_iter();
        motion
            .ordered(|row| {
                let next = expected.next().unwrap();
                assert_eq!((row.key(), row.body), (next.key(), next.body));
                assert_eq!(row.values.map(f32::to_bits), next.values.map(f32::to_bits));
                Ok(())
            })
            .unwrap();
        assert!(expected.next().is_none());
    }

    #[test]
    fn merging_allocates_only_for_overlapping_pages_and_preserves_sample_bytes() {
        use crate::{Counters, actors::Players, motion::tests::actors};

        // The first case has a single late boundary regression. In the
        // second, all seven pages overlap at every key, with physical ties.
        for (count, expected_caches) in [(1000, 2), (7, 7)] {
            let mut motion = Motion::default();
            let mut expected = Vec::new();
            for i in 0..count {
                let base = match count {
                    7 => 100,
                    _ if i + 1 == count => i * 10 - 8,
                    _ => i * 10,
                };
                let mut page = Page::new((base, 19), 4 * MAX_WORDS);
                let mut previous = [[0; 5]; SLOTS];
                for j in 0..4 {
                    let row = Row::from(&movement(base + 2 * j, 19, 2, (4 * i + j) as f32));
                    expected.push(row);
                    page.push(row, &mut previous);
                }
                motion.pages.push(page);
            }
            expected.sort_by_key(Row::key);
            let mut actual = Vec::new();
            let mut allocations = 0;
            motion
                .merge(
                    |row| {
                        actual.push(row);
                        Ok(())
                    },
                    || allocations += 1,
                )
                .unwrap();
            // Both cases hit their maximum overlap once, before any of
            // the interleaved pages can release its cache.
            assert_eq!(allocations, expected_caches);
            assert_eq!(actual, expected);
            let players = Players::fixture();
            let classes = actors();
            let sample = |rows: &[Row], hz| {
                let mut diag = Counters::default();
                let mut sampling =
                    Sampling::new(&players, &classes, vec![], &[], hz, &mut diag, None).unwrap();
                for &row in rows {
                    if let Some((id, pose)) = sampling.identify(row) {
                        sampling.push(id, pose).unwrap();
                    }
                }
                let tracks = sampling.finish().unwrap();
                assert!(!tracks.is_empty());
                (serde_json::to_vec(&tracks).unwrap(), diag)
            };
            for hz in [0, 12] {
                assert_eq!(sample(&actual, hz), sample(&expected, hz));
            }
        }
    }

    #[test]
    fn page_boundary_regressions_merge_stably_even_when_every_page_is_sorted() {
        let mut motion = Motion::default();
        let mut expected = Vec::new();
        for _ in 0..3 {
            let mut i = 0;
            loop {
                let row = movement(i, 19, 2, expected.len() as f32);
                expected.push(Row::from(&row));
                motion.record(&[row]);
                if motion.pages.last().unwrap().full() {
                    break;
                }
                i += 1;
            }
        }
        assert!(motion.pages.iter().all(|p| !p.regressed));
        expected.sort_by_key(Row::key);
        let mut actual = Vec::new();
        motion
            .ordered(|r| {
                actual.push(r);
                Ok(())
            })
            .unwrap();
        assert_eq!(actual, expected);
    }
}

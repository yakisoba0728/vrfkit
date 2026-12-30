#![forbid(unsafe_code)]

//! Native intake keeps only the replay coordinates and the displayed pose.
//! A stable sort suffices within a page. The page number is the final tie
//! breaker when merging pages, including ties across different player bodies.

use super::{Row, Sampling, Track};
use crate::ViewError;
use std::{cmp::Reverse, collections::BinaryHeap};
use vrf_records::MovementRecord;

// Match the size of an output sample page so that the allocator can recycle
// the input incrementally while retaining all distinct times at 0 Hz.
const ROWS: usize = 1536;

#[derive(Default)]
pub(crate) struct Motion {
    pages: Vec<Vec<Row>>,
}

impl Motion {
    pub fn record(&mut self, mut rows: &[MovementRecord]) {
        while !rows.is_empty() {
            if self.pages.last().is_none_or(|page| page.len() == ROWS) {
                self.pages.push(Vec::with_capacity(ROWS));
            }
            let page = self.pages.last_mut().expect("a page was just allocated");
            let n = rows.len().min(ROWS - page.len());
            page.extend(rows[..n].iter().map(Row::from));
            rows = &rows[n..];
        }
    }

    fn ordered(
        self,
        mut consume: impl FnMut(Row) -> Result<(), ViewError>,
    ) -> Result<(), ViewError> {
        // Regressions are local in ordinary streams. Pop a whole uninterrupted
        // run at once. A completely ordered page requires no per-row heap work.
        let mut queue = BinaryHeap::with_capacity(self.pages.len());
        let mut pages: Vec<_> = self
            .pages
            .into_iter()
            .enumerate()
            .map(|(index, mut rows)| {
                if !rows.is_sorted_by_key(Row::key) {
                    rows.sort_by_key(Row::key);
                }
                queue.push(Reverse((rows[0].key(), index)));
                Some(rows.into_iter())
            })
            .collect();
        while let Some(Reverse((_, index))) = queue.pop() {
            let mut page = pages[index].take().expect("one position per active page");
            let next = queue.peek().map(|&Reverse(key)| key);
            let count = match next {
                Some(limit) if (page.as_slice().last().unwrap().key(), index) > limit => page
                    .as_slice()
                    .partition_point(|r| (r.key(), index) < limit),
                _ => page.len(),
            };
            for row in page.by_ref().take(count) {
                consume(row)?;
            }
            if let Some(first) = page.as_slice().first() {
                queue.push(Reverse((first.key(), index)));
                pages[index] = Some(page);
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

#![forbid(unsafe_code)]

//! Only diagnostic movement counts are independent of packet delivery.
//! Check declarations on the walker and send bounded, ordered windows. The
//! worker never sees the registry, and its first error remains in wire order.

use crate::DecodeStats;
use std::io;
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::thread::{Builder, Scope, ScopedJoinHandle};
use vrf_base::BitSpan;
use vrf_decode::RpcDecodeReport;

const MAX_CALLS: usize = 256;
const BATCH_BYTES: usize = 64 << 10;

#[derive(Default)]
pub(super) struct Totals {
    pub stats: DecodeStats,
    pub moves: u64,
}

#[derive(Default)]
struct Batch {
    bytes: Vec<u8>,
    // None denotes a declaration mismatch. Never read its payload.
    calls: Vec<Option<(u64, u64)>>,
}

impl Batch {
    fn decode(&mut self, totals: &mut Totals) {
        for call in self.calls.drain(..) {
            let Some((start, bits)) = call else {
                totals.stats.movement_mismatch();
                continue;
            };
            let window = BitSpan::new(&self.bytes, start, bits).expect("copied movement window");
            let report = RpcDecodeReport::decode(&mut window.cursor(), |_, _| {});
            totals.moves += u64::from(report.counts.total_moves);
            totals.stats.movement(&report);
        }
        self.bytes.clear();
        if self.bytes.capacity() > BATCH_BYTES {
            self.bytes = Vec::new();
        }
    }
}

/// Exactly two batches circulate, one per thread. A single large partial
/// can exceed the batching target but remains subject to the transport cap.
pub(crate) struct Queue {
    send: SyncSender<Batch>,
    free: Receiver<Batch>,
    current: Batch,
    busy: bool,
}

impl Queue {
    pub(super) fn start<'scope>(
        scope: &'scope Scope<'scope, '_>,
    ) -> io::Result<(Self, ScopedJoinHandle<'scope, Totals>)> {
        let (send, work) = sync_channel::<Batch>(1);
        let (recycle, free) = sync_channel(1);
        let worker = Builder::new()
            .name("vrf-movement".into())
            .spawn_scoped(scope, move || {
                let mut totals = Totals::default();
                for mut batch in work {
                    batch.decode(&mut totals);
                    if recycle.send(batch).is_err() {
                        break;
                    }
                }
                totals
            })?;
        Ok((
            Self {
                send,
                free,
                current: Batch::default(),
                busy: false,
            },
            worker,
        ))
    }

    pub fn push(&mut self, payload: BitSpan<'_>, valid: bool) {
        if self.current.calls.len() == MAX_CALLS
            || self.current.bytes.len() + payload.byte_len() + 1 > BATCH_BYTES
        {
            self.flush();
        }
        let batch = &mut self.current;
        let window = valid.then(|| {
            // Keep the boundary bytes intact and restrict the logical bits.
            // Shifting every word into byte alignment would add a second pass.
            let first = (payload.start_bit() / 8) as usize;
            let end = (payload.start_bit() + payload.bit_len()).div_ceil(8) as usize;
            let start = batch.bytes.len() as u64 * 8 + payload.start_bit() % 8;
            if batch.bytes.capacity() == 0 {
                batch.bytes.reserve_exact(BATCH_BYTES.max(end - first));
            }
            batch.bytes.extend_from_slice(&payload.data()[first..end]);
            (start, payload.bit_len())
        });
        batch.calls.push(window);
    }

    pub fn flush(&mut self) {
        if self.current.calls.is_empty() {
            return;
        }
        // Only a worker panic can disconnect these endpoints. The scheduler
        // checks the join result before accepting any counters.
        let next = if self.busy {
            self.free.recv().unwrap_or_default()
        } else {
            Batch::default()
        };
        let ready = std::mem::replace(&mut self.current, next);
        self.busy = self.send.send(ready).is_ok();
    }
}

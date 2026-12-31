#![forbid(unsafe_code)]

//! Each pending channel owns exactly one assembly. Remove it from the
//! budget before checking a replacement. Re-admit it only on success.

use crate::channel::Channel;
use crate::packet::Sequence;
use crate::{BunchHeader, NetStats, PartialPayloadReason as Reason, RejectedPartialFragment};
use smallvec::SmallVec;
use vrf_base::{
    BitSpan, MAX_ACTIVE_PARTIAL_BUNCHES, MAX_BUFFERED_PARTIAL_BITS, MAX_SINGLE_PARTIAL_BITS,
};
use vrf_records::FxHashMap;

#[derive(Default)]
pub(crate) struct Fragments {
    pending: FxHashMap<u32, Assembly>,
    bits: usize,
    spare: Vec<u8>,
}

pub(crate) struct Assembly {
    pub(crate) initial: BunchHeader,
    sequence: Sequence,
    bytes: Vec<u8>,
    bits: usize,
}

impl Assembly {
    pub(crate) fn span(&self) -> BitSpan<'_> {
        BitSpan::with_bit_len(&self.bytes, self.bits as u64).expect("appended complete window")
    }

    pub(crate) fn rejected(&self, reason: Reason, at: Option<i32>) -> RejectedPartialFragment<'_> {
        RejectedPartialFragment {
            header: &self.initial,
            payload_kind: "accumulated_payload",
            reason,
            payload: self.span(),
            rejection_packet_id: at,
        }
    }

    /// Only the last fragment can carry a partial byte. Pack directly into
    /// the final allocation, even for a bit-offset input window.
    fn append(&mut self, payload: BitSpan<'_>, aggregate: usize, last: bool) -> Result<(), Reason> {
        let bits = payload.bit_len() as usize;
        if !last && bits % 8 != 0 {
            return Err(Reason::NonByteAlignedFragment);
        }
        if bits > MAX_SINGLE_PARTIAL_BITS - self.bits
            || bits > MAX_BUFFERED_PARTIAL_BITS - aggregate
        {
            return Err(Reason::BufferedBitsLimit);
        }
        let offset = self.bytes.len();
        let extra = payload.byte_len();
        // Amortize growth without doubling past the per-chain limit when
        // a long sequence uses awkward (non-power-of-two) fragment sizes.
        let maximum = MAX_SINGLE_PARTIAL_BITS / 8;
        let capacity = self.bytes.capacity();
        let reserve = if offset + extra > capacity && capacity > maximum / 2 {
            self.bytes.try_reserve_exact(maximum - offset)
        } else {
            self.bytes.try_reserve(extra)
        };
        reserve.map_err(|_| Reason::AllocationFailure)?;
        if let Some(bytes) = payload.as_bytes() {
            self.bytes.extend_from_slice(bytes);
        } else {
            self.bytes.resize(offset + extra, 0);
            payload
                .copy_to(&mut self.bytes[offset..])
                .expect("reserved span size");
        }
        self.bits += bits;
        Ok(())
    }

    pub(crate) fn completed_header(&self, last: &BunchHeader) -> BunchHeader {
        const _: () = assert!(MAX_SINGLE_PARTIAL_BITS <= i32::MAX as usize);
        BunchHeader {
            close: last.close,
            dormant: last.dormant,
            close_reason: last.close_reason,
            partial_final: true,
            partial_completed: true,
            payload_bit_count: self.bits as i32,
            ..self.initial
        }
    }
}

impl<'a> RejectedPartialFragment<'a> {
    pub(crate) fn current(header: &'a BunchHeader, payload: BitSpan<'a>, reason: Reason) -> Self {
        Self {
            header,
            payload_kind: "current_fragment",
            reason,
            payload,
            rejection_packet_id: Some(header.packet_id),
        }
    }
}

impl Fragments {
    pub(crate) fn interrupt(&mut self) {
        for assembly in self.pending.values_mut() {
            assembly.sequence.interrupt();
        }
    }

    pub(crate) fn take(&mut self, channel: u32) -> Option<Assembly> {
        let entry = self.pending.remove(&channel)?;
        self.bits -= entry.bits;
        Some(entry)
    }

    /// Deterministic EOF evidence, independent of hash table iteration.
    pub(crate) fn unfinished(&self) -> SmallVec<[u32; 8]> {
        let mut ids: SmallVec<_> = self.pending.keys().copied().collect();
        ids.sort_unstable();
        ids
    }

    pub(crate) fn recycle(&mut self, mut assembly: Assembly) {
        // Keep one reusable allocation, bounded by the per-chain budget.
        if assembly.bytes.capacity() >= self.spare.capacity() {
            assembly.bytes.clear();
            self.spare = assembly.bytes;
        }
    }

    /// A replacement initial displaces the old chain even when the new
    /// fragment will fail its own alignment or resource checks. Report the
    /// old evidence first and charge the two causes independently.
    #[cold]
    pub(crate) fn push<E>(
        &mut self,
        mut header: BunchHeader,
        payload: BitSpan<'_>,
        channel: &mut Channel,
        stats: &mut NetStats,
        mut emit: impl FnMut(RejectedPartialFragment<'_>) -> Result<(), E>,
    ) -> Result<Option<Assembly>, E> {
        stats.partial_bunches += 1;
        let key = header.channel_index;
        let at = Some(header.packet_id);
        let mut previous = self.take(key);
        let overlap = header.partial_initial && previous.is_some();
        if header.partial_initial {
            if let Some(old) = previous.take() {
                stats.partial_errors += 1;
                stats.partial_overlapping_initial += 1;
                stats.skipped_bits += old.bits as u64;
                channel.discard_opening(stats);
                emit(old.rejected(Reason::OverlappingInitial, at))?;
                self.recycle(old);
                header.partial_error = Some(Reason::OverlappingInitial);
            }
        }

        let failure = if header.partial_initial {
            (self.pending.len() >= MAX_ACTIVE_PARTIAL_BUNCHES).then_some(Reason::ActiveStateLimit)
        } else {
            match &previous {
                None => Some(Reason::MissingInitial),
                Some(old) if !old.sequence.follows(&header) => Some(Reason::MismatchedContinuation),
                Some(_) => None,
            }
        };
        if let Some(reason) = failure {
            reject(&header, reason, payload.bit_len(), stats);
            if let Some(old) = previous {
                channel.discard_opening(stats);
                stats.skipped_bits += old.bits as u64;
                emit(old.rejected(reason, at))?;
                self.recycle(old);
            }
            if header.partial_initial && header.open {
                channel.failed_open(stats);
            }
            header.partial_error = Some(reason);
            emit(RejectedPartialFragment::current(&header, payload, reason))?;
            return Ok(None);
        }

        let mut chain = previous.unwrap_or_else(|| Assembly {
            initial: header,
            sequence: Sequence::start(&header),
            bytes: Vec::new(),
            bits: 0,
        });
        // The only active chain can reuse the previous assembly however
        // many fragments it spanned. With concurrent chains, avoid pinning
        // a large allocation on each tiny pending initial. A final returns
        // its buffer immediately. Empty fragments need no storage.
        if chain.bytes.capacity() == 0
            && !payload.is_empty()
            && (header.partial_final
                || self.pending.is_empty()
                || self.spare.capacity() <= 2 * payload.byte_len())
        {
            chain.bytes = std::mem::take(&mut self.spare);
        }
        let total = self.bits + chain.bits;
        if let Err(reason) = chain.append(payload, total, header.partial_final) {
            reject(&header, reason, payload.bit_len(), stats);
            if !header.partial_initial {
                channel.discard_opening(stats);
                stats.skipped_bits += chain.bits as u64;
                emit(chain.rejected(reason, at))?;
            } else if header.open {
                channel.failed_open(stats);
            }
            self.recycle(chain);
            header.partial_error = Some(reason);
            emit(RejectedPartialFragment::current(&header, payload, reason))?;
            return Ok(None);
        }

        stats.partial_fragments += 1;
        if overlap && header.partial_final {
            // An overlapping one-fragment chain never counts as complete.
            // Do not invent a second row for its empty accumulated payload.
            if header.open {
                channel.failed_open(stats);
            }
            if chain.bits > 0 {
                stats.skipped_bits += chain.bits as u64;
                emit(chain.rejected(Reason::OverlappingInitial, at))?;
            }
            self.recycle(chain);
            return Ok(None);
        }

        if header.partial_initial && header.open {
            channel.mark_opening();
        }
        if header.partial_final {
            stats.partial_completed += 1;
            return Ok(Some(chain));
        }
        chain.sequence = Sequence::start(&header);
        self.bits += chain.bits;
        self.pending.insert(key, chain);
        Ok(None)
    }
}

fn reject(header: &BunchHeader, reason: Reason, bits: u64, stats: &mut NetStats) {
    stats.partial_errors += 1;
    stats.skipped_bits += bits;
    match reason {
        Reason::MissingInitial => {
            stats.partial_missing_initial += 1;
            stats.partial_missing_initial_final += u64::from(header.partial_final);
            stats.partial_missing_initial_reliable += u64::from(header.reliable);
            stats.partial_missing_initial_bits += bits;
        }
        Reason::MismatchedContinuation => stats.partial_mismatched_continuation += 1,
        Reason::NonByteAlignedFragment => stats.partial_non_byte_aligned += 1,
        Reason::PayloadOverrun => stats.partial_payload_overrun += 1,
        Reason::ActiveStateLimit | Reason::BufferedBitsLimit | Reason::AllocationFailure => {
            stats.partial_resource_limit_failures += 1;
        }
        Reason::ChannelClosed
        | Reason::ChannelStateLimit
        | Reason::EndOfStream
        | Reason::OverlappingInitial => unreachable!("separate lifecycle accounting"),
    }
}

#[cfg(test)]
mod tests;

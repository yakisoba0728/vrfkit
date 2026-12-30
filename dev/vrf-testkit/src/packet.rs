//! Packet and bunch framing. Sentinels belong to the packet as a whole.
#![forbid(unsafe_code)]

use crate::schema::{Guid, Name};
use crate::{BitBuf, BitWrite, count, size};

pub const MAX_PACKET_BITS: u32 = 16_384;

/// A reliable data bunch by default. Expose the flags separately so tests can
/// construct overlapping fragments, unreliable opens and unknown close codes.
#[derive(Clone, Debug)]
pub struct Bunch {
    pub channel: u32,
    pub open: bool,
    pub close: Option<u32>,
    pub paused: bool,
    pub reliable: bool,
    pub package_map: bool,
    pub must_map: bool,
    /// Initial and final flags. Both may be false for a middle fragment.
    pub partial: Option<(bool, bool)>,
    pub valorant_bit: bool,
    pub name: Name,
    pub payload: BitBuf,
}

impl Bunch {
    pub fn new(channel: u32, payload: impl Into<BitBuf>) -> Self {
        Self {
            channel,
            open: false,
            close: None,
            paused: false,
            reliable: true,
            package_map: false,
            must_map: false,
            partial: None,
            valorant_bit: false,
            name: Name::Index(1),
            payload: payload.into(),
        }
    }

    /// Reason zero destroys the actor, one enters dormancy.
    pub fn close(channel: u32, reason: u32) -> Self {
        let mut bunch = Self::new(channel, Vec::new());
        bunch.close = Some(reason);
        bunch
    }

    /// GUID declarations here lack the individual size words used by a frame.
    pub fn exports(channel: u32, guids: &[Guid]) -> Self {
        let mut bunch = Self::new(channel, Vec::new());
        bunch.package_map = true;
        bunch.payload.bit(false).i32(size(guids.len()));
        for guid in guids {
            bunch.payload.bytes(&guid.export(None));
        }
        bunch
    }

    /// Prepend a must-be-mapped GUID list, before any actor open.
    pub fn requiring(mut self, guids: &[u32]) -> Self {
        assert!(!self.package_map && !self.must_map);
        let mut prefix = BitBuf::new();
        prefix.u16(guids.len().try_into().expect("too many mapped GUIDs"));
        for &guid in guids {
            prefix.int_packed(guid);
        }
        prefix.append(&mut self.payload);
        self.payload = prefix;
        self.must_map = true;
        self
    }

    fn write_header(&self, out: &mut BitBuf) {
        let control = self.open || self.close.is_some();
        out.bit(control);
        if control {
            out.bit(self.open).bit(self.close.is_some());
            if let Some(reason) = self.close {
                out.serialized_int(reason, 15);
            }
        }
        out.bit(self.paused)
            .bit(self.reliable)
            .int_packed(self.channel)
            .bit(self.package_map)
            .bit(self.must_map)
            .bit(self.partial.is_some())
            .bit(self.valorant_bit);
        if let Some((first, last)) = self.partial {
            out.bit(first).bit(last);
        }
        if self.open || self.reliable {
            self.name.write_bits(out);
        }
    }

    /// Append a single bunch, without a packet sentinel.
    pub fn write_to(&self, out: &mut BitBuf) {
        self.write_header(out);
        self.write_payload(out);
    }

    fn write_payload(&self, out: &mut BitBuf) {
        out.serialized_int(count(self.payload.len()), MAX_PACKET_BITS)
            .extend_bits(&self.payload);
    }

    pub fn packet(&self) -> Vec<u8> {
        packet(std::slice::from_ref(self))
    }

    /// Fit one logical bunch into one or more 2 KiB packets. The full
    /// header is an upper bound on any fragment's header except for the
    /// two extra partial flags. The final packet also keeps its sentinel.
    pub fn packets(self) -> Vec<Vec<u8>> {
        assert!(self.partial.is_none(), "expected an unsplit bunch");
        let mut bits = BitBuf::new();
        self.write_header(&mut bits);
        let overhead = bits.len() + MAX_PACKET_BITS.ilog2() as usize + 1;
        let available = (MAX_PACKET_BITS as usize)
            .checked_sub(overhead)
            .expect("bunch header exceeds packet limit");
        if self.payload.len() <= available {
            self.write_payload(&mut bits);
            return vec![bits.terminated()];
        }
        assert!(
            available >= 10,
            "packet cannot hold a partial byte and flags"
        );
        self.fragments((available - 2) / 8)
            .iter()
            .map(Self::packet)
            .collect()
    }

    /// Split into byte-aligned fragments. Only the final fragment may end
    /// mid-byte. The size argument excludes headers, in bytes. Use
    /// [Self::packets] to account for the transport limit automatically.
    pub fn fragments(mut self, max_bytes: usize) -> Vec<Self> {
        assert!(self.partial.is_none() && max_bytes > 0);
        let limit = max_bytes.saturating_mul(8);
        if self.payload.len() <= limit {
            return vec![self];
        }
        let payload = std::mem::take(&mut self.payload);
        let chunks = payload.chunks(limit);
        let total = chunks.len();
        chunks
            .enumerate()
            .map(|(i, piece)| {
                let first = i == 0;
                let last = i + 1 == total;
                let mut fragment = self.clone();
                fragment.payload.extend_from_slice(piece);
                fragment.partial = Some((first, last));
                fragment.open &= first;
                fragment.must_map &= first;
                if !last {
                    fragment.close = None;
                }
                fragment
            })
            .collect()
    }
}

/// A zero-bunch packet is a single byte containing only the sentinel.
/// This low-level constructor permits oversized packets for limit tests.
pub fn packet(bunches: &[Bunch]) -> Vec<u8> {
    let mut payload = BitBuf::new();
    for bunch in bunches {
        bunch.write_to(&mut payload);
    }
    payload.terminated()
}

pub fn reliable_packet(
    channel: u32,
    payload: &[bool],
    open: bool,
    partial: Option<(bool, bool)>,
) -> Vec<u8> {
    let mut bunch = Bunch::new(channel, payload);
    bunch.open = open;
    bunch.partial = partial;
    bunch.packet()
}

/// A syntactically valid actor open with an opaque, unresolved RPC block.
pub fn unresolved_packet_with(channel: u32, wire_bits: &[bool]) -> Vec<u8> {
    let mut actor = BitBuf::new();
    actor.int_packed(3).bit(false).bit(true).sized(wire_bits);
    reliable_packet(channel, &actor, true, None)
}

pub fn unresolved_packet() -> Vec<u8> {
    unresolved_packet_with(2, &[false; 7])
}

pub fn unfinished_partial_packet() -> Vec<u8> {
    reliable_packet(2, BitBuf::new().int_packed(3), true, Some((true, false)))
}

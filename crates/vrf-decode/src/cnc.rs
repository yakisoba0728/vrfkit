#![forbid(unsafe_code)]

//! ClassNetCache call framing. The declared function count includes holes.
//! A claim of one complete call also requires a minimal packed length.

use smallvec::SmallVec;
use vrf_base::Cursor;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CncRpc {
    pub handle: u32,
    pub payload_bits: u32,
    /// Relative to the first unread bit when the walk started.
    pub payload_offset: u64,
}

fn handle(r: &mut Cursor<'_>, n: u32) -> Option<u32> {
    r.read_uint(n.max(2)).ok().filter(|&index| index < n)
}

pub fn decode_single(mut input: Cursor<'_>, function_count: u32) -> Option<(u32, Cursor<'_>)> {
    let h = handle(&mut input, function_count)?;
    let n = u64::from(input.read_minimal_int_packed().ok()??);
    (n == input.remaining()).then(|| (h, input.remaining_span().cursor()))
}

pub fn decode_cnc_reader(input: Cursor<'_>, function_count: u32) -> Option<SmallVec<[CncRpc; 2]>> {
    let mut calls = SmallVec::new();
    let mut r = input.remaining_span().cursor();
    while !r.at_end() {
        let handle = handle(&mut r, function_count)?;
        let payload_bits = r.packed().ok()?;
        let payload_offset = r.bit_pos();
        r.skip_bits(payload_bits.into()).ok()?;
        calls.push(CncRpc {
            handle,
            payload_bits,
            payload_offset,
        });
    }
    (!calls.is_empty()).then_some(calls)
}

pub fn decode_cnc_payload(
    payload: &[u8],
    bit_count: u32,
    function_count: u32,
) -> Option<Vec<CncRpc>> {
    let input = Cursor::with_bit_len(payload, bit_count.into()).ok()?;
    decode_cnc_reader(input, function_count).map(SmallVec::into_vec)
}

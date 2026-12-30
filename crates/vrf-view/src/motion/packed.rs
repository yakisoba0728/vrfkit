#![forbid(unsafe_code)]

//! Motion intake and published samples use the high three bits of the
//! header to mark changes to position, height and rotation. Compare the
//! transmitted bits, including the signs of zeros, without quantizing.

const XY: u32 = 1 << 29;
const HEIGHT: u32 = 1 << 30;
const ANGLES: u32 = 1 << 31;
pub(super) const KEY: u32 = XY - 1;

// Independent page sizes in words. Reuse released movement pages for the
// output at 3, 12 and 24 KiB. Each player's track can begin even smaller.
pub(super) fn next_page(words: usize) -> usize {
    (words * 4).clamp(768, 6144)
}

#[inline]
pub(super) fn encode(out: &mut [u32], mut n: usize, pose: [f32; 5], old: &mut [u32; 5]) -> usize {
    let values = pose.map(f32::to_bits);
    let mut header = out[0];
    if old[..2] != values[..2] {
        header |= XY;
    }
    if old[2] != values[2] {
        header |= HEIGHT;
    }
    if old[3..] != values[3..] {
        header |= ANGLES;
    }
    out[0] = header;
    // Bytes beyond the groups we keep are scratch, overwritten by the
    // next row. Both callers reserve the longest possible record first.
    out[n..n + 2].copy_from_slice(&values[..2]);
    n += 2 * usize::from(header & XY != 0);
    out[n] = values[2];
    n += usize::from(header & HEIGHT != 0);
    out[n..n + 2].copy_from_slice(&values[3..]);
    n += 2 * usize::from(header & ANGLES != 0);
    *old = values;
    n
}

#[inline]
pub(super) fn decode(input: &[u32], mut n: usize, values: &mut [u32; 5]) -> usize {
    let header = input[0];
    if header & XY != 0 {
        values[..2].copy_from_slice(&input[n..n + 2]);
        n += 2;
    }
    if header & HEIGHT != 0 {
        values[2] = input[n];
        n += 1;
    }
    if header & ANGLES != 0 {
        values[3..].copy_from_slice(&input[n..n + 2]);
        n += 2;
    }
    n
}

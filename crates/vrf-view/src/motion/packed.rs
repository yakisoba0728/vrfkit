#![forbid(unsafe_code)]

//! Motion intake and published samples share an exact pose encoding.
//! Four high bits select unchanged, compact or full-width groups.

const DELTA_XY: u32 = 1 << 28;
const XY: u32 = 1 << 29;
const HEIGHT: u32 = 1 << 30;
const ANGLES: u32 = 1 << 31;
pub(super) const KEY: u32 = DELTA_XY - 1;

// Independent page sizes in words. Reuse released movement pages for the
// output at 3, 12 and 24 KiB. Each player's track can begin even smaller.
pub(super) fn next_page(words: usize) -> usize {
    (words * 4).clamp(768, 6144)
}

#[inline]
pub(super) fn encode(out: &mut [u32], mut n: usize, pose: [f32; 5], old: &mut [u32; 5]) -> usize {
    let values = pose.map(f32::to_bits);
    let mut header = out[0];
    // Differences of bit patterns are lossless even across a change
    // of exponent. The biased range check tests two signed i16s.
    let x = values[0].wrapping_sub(old[0]);
    let y = values[1].wrapping_sub(old[1]);
    let xy = old[..2] != values[..2];
    let short = (x.wrapping_add(32768) | y.wrapping_add(32768)) < 65536;
    // Both callers reserve a full pose. Write into that scratch space
    // and advance only by the number of words needed for each group.
    out[n] = if short {
        (x & 0xffff) | (y << 16)
    } else {
        values[0]
    };
    out[n + 1] = values[1];
    header |= u32::from(xy) * if short { DELTA_XY } else { XY };
    n += usize::from(xy) + usize::from(xy && !short);
    let z = values[2] != old[2];
    header |= u32::from(z) * HEIGHT;
    out[n] = values[2];
    n += usize::from(z);
    let turn = old[3..] != values[3..];
    out[n..n + 2].copy_from_slice(&values[3..]);
    n += 2 * usize::from(turn);
    header |= u32::from(turn) * ANGLES;
    out[0] = header;
    *old = values;
    n
}

#[inline]
pub(super) fn decode(input: &[u32], mut n: usize, values: &mut [u32; 5]) -> usize {
    let header = input[0];
    if header & DELTA_XY != 0 {
        let word = input[n];
        values[0] = values[0].wrapping_add(word as i16 as u32);
        values[1] = values[1].wrapping_add((word >> 16) as i16 as u32);
        n += 1;
    } else if header & XY != 0 {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn check(pose: [f32; 5], prior: [u32; 5], flags: u32, words: usize) {
        let mut stored = [0; 6];
        stored[0] = KEY - 1;
        let mut encoder = prior;
        let mut decoder = prior;
        assert_eq!(encode(&mut stored, 1, pose, &mut encoder), words);
        assert_eq!(stored[0], (KEY - 1) | flags);
        assert_eq!(decode(&stored, 1, &mut decoder), words);
        assert_eq!(decoder, pose.map(f32::to_bits));
        assert_eq!(encoder, decoder);
        stored[0] = 0;
        assert_eq!(encode(&mut stored, 1, pose, &mut encoder), 1);
        assert_eq!(stored[0], 0);
    }

    #[test]
    fn signed_position_deltas_use_full_words_outside_the_exact_range() {
        let one = 1.0_f32.to_bits();
        let prior = [one, one, 0, 0, 0];
        for (x, y, flags, words) in [
            (one - 32768, one + 32767, DELTA_XY, 2),
            (one + 32767, one - 32768, DELTA_XY, 2),
            (one - 32769, one, XY, 3),
            (one, one + 32768, XY, 3),
        ] {
            check([x, y, 0, 0, 0].map(f32::from_bits), prior, flags, words);
        }
        check([-0.0, 0.0, 0.0, 0.0, 0.0], [0; 5], XY, 3);
        check([0.0; 5], [u32::MAX, 1, 0, 0, 0], DELTA_XY, 2);
    }
}

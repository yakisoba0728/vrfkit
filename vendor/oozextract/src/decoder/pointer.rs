use crate::decoder::Core;
use crate::ooz::error::{ErrorBuilder, ErrorContext, Res, ResultBuilder};
use std::fmt::{Display, Formatter};
use std::mem::size_of;

#[derive(Debug, Default, Copy, Clone, PartialEq, Eq)]
pub enum PointerDest {
    #[default]
    Null = 0,
    Input = 1,
    Output = 2,
    Scratch = 3,
    Temp = 4,
}

impl PointerDest {
    const fn from(value: u8) -> Self {
        match value {
            v if v == PointerDest::Input as u8 => PointerDest::Input,
            v if v == PointerDest::Output as u8 => PointerDest::Output,
            v if v == PointerDest::Scratch as u8 => PointerDest::Scratch,
            v if v == PointerDest::Temp as u8 => PointerDest::Temp,
            _ => PointerDest::Null,
        }
    }
    pub const INPUT: u8 = PointerDest::Input as u8;
    pub const OUTPUT: u8 = PointerDest::Output as u8;
    pub const SCRATCH: u8 = PointerDest::Scratch as u8;
    pub const TEMP: u8 = PointerDest::Temp as u8;
}

impl Display for PointerDest {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}", self)
    }
}

impl PartialOrd for PointerDest {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        if self == other {
            Some(std::cmp::Ordering::Equal)
        } else {
            None
        }
    }
}

#[derive(Debug, Default, Copy, Clone, PartialEq, Eq, PartialOrd)]
pub(crate) struct Pointer<const DEST: u8> {
    pub index: usize,
}

pub(crate) type Stream<const DST: u8> = (Pointer<DST>, usize);

// Even when the backing allocation still holds bytes, crossing a
// declared stream boundary would read a neighbor's data.
pub(crate) fn take<const DST: u8>(stream: &mut Stream<DST>, count: usize) -> Res<Pointer<DST>> {
    stream.1 = stream.1.checked_sub(count).msg_of(&"stream exhausted")?;
    let start = stream.0;
    stream.0 += count;
    Ok(start)
}

impl<const DEST: u8> Display for Pointer<DEST> {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}[{}]", Self::INTO, self.index)
    }
}

impl<const DEST: u8> ErrorContext for Pointer<DEST> {}

pub fn input(index: usize) -> Pointer<{ PointerDest::INPUT }> {
    Pointer { index }
}
pub fn output(index: usize) -> Pointer<{ PointerDest::OUTPUT }> {
    Pointer { index }
}
pub fn scratch(index: usize) -> Pointer<{ PointerDest::SCRATCH }> {
    Pointer { index }
}
pub fn tmp(index: usize) -> Pointer<{ PointerDest::TEMP }> {
    Pointer { index }
}

impl<const DEST: u8> Pointer<DEST> {
    const INTO: PointerDest = PointerDest::from(DEST);

    pub const fn dest(&self) -> PointerDest {
        Self::INTO
    }
}

impl<const DEST: u8> std::ops::Add<usize> for Pointer<DEST> {
    type Output = Self;

    fn add(self, rhs: usize) -> Self::Output {
        Pointer {
            index: self.index + rhs,
            ..self
        }
    }
}

impl<const DEST: u8> std::ops::Add<usize> for &Pointer<DEST> {
    type Output = Pointer<DEST>;

    fn add(self, rhs: usize) -> Self::Output {
        Pointer {
            index: self.index + rhs,
            ..*self
        }
    }
}

impl<const DEST: u8> std::ops::Add<i32> for Pointer<DEST> {
    type Output = Self;

    fn add(self, rhs: i32) -> Self::Output {
        Pointer {
            index: self.index.wrapping_add_signed(rhs as _),
            ..self
        }
    }
}

impl<const DEST: u8> std::ops::AddAssign<usize> for Pointer<DEST> {
    fn add_assign(&mut self, rhs: usize) {
        self.index += rhs
    }
}

impl<const DEST: u8> std::ops::SubAssign<usize> for Pointer<DEST> {
    fn sub_assign(&mut self, rhs: usize) {
        self.index -= rhs
    }
}

impl<const DEST: u8> std::ops::AddAssign<i32> for Pointer<DEST> {
    fn add_assign(&mut self, rhs: i32) {
        self.index = self.index.wrapping_add_signed(rhs as _)
    }
}

impl<const DEST: u8> std::ops::SubAssign<i32> for Pointer<DEST> {
    fn sub_assign(&mut self, rhs: i32) {
        self.index = self.index.wrapping_add_signed(-rhs as _)
    }
}

impl<const DEST: u8> std::ops::Sub<Pointer<DEST>> for Pointer<DEST> {
    type Output = usize;

    fn sub(self, rhs: Pointer<DEST>) -> Self::Output {
        self.index.wrapping_sub(rhs.index)
    }
}

impl<const DEST: u8> std::ops::Sub<usize> for Pointer<DEST> {
    type Output = Self;

    fn sub(self, rhs: usize) -> Self::Output {
        Pointer {
            index: self.index.wrapping_sub(rhs),
            ..self
        }
    }
}

impl<const DEST: u8> std::ops::Sub<u32> for Pointer<DEST> {
    type Output = Self;

    fn sub(self, rhs: u32) -> Self::Output {
        self.sub(rhs as usize)
    }
}

impl<const DEST: u8> std::ops::Sub<i32> for Pointer<DEST> {
    type Output = Self;

    fn sub(self, rhs: i32) -> Self::Output {
        Self {
            index: self.index.wrapping_add_signed(-rhs as _),
            ..self
        }
    }
}

// Literal runs carry three length bits and common matches carry four.
// Use fixed-width head/tail stores for disjoint slices, writing exactly
// their length. Overlap between the two stores writes the same bytes.
// Inlining exposes the common 3-bit and 4-bit lengths to the optimizer.
#[inline(always)]
fn copy_run(dst: &mut [u8], src: &[u8]) {
    let n = dst.len();
    match n {
        0 => {}
        1 => dst[0] = src[0],
        2..=3 => {
            dst[..2].copy_from_slice(&src[..2]);
            dst[n - 2..].copy_from_slice(&src[n - 2..]);
        }
        4..=7 => {
            dst[..4].copy_from_slice(&src[..4]);
            dst[n - 4..].copy_from_slice(&src[n - 4..]);
        }
        8..=15 => {
            dst[..8].copy_from_slice(&src[..8]);
            dst[n - 8..].copy_from_slice(&src[n - 8..]);
        }
        _ => dst.copy_from_slice(src),
    }
}

impl Core<'_> {
    // Slice from the start first. A wrapping match distance then fails
    // without computing a second, possibly overflowing, end position.
    fn readable<const SRC: u8>(&self, p: Pointer<SRC>) -> Res<&[u8]> {
        let bytes: &[u8] = match p.dest() {
            PointerDest::Input => self.input,
            PointerDest::Output => self.output,
            PointerDest::Scratch => self.scratch,
            PointerDest::Temp => self.tmp,
            PointerDest::Null => return Err(ErrorBuilder::default().into()),
        };
        Ok(bytes.get(p.index..).msg_of(&p)?)
    }

    fn writable<const DEST: u8>(&mut self, p: Pointer<DEST>) -> Res<&mut [u8]> {
        let bytes: &mut [u8] = match p.dest() {
            PointerDest::Output => self.output,
            PointerDest::Scratch => self.scratch,
            PointerDest::Temp => self.tmp,
            PointerDest::Input | PointerDest::Null => return Err(ErrorBuilder::default().into()),
        };
        Ok(bytes.get_mut(p.index..).msg_of(&p)?)
    }

    pub fn get_byte<const DEST: u8>(&self, p: Pointer<DEST>) -> Res<u8> {
        Ok(*self.readable(p)?.first().msg_of(&p)?)
    }

    pub fn get_slice<const DEST: u8>(&self, p: Pointer<DEST>, n: usize) -> Res<&[u8]> {
        Ok(self.readable(p)?.get(..n).msg_of(&(p, n))?)
    }

    pub fn get_le_bytes<const DEST: u8>(&mut self, p: Pointer<DEST>, n: usize) -> Res<usize> {
        let mut bytes = [0; size_of::<usize>()];
        bytes
            .get_mut(..n)
            .msg_of(&n)?
            .copy_from_slice(self.get_slice(p, n)?);
        Ok(usize::from_le_bytes(bytes))
    }
    pub fn get_be_bytes<const DEST: u8>(&mut self, p: Pointer<DEST>, n: usize) -> Res<usize> {
        const B: usize = size_of::<usize>();
        let mut bytes = [0; B];
        let index = B.checked_sub(n).msg_of(&n)?;
        bytes[index..].copy_from_slice(self.get_slice(p, n)?);
        Ok(usize::from_be_bytes(bytes))
    }
    // The final word may straddle the end of a backing buffer.
    // Reads pad it with zeros. Writes always require their full range.
    pub fn get_arr<const DEST: u8, const LEN: usize>(&self, p: Pointer<DEST>) -> Res<[u8; LEN]> {
        let bytes = self.readable(p)?;
        if let Some(word) = bytes.first_chunk() {
            return Ok(*word);
        }
        let mut result = [0; LEN];
        result[..bytes.len()].copy_from_slice(bytes);
        Ok(result)
    }

    pub fn set<const DEST: u8>(&mut self, p: Pointer<DEST>, v: u8) -> Res<()> {
        *self.writable(p)?.first_mut().msg_of(&p)? = v;
        Ok(())
    }

    pub fn set_bytes<const DEST: u8>(&mut self, p: Pointer<DEST>, v: &[u8]) -> Res<()> {
        self.writable(p)?
            .get_mut(..v.len())
            .msg_of(&(p, v.len()))?
            .copy_from_slice(v);
        Ok(())
    }

    /// Copy eight bytes at a time, reading earlier writes on overlap.
    /// Only a backward match can grow its own history. In that case
    /// bounding the destination also bounds the entire source.
    #[inline(always)]
    pub fn repeat_copy_64<const DEST: u8, const SRC: u8>(
        &mut self,
        dest: Pointer<DEST>,
        src: Pointer<SRC>,
        bytes: usize,
    ) -> Res<()> {
        if dest.dest() != src.dest() || src.index >= dest.index {
            return self.copy_bytes(dest, src, bytes);
        }

        let buf: &mut [u8] = match dest.dest() {
            PointerDest::Null | PointerDest::Input => self.raise(format!("{}", dest))?,
            PointerDest::Output => self.output,
            PointerDest::Scratch => self.scratch,
            PointerDest::Temp => self.tmp,
        };
        let (src, dst) = (src.index, dest.index);
        let end = dst.checked_add(bytes).msg_of(&"copy length")?;
        let buf = buf.get_mut(..end).msg_of(&(src, dst, bytes))?;
        if src + bytes <= dst {
            let (history, tail) = buf.split_at_mut(dst);
            copy_run(tail, &history[src..src + bytes]);
        } else if bytes <= 8 {
            buf.copy_within(src..src + bytes, dst);
        } else {
            // This match grows its own history, eight bytes at a time.
            let mut n = 0;
            while n < bytes {
                buf.copy_within(src + n..src + bytes.min(n + 8), dst + n);
                n += 8;
            }
        }
        Ok(())
    }

    pub fn copy_64_add<const DEST: u8, const LHS: u8>(
        &mut self,
        dest: Pointer<DEST>,
        lhs: Pointer<LHS>,
        rhs: Pointer<DEST>,
        n: usize,
    ) -> Res<()> {
        if n == 0 {
            return Ok(());
        }
        self.get_slice(lhs, n)?;
        self.get_slice(rhs, n)?;
        self.get_slice(dest, n)?;
        // Each history word is sampled before writing it. The final
        // addition may read padding, but only the requested bytes belong
        // to this run. Bytes after it can be another stream's history.
        for i in (0..n).step_by(8) {
            let left: [u8; 8] = self.get_arr(lhs + i)?;
            let right: [u8; 8] = self.get_arr(rhs + i)?;
            let bytes: [u8; 8] = std::array::from_fn(|j| left[j].wrapping_add(right[j]));
            let len = (n - i).min(8);
            copy_run(&mut self.writable(dest + i)?[..len], &bytes[..len]);
        }
        Ok(())
    }

    #[inline(always)]
    pub fn copy_bytes<const DEST: u8, const SRC: u8>(
        &mut self,
        dest: Pointer<DEST>,
        src: Pointer<SRC>,
        n: usize,
    ) -> Res<()> {
        use PointerDest::{Input, Output, Scratch, Temp};

        let (src, dst) = (src.index, dest.index);
        let end = src.max(dst).checked_add(n).msg_of(&"copy length")?;
        let (out, data): (&mut [u8], &[u8]) =
            match (PointerDest::from(DEST), PointerDest::from(SRC)) {
                (Output, Input) => (self.output, self.input),
                (Output, Scratch) => (self.output, self.scratch),
                (Output, Temp) => (self.output, self.tmp),
                (Scratch, Input) => (self.scratch, self.input),
                (Scratch, Output) => (self.scratch, self.output),
                (Scratch, Temp) => (self.scratch, self.tmp),
                (Temp, Input) => (self.tmp, self.input),
                (Temp, Output) => (self.tmp, self.output),
                (Temp, Scratch) => (self.tmp, self.scratch),
                (dest, source) if dest == source => {
                    let buf: &mut [u8] = match dest {
                        Output => self.output,
                        Scratch => self.scratch,
                        Temp => self.tmp,
                        _ => return Err(ErrorBuilder::default().into()),
                    };
                    buf.get_mut(..end)
                        .msg_of(&(src, dst, n))?
                        .copy_within(src..src + n, dst);
                    return Ok(());
                }
                _ => return Err(ErrorBuilder::default().into()),
            };
        let out = out.get_mut(dst..dst + n).msg_of(&(dst, n))?;
        let data = data.get(src..src + n).msg_of(&(src, n))?;
        copy_run(out, data);
        Ok(())
    }

    pub fn memset<const DEST: u8>(&mut self, p: Pointer<DEST>, v: u8, n: usize) -> Res<()> {
        self.writable(p)?.get_mut(..n).msg_of(&(p, n))?.fill(v);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn added_literals_do_not_touch_the_next_run() {
        const N: usize = 48;
        let initial: [u8; N] = std::array::from_fn(|i| i as u8 * 5);
        let literals: [u8; N] = std::array::from_fn(|i| 255 - i as u8);
        for dst in 1..=N {
            for src in 0..dst {
                for len in 0..=N - dst {
                    let mut expected = initial;
                    for i in (0..len).step_by(8) {
                        let history = expected;
                        for k in i..len.min(i + 8) {
                            expected[dst + k] = history[src + k].wrapping_add(literals[k]);
                        }
                    }
                    let mut actual = initial;
                    Core::new(&literals, &mut actual, &mut [], &mut [], 0, N)
                        .copy_64_add(output(dst), input(0), output(src), len)
                        .expect("valid literals");
                    assert_eq!(actual, expected, "add {src} to {dst} for {len} bytes");
                }
            }
        }
    }

    #[test]
    fn added_literals_require_three_complete_ranges_before_writing() {
        for (dst, left, right, len) in [
            (14, 0, 0, 3),
            (8, 15, 0, 2),
            (8, 0, 15, 2),
            (usize::MAX, 0, 0, 1),
            (8, usize::MAX, 0, 1),
            (8, 0, usize::MAX, 1),
            (8, 0, 0, usize::MAX),
        ] {
            let mut actual = [1; 16];
            let result = Core::new(&[2; 16], &mut actual, &mut [], &mut [], 0, 16).copy_64_add(
                output(dst),
                input(left),
                output(right),
                len,
            );
            assert!(result.is_err());
            assert_eq!(actual, [1; 16]);
        }
    }

    #[test]
    fn every_run_in_a_small_buffer_matches_eight_byte_copy_semantics() {
        const N: usize = 48;
        let initial: [u8; N] = std::array::from_fn(|i| i as u8);
        for len in 0..=N {
            for dst in 0..=N - len {
                for src in 0..=N - len {
                    let mut expected = initial;
                    for offset in (0..len).step_by(8) {
                        let end = (offset + 8).min(len);
                        expected.copy_within(src + offset..src + end, dst + offset);
                    }
                    let mut actual = initial;
                    Core::new(&[], &mut actual, &mut [], &mut [], 0, N)
                        .repeat_copy_64(output(dst), output(src), len)
                        .expect("bounded match");
                    assert_eq!(actual, expected, "match {src} -> {dst} length {len}");

                    let mut actual = [255; N];
                    let mut expected = actual;
                    expected[dst..dst + len].copy_from_slice(&initial[src..src + len]);
                    Core::new(&initial, &mut actual, &mut [], &mut [], 0, N)
                        .repeat_copy_64(output(dst), input(src), len)
                        .expect("bounded literals");
                    assert_eq!(actual, expected, "literal {src} -> {dst} length {len}");
                }
            }
        }
    }

    #[test]
    fn ordinary_copies_reject_wrapped_ranges() {
        let mut buf = [1, 2, 3, 4];
        let mut core = Core::new(&[], &mut buf, &mut [], &mut [], 0, 4);
        assert!(core.copy_bytes(output(0), output(usize::MAX), 1).is_err());
        assert!(core.copy_bytes(output(usize::MAX), input(0), 1).is_err());
        assert!(core.copy_bytes(scratch(0), tmp(0), 1).is_err());
        assert_eq!(buf, [1, 2, 3, 4]);
    }

    #[test]
    fn out_of_bounds_matches_fail_before_writing() {
        let mut buf = [1, 2, 3, 4];
        let mut core = Core::new(&[], &mut buf, &mut [], &mut [], 0, 4);
        for (src, dst, len) in [(0, 2, 3), (2, 0, 3), (usize::MAX, 2, 1), (0, 1, usize::MAX)] {
            assert!(core.repeat_copy_64(output(dst), output(src), len).is_err());
        }
        assert_eq!(buf, [1, 2, 3, 4]);
    }

    #[test]
    fn bounded_word_loads_keep_edge_padding_but_reject_invalid_starts() {
        let mut buf = [1, 2, 3, 4];
        let mut core = Core::new(&[], &mut buf, &mut [], &mut [], 0, 4);
        assert_eq!(core.get_arr(output(3)).unwrap(), [4, 0, 0, 0]);
        assert_eq!(core.get_arr(output(4)).unwrap(), [0; 8]);
        assert!(core.set_bytes(output(3), &[5, 6]).is_err());
        core.set_bytes(output(3), &[5]).unwrap();
        assert!(
            core.get_arr::<{ PointerDest::OUTPUT }, 8>(output(5))
                .is_err()
        );
        assert!(core.set_bytes(output(usize::MAX), &[1, 2]).is_err());
        assert_eq!(buf, [1, 2, 3, 5]);
    }

    #[test]
    fn byte_accessors_refuse_wrapping_slices() {
        let mut buf = [1, 2, 3, 4];
        let mut core = Core::new(&[], &mut buf, &mut [], &mut [], 0, 4);
        assert!(core.get_slice(output(usize::MAX), 2).is_err());
        assert!(core.set_bytes(output(usize::MAX), &[3]).is_err());
        assert!(core.memset(scratch(0), 1, 1).is_err());
        assert!(core.memset(tmp(3), 1, usize::MAX).is_err());
        assert_eq!(buf, [1, 2, 3, 4]);
    }
}

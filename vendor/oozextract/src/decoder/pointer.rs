use crate::decoder::Core;
use crate::ooz::error::{ErrorBuilder, ErrorContext, Res, ResultBuilder};
use std::fmt::{Display, Formatter};
use std::mem::size_of;
use wide::{u8x16, u64x2};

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
    pub const NULL: u8 = PointerDest::Null as u8;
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
pub fn null() -> Pointer<{ PointerDest::NULL }> {
    Default::default()
}

impl<const DEST: u8> Pointer<DEST> {
    const INTO: PointerDest = PointerDest::from(DEST);

    pub const fn dest(&self) -> PointerDest {
        Self::INTO
    }
    pub const fn is_null(&self) -> bool {
        DEST == PointerDest::Null as u8
    }
    pub fn debug(&self, _: usize) {
        // do nothing (there are no bugs)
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
#[inline]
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
    pub fn get_byte<const DEST: u8>(&self, p: Pointer<DEST>) -> Res<u8> {
        Ok(match p.dest() {
            PointerDest::Null => panic!(),
            PointerDest::Input => self.input.get(p.index),
            PointerDest::Output => self.output.get(p.index),
            PointerDest::Scratch => self.scratch.get(p.index),
            PointerDest::Temp => self.tmp.get(p.index),
        }
        .copied()
        .msg_of(&p)?)
    }
    pub fn get_slice<const DEST: u8>(&mut self, p: Pointer<DEST>, n: usize) -> Res<&[u8]> {
        Ok(match p.dest() {
            PointerDest::Null => panic!(),
            PointerDest::Input => self.input.get(p.index..p.index + n),
            PointerDest::Output => self.output.get(p.index..p.index + n),
            PointerDest::Scratch => self.scratch.get(p.index..p.index + n),
            PointerDest::Temp => self.tmp.get(p.index..p.index + n),
        }
        .message(|_| format!("oob {}..{}", p, p.index + n))?)
    }
    pub fn get_le_bytes<const DEST: u8>(&mut self, p: Pointer<DEST>, n: usize) -> Res<usize> {
        let mut bytes = [0; size_of::<usize>()];
        bytes[..n].copy_from_slice(self.get_slice(p, n)?);
        Ok(usize::from_le_bytes(bytes))
    }
    pub fn get_be_bytes<const DEST: u8>(&mut self, p: Pointer<DEST>, n: usize) -> Res<usize> {
        const B: usize = size_of::<usize>();
        let mut bytes = [0; B];
        bytes[B - n..].copy_from_slice(self.get_slice(p, n)?);
        Ok(usize::from_be_bytes(bytes))
    }
    pub fn get_arr<const DEST: u8, const LEN: usize>(
        &mut self,
        p: Pointer<DEST>,
    ) -> Res<[u8; LEN]> {
        let src = match p.dest() {
            PointerDest::Null => panic!(),
            PointerDest::Input => self.input,
            PointerDest::Output => self.output,
            PointerDest::Scratch => self.scratch,
            PointerDest::Temp => self.tmp,
        };
        let len = LEN.min(src.len() - p.index);
        let slice = &src[p.index..p.index + len];
        if len == LEN {
            Ok(slice.try_into().expect("len == LEN"))
        } else {
            Ok(core::array::from_fn(|i| {
                slice.get(i).copied().unwrap_or_default()
            }))
        }
    }
    pub fn set_arr<const DEST: u8, const LEN: usize>(
        &mut self,
        p: Pointer<DEST>,
        v: [u8; LEN],
    ) -> Res<()> {
        let src = match p.dest() {
            PointerDest::Null => panic!(),
            PointerDest::Input => panic!(),
            PointerDest::Output => &mut self.output,
            PointerDest::Scratch => &mut self.scratch,
            PointerDest::Temp => &mut self.tmp,
        };
        let len = LEN.min(src.len() - p.index);
        src[p.index..p.index + len].copy_from_slice(&v[..len]);
        Ok(())
    }

    pub fn set<const DEST: u8>(&mut self, p: Pointer<DEST>, v: u8) -> Res<()> {
        p.debug(1);
        let dest = match p.dest() {
            PointerDest::Null => None,
            PointerDest::Input => None,
            PointerDest::Output => self.output.get_mut(p.index),
            PointerDest::Scratch => self.scratch.get_mut(p.index),
            PointerDest::Temp => self.tmp.get_mut(p.index),
        }
        .message(|_| format!("Setting byte at {}", p))?;
        *dest = v;
        Ok(())
    }

    pub fn set_bytes<const DEST: u8>(&mut self, p: Pointer<DEST>, v: &[u8]) -> Res<()> {
        p.debug(v.len());
        match p.dest() {
            PointerDest::Null => None,
            PointerDest::Input => None,
            PointerDest::Output => self.output.get_mut(p.index..p.index + v.len()),
            PointerDest::Scratch => self.scratch.get_mut(p.index..p.index + v.len()),
            PointerDest::Temp => self.tmp.get_mut(p.index..p.index + v.len()),
        }
        .message(|_| format!("Writing {} bytes to {}", v.len(), p))?
        .copy_from_slice(v);
        Ok(())
    }

    /// copies 8 bytes at a time from src into dest, including previously copied bytes if ranges overlap
    #[inline(always)]
    pub fn repeat_copy_64<const DEST: u8, const SRC: u8>(
        &mut self,
        dest: Pointer<DEST>,
        src: Pointer<SRC>,
        bytes: usize,
    ) -> Res<()> {
        if dest.dest() != src.dest() {
            return self.copy_bytes(dest, src, bytes);
        }

        dest.debug(bytes);
        let buf: &mut [u8] = match dest.dest() {
            PointerDest::Null | PointerDest::Input => self.raise(format!("{}", dest))?,
            PointerDest::Output => self.output,
            PointerDest::Scratch => self.scratch,
            PointerDest::Temp => self.tmp,
        };
        let (src, dst) = (src.index, dest.index);
        let end = src.max(dst).checked_add(bytes).msg_of(&"copy length")?;
        let buf = buf.get_mut(..end).msg_of(&(src, dst, bytes))?;
        if src + bytes <= dst {
            let (history, tail) = buf.split_at_mut(dst);
            copy_run(tail, &history[src..src + bytes]);
        } else if src >= dst || bytes <= 8 {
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
        if rhs.index.abs_diff(dest.index) < 16 || n <= 8 {
            for i in 0..=(n - 1) / 8 {
                let l: u8x16 =
                    bytemuck::cast(u64x2::splat(u64::from_ne_bytes(self.get_arr(lhs + i * 8)?)));
                let r: u8x16 =
                    bytemuck::cast(u64x2::splat(u64::from_ne_bytes(self.get_arr(rhs + i * 8)?)));
                let sum: u64x2 = bytemuck::cast(l + r);
                self.set_arr(dest + i * 8, sum.as_array_ref()[0].to_ne_bytes())?
            }
        } else {
            for i in 0..=(n - 1) / 16 {
                let l = u8x16::from(self.get_arr(lhs + i * 16)?);
                let r = u8x16::from(self.get_arr(rhs + i * 16)?);
                let sum = l + r;
                self.set_arr(dest + i * 16, *sum.as_array_ref())?
            }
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
        dest.debug(n);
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
        p.debug(n);
        match p.dest() {
            PointerDest::Null => Err(ErrorBuilder::default())?,
            PointerDest::Input => Err(ErrorBuilder::default())?,
            PointerDest::Output => self.output.get_mut(p.index..p.index + n).msg_of(&(p, n))?,
            PointerDest::Scratch => &mut self.scratch[p.index..p.index + n],
            PointerDest::Temp => &mut self.tmp[p.index..p.index + n],
        }
        .fill(v);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}

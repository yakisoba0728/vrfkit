#![forbid(unsafe_code)]

//! Mermaid mode 1 with uncompressed literals, commands and distances.
//! The streams are borrowed from a single preflighted quantum. No entropy
//! tables, expanded offset arrays or temporary output are needed. A miss at
//! any point delegates the entire run to the general decoder.

const HALF: usize = 1 << 17;
const SEGMENT: usize = HALF / 2;
const EXTENDED: usize = 0xc0_0000;

/// Mode 1 never branches on decoded bytes. A slice of zero-sized units
/// checks the same lengths, stream positions and history offsets without
/// allocating an output or mutating the encoded input.
pub(super) fn check(input: &[u8], end: usize, start: usize) -> bool {
    decode(
        input,
        &mut [(); crate::MAX_CHUNK_SIZE as usize][..end],
        start,
    )
    .is_some()
}

trait Destination: Copy + Default {
    const WRITES: bool;
    fn write(dst: &mut [Self], src: &[u8]);
}

impl Destination for u8 {
    const WRITES: bool = true;

    #[inline(always)]
    fn write(dst: &mut [Self], src: &[u8]) {
        dst.copy_from_slice(src);
    }
}

impl Destination for () {
    const WRITES: bool = false;

    fn write(_: &mut [Self], _: &[u8]) {}
}

/// The prefix up to start is this run's dictionary. A quantum contains
/// one or two sub-blocks, each with a fresh pair of command streams.
pub(super) fn quantum(input: &[u8], output: &mut [u8], start: usize) -> Option<()> {
    decode(input, output, start)
}

fn decode<T: Destination>(mut input: &[u8], output: &mut [T], mut start: usize) -> Option<()> {
    while start < output.len() {
        let end = (start + HALF).min(output.len());
        let size = end - start;
        let header = be24(&mut input)?;
        let body = take(&mut input, header & 0x7_ffff)?;
        match header >> 19 {
            0x10 if body.len() == size => T::write(&mut output[start..end], body),
            0x11 if (10..size).contains(&body.len()) => {
                commands(body, &mut output[..end], start)?;
            }
            _ => return None,
        }
        start = end;
    }
    input.is_empty().then_some(())
}

#[inline]
fn take<'a>(src: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
    let (head, rest) = src.split_at_checked(n)?;
    *src = rest;
    Some(head)
}

#[inline]
fn le16(src: &mut &[u8]) -> Option<usize> {
    let (bytes, rest) = src.split_first_chunk()?;
    *src = rest;
    Some(usize::from(u16::from_le_bytes(*bytes)))
}

#[inline]
fn be24(src: &mut &[u8]) -> Option<usize> {
    let (&[a, b, c], rest) = src.split_first_chunk()?;
    *src = rest;
    Some(u32::from_be_bytes([0, a, b, c]) as usize)
}

// Type zero has either a short 12-bit size or a long 18-bit size.
fn plain<'a>(src: &mut &'a [u8], limit: usize) -> Option<&'a [u8]> {
    let size = match src.first()? {
        0x80..=0x8f => {
            let (bytes, rest) = src.split_first_chunk()?;
            *src = rest;
            usize::from(u16::from_be_bytes(*bytes)) & 4095
        }
        0..=3 => be24(src)?,
        _ => return None,
    };
    if size > limit {
        return None;
    }
    take(src, size)
}

fn commands<T: Destination>(mut src: &[u8], out: &mut [T], base: usize) -> Option<()> {
    let size = out.len() - base;
    if base == 0 {
        T::write(&mut out[..8], take(&mut src, 8)?);
    }
    let literals = plain(&mut src, size)?;
    let codes = plain(&mut src, size)?;
    let split = if size > SEGMENT {
        le16(&mut src)?
    } else {
        codes.len()
    };
    let (first, second) = codes.split_at_checked(split)?;
    let count = le16(&mut src)?;
    if count == 0xffff {
        return None;
    }
    let near = take(&mut src, count * 2)?;
    let far = take(&mut src, 3)?;
    let pair = u32::from_le_bytes([far[0], far[1], far[2], 0]) as usize;
    let mut counts = [pair >> 12, pair & 4095];
    for n in &mut counts {
        if *n == 4095 {
            *n = le16(&mut src)?;
        }
    }
    if size <= SEGMENT && counts[1] != 0 {
        return None;
    }
    let left = far_list(&mut src, counts[0], base)?;
    let right = far_list(&mut src, counts[1], base + SEGMENT)?;
    let mut streams = Streams {
        literals,
        near,
        lengths: src,
        distance: 8,
    };
    let middle = (base + SEGMENT).min(out.len());
    streams = streams.segment(&mut out[..middle], base, first, left)?;
    if middle < out.len() {
        streams = streams.segment(out, middle, second, right)?;
    }
    (streams.literals.is_empty() && streams.near.is_empty() && streams.lengths.is_empty())
        .then_some(())
}

// Distances count back from the start of this segment. An extended
// distance cannot fit until the dictionary contains at least 12 MiB.
fn far_list<'a>(src: &mut &'a [u8], count: usize, base: usize) -> Option<&'a [u8]> {
    if base < EXTENDED {
        return take(src, 3 * count);
    }
    let mut rest = *src;
    for _ in 0..count {
        far_offset(&mut rest)?;
    }
    take(src, src.len() - rest.len())
}

#[inline]
fn far_offset(src: &mut &[u8]) -> Option<usize> {
    let (&[a, b, c], tail) = src.split_first_chunk()?;
    *src = tail;
    let back = u32::from_le_bytes([a, b, c, 0]) as usize;
    Some(if back < EXTENDED {
        back
    } else {
        back + (usize::from(take(src, 1)?[0]) << 22)
    })
}

struct Streams<'a> {
    literals: &'a [u8],
    near: &'a [u8],
    lengths: &'a [u8],
    distance: usize,
}

impl Streams<'_> {
    fn segment<T: Destination>(
        mut self,
        out: &mut [T],
        base: usize,
        codes: &[u8],
        mut far: &[u8],
    ) -> Option<Self> {
        // Keep the three values used by every short command local. Sync
        // the stream cursors only for a long command or a segment boundary.
        let mut lit = self.literals;
        let mut near = self.near;
        let mut distance = self.distance;
        let mut pos = base.max(8);
        for &code in codes {
            let cmd = usize::from(code);
            if cmd < 24 {
                self.literals = lit;
                self.near = near;
                self.distance = distance;
                pos = self.long_command(out, pos, cmd, base, &mut far)?;
                lit = self.literals;
                near = self.near;
                distance = self.distance;
                continue;
            }
            let literals = cmd & 7;
            let matched = (cmd >> 3) & 15;
            if cmd < 128 {
                distance = le16(&mut near)?;
            }
            // Fixed-size copies for the interior of a segment. Bytes past
            // a command are overwritten before becoming history. A distance
            // of at least 16 keeps both words of the match in history.
            if T::WRITES && distance >= 16 {
                if let (Some(room), Some(head)) =
                    (out.get_mut(pos..pos + 23), lit.first_chunk::<8>())
                {
                    T::write(&mut room[..8], head);
                    lit = &lit[literals..];
                    pos += literals;
                    let from = pos.checked_sub(distance)?;
                    out.copy_within(from..from + 16, pos);
                    pos += matched;
                    continue;
                }
            }
            Self::literal_run(&mut lit, out, &mut pos, literals)?;
            copy_match(out, pos, distance, matched)?;
            pos += matched;
        }
        let trailing = out.len() - pos;
        T::write(&mut out[pos..], take(&mut lit, trailing)?);
        self.literals = lit;
        self.near = near;
        self.distance = distance;
        far.is_empty().then_some(self)
    }

    #[cold]
    fn long_command<T: Destination>(
        &mut self,
        out: &mut [T],
        mut pos: usize,
        cmd: usize,
        base: usize,
        far: &mut &[u8],
    ) -> Option<usize> {
        let len = match cmd {
            0 => {
                let n = self.extended_length(64)?;
                Self::literal_run(&mut self.literals, out, &mut pos, n)?;
                return Some(pos);
            }
            1 => self.extended_length(91)?,
            2 => self.extended_length(29)?,
            _ => cmd + 5,
        };
        self.distance = if cmd == 1 {
            le16(&mut self.near)?
        } else {
            let from = base.checked_sub(far_offset(far)?)?;
            pos - from
        };
        copy_match(out, pos, self.distance, len)?;
        Some(pos + len)
    }

    fn extended_length(&mut self, bias: usize) -> Option<usize> {
        let n = usize::from(take(&mut self.lengths, 1)?[0]);
        let extra = if n > 251 {
            le16(&mut self.lengths)? * 4
        } else {
            0
        };
        Some(bias + n + extra)
    }

    fn literal_run<T: Destination>(
        lit: &mut &[u8],
        dst: &mut [T],
        pos: &mut usize,
        n: usize,
    ) -> Option<()> {
        let end = *pos + n;
        T::write(dst.get_mut(*pos..end)?, take(lit, n)?);
        *pos = end;
        Some(())
    }
}

fn copy_match<T: Destination>(
    out: &mut [T],
    pos: usize,
    distance: usize,
    len: usize,
) -> Option<()> {
    let from = pos.checked_sub(distance)?;
    let end = pos + len;
    if distance == 0 || end > out.len() {
        return None;
    }
    if !T::WRITES {
        return Some(());
    }
    if distance >= len {
        out.copy_within(from..from + len, pos);
    } else if distance >= 8 {
        // Repeat the initialized period, doubling the available prefix.
        let mut copied = distance;
        out.copy_within(from..pos, pos);
        while copied < len {
            let more = copied.min(len - copied);
            out.copy_within(pos..pos + more, pos + copied);
            copied += more;
        }
    } else {
        // Each eight-byte word snapshots history before its own write.
        // Any byte it samples beyond that history must start at zero.
        out[pos..end].fill(T::default());
        for i in (0..len).step_by(8) {
            out.copy_within(from + i..from + (i + 8).min(len), pos + i);
        }
    }
    Some(())
}

#[cfg(test)]
mod tests;

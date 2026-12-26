//! Shared bounded entropy tables for Mermaid, Kraken and Leviathan.
//! Kraken and Leviathan also use the same packed distances and history.

use crate::decoder::Core;
use crate::decoder::pointer::{self, Pointer, PointerDest};
use crate::ooz::error::{ErrorContext, Res, ResultBuilder};

pub(super) type Input = Pointer<{ PointerDest::INPUT }>;
pub(super) type Output = Pointer<{ PointerDest::OUTPUT }>;
pub(super) type Stream<const DST: u8> = (Pointer<DST>, usize);

pub(super) struct Tables<const DST: u8> {
    src: Input,
    end: Input,
    next: Pointer<DST>,
}

pub(super) struct Packed<const DST: u8> {
    offsets: Stream<DST>,
    extra: Option<Pointer<DST>>,
    scale: i32,
    lengths: Stream<DST>,
}

impl<const DST: u8> ErrorContext for Tables<DST> {}

impl<const DST: u8> Tables<DST> {
    pub(super) fn new(
        core: &mut Core,
        mut src: Input,
        size: usize,
        dst: &mut Output,
        first: bool,
    ) -> Res<Self> {
        let end = src + size;
        if first {
            core.assert_le(8, size)?;
            core.copy_bytes(*dst, src, 8)?;
            *dst += 8;
            src += 8;
        }
        Ok(Self {
            src,
            end,
            next: Pointer::default(),
        })
    }

    pub(super) fn peek(&self, core: &Core) -> Res<u8> {
        self.assert_lt(self.src, self.end)?;
        core.get_byte(self.src)
    }

    pub(super) fn stream(&mut self, core: &mut Core, limit: usize) -> Res<Stream<DST>> {
        let mut out = self.next;
        let mut len = 0;
        // Kraken stores the decoded tables in scratch itself. Leave
        // earlier tables in place when decoding the next entropy block.
        let scratch = if DST == PointerDest::SCRATCH {
            out.index
        } else {
            0
        };
        self.src += core.decode_bytes(
            &mut out,
            self.src,
            self.end,
            &mut len,
            limit,
            true,
            pointer::scratch(scratch),
        )?;
        self.next += len;
        Ok((out, len))
    }

    pub(super) fn offsets(
        &mut self,
        core: &mut Core,
        max_offsets: usize,
        max_lengths: usize,
    ) -> Res<Packed<DST>> {
        let flag = self.peek(core)?;
        let scale = if flag & 0x80 != 0 {
            self.src += 1;
            i32::from(flag) - 127
        } else {
            0
        };
        let offsets = self.stream(core, max_offsets)?;
        let extra = if scale > 1 {
            let (data, len) = self.stream(core, offsets.1)?;
            self.assert_eq(len, offsets.1)?;
            Some(data)
        } else {
            None
        };
        let lengths = self.stream(core, max_lengths)?;
        Ok(Packed {
            offsets,
            extra,
            scale,
            lengths,
        })
    }

    pub(super) fn unpack(self, core: &mut Core, packed: Packed<DST>) -> Res<(Vec<i32>, Vec<i32>)> {
        self.assert_lt(self.src, self.end)?;
        let mut offsets = vec![0; packed.offsets.1];
        let mut lengths = vec![0; packed.lengths.1];
        core.unpack_offsets(
            self.src,
            self.end,
            packed.offsets.0,
            packed.extra,
            packed.scale,
            packed.lengths.0,
            &mut offsets,
            &mut lengths,
        )?;
        Ok((offsets, lengths))
    }
}

impl Tables<{ PointerDest::TEMP }> {
    pub(super) fn position(&self) -> Input {
        self.src
    }

    pub(super) fn take_input(&mut self, size: usize) -> Res<Input> {
        self.assert_le(size, self.end - self.src)?;
        let start = self.src;
        self.src += size;
        Ok(start)
    }

    pub(super) fn read_le(&mut self, core: &mut Core, size: usize) -> Res<usize> {
        core.get_le_bytes(self.take_input(size)?, size)
    }

    pub(super) fn lanes(
        &mut self,
        core: &mut Core,
        streams: &mut [Stream<{ PointerDest::TEMP }>],
        commands: bool,
    ) -> Res<usize> {
        if commands {
            self.assert_eq(self.peek(core)?, 0x83)?;
            self.src += 1;
        }
        let mut total = 0;
        self.assert_le(self.next.index, core.tmp.len())?;
        self.src += core.decode_multi_array(
            self.src,
            self.end,
            self.next,
            pointer::tmp(core.tmp.len()),
            streams,
            &mut total,
            true,
            pointer::scratch(0),
        )?;
        self.next += total;
        Ok(total)
    }
}

// Even when the backing allocation still holds bytes, crossing a
// declared stream boundary would read a neighbor's data.
pub(super) fn take<const DST: u8>(stream: &mut Stream<DST>, count: usize) -> Res<Pointer<DST>> {
    stream.1 = stream.1.checked_sub(count).msg_of(&"stream exhausted")?;
    let start = stream.0;
    stream.0 += count;
    Ok(start)
}

pub(super) fn literals<const DST: u8>(
    core: &mut Core,
    dst: &mut Output,
    stream: &mut Stream<DST>,
    len: usize,
    add: Option<i32>,
) -> Res<()> {
    let src = take(stream, len)?;
    if let Some(offset) = add {
        core.copy_64_add(*dst, src, *dst + offset, len)?;
    } else {
        core.copy_bytes(*dst, src, len)?;
    }
    *dst += len;
    Ok(())
}

// The final selector takes a new distance. Other selectors promote
// one of the three (Kraken) or seven (Leviathan) recent distances.
pub(super) fn select_offset<const N: usize>(
    recent: &mut [i32; N],
    index: usize,
    offsets: &mut std::vec::IntoIter<i32>,
) -> Res<()> {
    const { assert!(N > 0) }
    let offset = if index == N {
        offsets
            .next()
            .filter(|&n| n < 0)
            .msg_of(&"missing or invalid match offset")?
    } else {
        *recent.get(index).msg_of(&"match selector")?
    };
    recent.copy_within(..index.min(N - 1), 1);
    recent[0] = offset;
    Ok(())
}

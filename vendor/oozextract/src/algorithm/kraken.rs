use super::Algorithm;
use super::lz::{Input, Output, Tables, literals, select_offset};
use crate::decoder::Core;
use crate::decoder::pointer::PointerDest;
use crate::ooz::error::{ErrorContext, Res, ResultBuilder};

#[derive(Debug)]
pub(crate) struct Kraken;

impl Algorithm for Kraken {
    fn process(
        &self,
        core: &mut Core,
        mode: usize,
        src: Input,
        src_used: usize,
        dst_start: Output,
        mut dst: Output,
        dst_size: usize,
    ) -> Res<()> {
        core.assert_le(mode, 1)?;
        let end = dst + dst_size;
        let first = dst == dst_start;
        core.assert_le(13, src_used)?;
        let mut tables =
            Tables::<{ PointerDest::SCRATCH }>::new(core, src, src_used, &mut dst, first)?;
        // The excess-bytes flag is unsupported.
        core.assert_eq(tables.peek(core)? & 0x80, 0)?;
        let mut literal = tables.stream(core, dst_size)?;
        let (commands, count) = tables.stream(core, dst_size)?;
        let packed = tables.offsets(core, count, dst_size / 4)?;
        let (offsets, lengths) = tables.unpack(core, packed)?;

        let mut offsets = offsets.into_iter();
        let mut lengths = lengths.into_iter();
        let mut recent = [-8; 3];
        for i in 0..count {
            let command = usize::from(core.get_byte(commands + i)?);
            let mut len = command & 3;
            if len == 3 {
                len = lengths.next().msg_of(&"literal length")? as usize;
            }
            core.assert_le(len, end - dst)?;
            literals(
                core,
                &mut dst,
                &mut literal,
                len,
                (mode == 0).then_some(recent[0]),
            )?;

            select_offset(&mut recent, command >> 6, &mut offsets)?;
            let code = (command >> 2) & 15;
            let len = if code == 15 {
                14 + lengths.next().msg_of(&"match length")? as usize
            } else {
                code + 2
            };
            core.assert_le(len, end - dst)?;
            core.repeat_copy_64(dst, dst + recent[0], len)?;
            dst += len;
        }

        core.assert_eq(offsets.len(), 0)?;
        core.assert_eq(lengths.len(), 0)?;
        let tail = end - dst;
        core.assert_eq(tail, literal.1)?;
        literals(
            core,
            &mut dst,
            &mut literal,
            tail,
            (mode == 0).then_some(recent[0]),
        )
    }
}

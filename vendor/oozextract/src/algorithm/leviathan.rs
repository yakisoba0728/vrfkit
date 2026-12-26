use super::Algorithm;
use super::lz::{Input, Output, Stream, Tables, literals, select_offset, take};
use crate::decoder::Core;
use crate::decoder::pointer::PointerDest;
use crate::ooz::error::{ErrorContext, Res, ResultBuilder};

type Lane = Stream<{ PointerDest::TEMP }>;

#[derive(Debug)]
pub struct Leviathan;

impl Algorithm for Leviathan {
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
        let base = dst;
        let end = dst + dst_size;
        let first = dst == dst_start;
        let lane_count = *[1, 1, 2, 4, 16, 16].get(mode).msg_of(&"literal mode")?;
        core.assert_le(13, src_used)?;
        let mut tables =
            Tables::<{ PointerDest::TEMP }>::new(core, src, src_used, &mut dst, first)?;
        let packed = tables.offsets(core, dst_size / 3, dst_size / 5)?;
        let mut data = [Lane::default(); 16];
        if lane_count == 1 {
            data[0] = tables.stream(core, dst_size)?;
        } else {
            tables.lanes(core, &mut data[..lane_count], false)?;
        }
        let mut commands = [Lane::default(); 8];
        let (count, mask) = if tables.peek(core)? & 0x80 == 0 {
            commands[0] = tables.stream(core, dst_size)?;
            (commands[0].1, 0)
        } else {
            (tables.lanes(core, &mut commands, true)?, 7)
        };
        let (offsets, lengths) = tables.unpack(core, packed)?;
        let mut offsets = offsets.into_iter();
        let mut lengths = lengths.into_iter();
        let mut recent = [-8; 7];

        for _ in 0..count {
            let lane = (dst - base) & mask;
            let command = usize::from(core.get_byte(take(&mut commands[lane], 1)?)?);
            let code = (command >> 3) & 3;
            let len = if code == 3 {
                lengths.next().msg_of(&"literal length")? as usize
            } else {
                code
            };
            core.assert_le(len, end - dst)?;
            if len != 0 {
                let match_zone = (end - dst).saturating_sub(16);
                match mode {
                    2 => core.assert_lt(len, match_zone)?,
                    3 | 5 if code == 3 => core.assert_le(len, match_zone)?,
                    _ => {}
                }
                copy_literals(core, mode, &mut data, base, &mut dst, len, recent[0])?;
            }

            select_offset(&mut recent, command >> 5, &mut offsets)?;
            let code = command & 7;
            let len = if code == 7 {
                let len = lengths.next_back().msg_of(&"match length")? as usize + 6;
                core.assert_le(len + 8, end - dst)?;
                len
            } else {
                code + 2
            };
            let from = dst + recent[0];
            core.assert_le(dst_start, from)?;
            core.assert_le(len, end - dst)?;
            core.repeat_copy_64(dst, from, len)?;
            dst += len;
        }
        core.assert_eq(offsets.len(), 0)?;
        core.assert_eq(lengths.len(), 0)?;
        let tail = end - dst;
        copy_literals(core, mode, &mut data, base, &mut dst, tail, recent[0])?;
        core.assert(data.iter().all(|lane| lane.1 == 0), "leftover literals")?;
        Ok(())
    }
}

/// Each literal mode uses the same schedule for command and final runs.
/// The subtracted modes add history back at the last match distance.
/// Mode 2 takes each run's first byte from a separate stream. Modes 3
/// and 5 select by position, and 4 by the previous byte's high nibble.
fn copy_literals(
    core: &mut Core,
    mode: usize,
    data: &mut [Lane; 16],
    base: Output,
    dst: &mut Output,
    mut len: usize,
    offset: i32,
) -> Res<()> {
    if len == 0 {
        return Ok(());
    }
    if mode <= 2 {
        if mode == 2 {
            literals(core, dst, &mut data[1], 1, Some(offset))?;
            len -= 1;
        }
        return literals(core, dst, &mut data[0], len, (mode != 1).then_some(offset));
    }
    for _ in 0..len {
        let (slot, add) = if mode == 4 {
            (usize::from(core.get_byte(*dst - 1)? >> 4), 0)
        } else {
            let mask = if mode == 3 { 3 } else { 15 };
            ((*dst - base) & mask, core.get_byte(*dst + offset)?)
        };
        let byte = core.get_byte(take(&mut data[slot], 1)?)?;
        core.set(*dst, byte.wrapping_add(add))?;
        *dst += 1;
    }
    Ok(())
}

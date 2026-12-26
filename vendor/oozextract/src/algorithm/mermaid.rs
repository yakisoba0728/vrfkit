use super::lz::{Input, Output, Tables};
use crate::algorithm::Algorithm;
use crate::decoder::Core;
use crate::decoder::pointer::{Pointer, PointerDest, copy_added, copy_match, copy_run};
use crate::ooz::error::{ErrorContext, Res, ResultBuilder};

type Streams = Tables<{ PointerDest::TEMP }>;
type Temp = Pointer<{ PointerDest::TEMP }>;

#[derive(Debug)]
pub struct Mermaid;

impl Algorithm for Mermaid {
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
        core.assert_le(10, src_used)?;
        let offset = dst - dst_start;
        let base = dst;
        let mut streams = Streams::new(core, src, src_used, &mut dst, offset == 0)?;
        let (lit_stream, literals) = streams.stream(core, dst_size)?;
        let (cmd_stream, commands) = streams.stream(core, dst_size)?;
        let split = if dst_size > 0x10000 {
            streams.read_le(core, 2)?
        } else {
            commands
        };
        core.assert_le(split, commands)?;
        let near = read_near(core, &mut streams, dst_size)?;
        let far = read_far(core, &mut streams, offset)?;
        if dst_size <= 0x10000 {
            core.assert_eq(far[1].len(), 0)?;
        }
        let mut table = MermaidLzTable {
            cmd_stream,
            cmd_stream_end: cmd_stream + split,
            lit_stream,
            lit_stream_end: lit_stream + literals,
            length_stream: streams.position(),
            off16_stream: near.into_iter(),
            off32_stream: far,
        };

        // Segment-relative distances count the optional eight-byte seed.
        let mut distance = 8;
        dst = base;
        let end = src + src_used;
        let first = dst_size.min(0x10000);
        for (index, len) in [first, dst_size - first].into_iter().enumerate() {
            if len == 0 {
                break;
            }
            if mode == 0 {
                table.process::<true>(core, dst, len, end, &mut distance, index)?;
            } else {
                table.process::<false>(core, dst, len, end, &mut distance, index)?;
            }
            dst += len;
            table.cmd_stream = table.cmd_stream_end;
            table.cmd_stream_end = cmd_stream + commands;
        }
        core.assert_eq(table.length_stream, end)?;
        core.assert_eq(table.lit_stream, table.lit_stream_end)?;
        core.assert_eq(table.off16_stream.len(), 0)?;
        Ok(())
    }
}

fn read_near(core: &mut Core, streams: &mut Streams, size: usize) -> Res<Vec<u16>> {
    let count = streams.read_le(core, 2)?;
    if count == 0xffff {
        let (hi, n) = streams.stream(core, size / 2)?;
        let (lo, m) = streams.stream(core, size / 2)?;
        core.assert_eq(n, m)?;
        Ok(core
            .get_slice(hi, n)?
            .iter()
            .zip(core.get_slice(lo, m)?)
            .map(|(&hi, &lo)| u16::from_le_bytes([lo, hi]))
            .collect())
    } else {
        let data = streams.take_input(count * 2)?;
        Ok(core
            .get_slice(data, count * 2)?
            .chunks_exact(2)
            .map(|bytes| u16::from_le_bytes([bytes[0], bytes[1]]))
            .collect())
    }
}

// Extended counts precede both lists. Far distances are relative to
// the beginning of their own 64 KiB segment, even after a literal run.
fn read_far(core: &mut Core, streams: &mut Streams, offset: usize) -> Res<[Vec<u32>; 2]> {
    let packed = streams.read_le(core, 3)?;
    let mut counts = [packed >> 12, packed & 0xfff];
    for n in &mut counts {
        if *n == 0xfff {
            *n = streams.read_le(core, 2)?;
        }
    }
    let mut offsets = [Vec::new(), Vec::new()];
    for (i, n) in counts.into_iter().enumerate() {
        let base = offset + i * 0x10000;
        let values = &mut offsets[i];
        values.reserve(n);
        for _ in 0..n {
            let mut distance = streams.read_le(core, 3)?;
            if distance >= 0xc00000 {
                distance += streams.read_le(core, 1)? << 22;
            }
            core.assert_le(distance, base)?;
            values.push(distance as u32);
        }
    }
    Ok(offsets)
}

/// Mermaid/Selkie decompression also happens in two phases, just like in Kraken,
/// but the match copier works differently.
/// Both Mermaid and Selkie use the same on-disk format, only the compressor
/// differs.
#[derive(Default)]
struct MermaidLzTable {
    // Flag stream. Format of flags:
    // Read flagbyte from |cmd_stream|
    // If flagbyte >= 24:
    //   flagbyte & 0x80 == 0 : Read from |off16_stream| into |recent_offs|.
    //                   != 0 : Don't read offset.
    //   flagbyte & 7 = Number of literals to copy first from |lit_stream|.
    //   (flagbyte >> 3) & 0xF = Number of bytes to copy from |recent_offs|.
    //
    //  If flagbyte == 0 :
    //    Read byte L from |length_stream|
    //    If L > 251: L += 4 * Read word from |length_stream|
    //    L += 64
    //    Copy L bytes from |lit_stream|.
    //
    //  If flagbyte == 1 :
    //    Read byte L from |length_stream|
    //    If L > 251: L += 4 * Read word from |length_stream|
    //    L += 91
    //    Copy L bytes from match pointed by next offset from |off16_stream|
    //
    //  If flagbyte == 2 :
    //    Read byte L from |length_stream|
    //    If L > 251: L += 4 * Read word from |length_stream|
    //    L += 29
    //    Copy L bytes from match pointed by next offset from |off32_stream|,
    //    relative to start of block.
    //
    //  If flagbyte > 2:
    //    L = flagbyte + 5
    //    Copy L bytes from match pointed by next offset from |off32_stream|,
    //    relative to start of block.
    cmd_stream: Temp,
    cmd_stream_end: Temp,

    /// Length stream
    length_stream: Input,

    /// Literal stream
    lit_stream: Temp,
    lit_stream_end: Temp,

    /// Near offsets
    off16_stream: std::vec::IntoIter<u16>,

    /// Far offsets for the two 64 KiB segments.
    off32_stream: [Vec<u32>; 2],
}

impl ErrorContext for MermaidLzTable {}

impl MermaidLzTable {
    fn process<const ADD_MODE: bool>(
        &mut self,
        core: &mut Core,
        dst: Output,
        dst_size: usize,
        src_end: Input,
        saved_dist: &mut usize,
        segment: usize,
    ) -> Res<()> {
        let end = dst.index.checked_add(dst_size).msg_of(&"segment length")?;
        let out = core.output.get_mut(..end).msg_of(&"segment end")?;
        let commands = core
            .tmp
            .get(self.cmd_stream.index..self.cmd_stream_end.index)
            .msg_of(&"commands")?;
        let mut lit = core
            .tmp
            .get(self.lit_stream.index..self.lit_stream_end.index)
            .msg_of(&"literals")?;
        let mut lengths = core
            .input
            .get(self.length_stream.index..src_end.index)
            .msg_of(&"lengths")?;
        let mut far = self.off32_stream[segment].iter();
        let mut distance = *saved_dist;
        let base = dst.index;
        let mut pos = if base == 0 { 8 } else { base };
        self.assert_le(pos, end)?;

        // The start of each command is already within a slice. Even the
        // extended form adds at most 4 * 65535 + 255 + 91 bytes.
        // Limit both writes to this command before copying any literals.
        for &cmd in commands {
            let cmd = usize::from(cmd);
            if cmd >= 24 {
                let before = cmd & 7;
                let matched = (cmd >> 3) & 15;
                let chunk = out
                    .get_mut(..pos + before + matched)
                    .msg_of(&"short command")?;
                if before != 0 {
                    write_literals::<ADD_MODE>(chunk, pos, distance, &mut lit, before)?;
                    pos += before;
                }
                if cmd < 128 {
                    distance = near_distance(&mut self.off16_stream)?;
                }
                copy_match(chunk, pos, distance)?;
                pos += matched;
                continue;
            }
            let len = read_length(cmd, &mut lengths)?;
            let chunk = out.get_mut(..pos + len).msg_of(&"long command")?;
            if cmd == 0 {
                write_literals::<ADD_MODE>(chunk, pos, distance, &mut lit, len)?;
            } else {
                distance = if cmd == 1 {
                    near_distance(&mut self.off16_stream)?
                } else {
                    let back = *far.next().msg_of(&"far offset stream empty")?;
                    let src = base.checked_sub(back as usize).msg_of(&"far history")?;
                    self.assert_lt(src, pos)?;
                    self.assert_le(pos - src, i32::MAX as usize)?;
                    pos - src
                };
                copy_match(chunk, pos, distance)?;
            }
            pos += len;
        }
        // The implicit literal run ends exactly at the segment boundary.
        write_literals::<ADD_MODE>(out, pos, distance, &mut lit, end - pos)?;
        self.assert_eq(far.len(), 0)?;
        *saved_dist = distance;
        self.length_stream = src_end - lengths.len();
        self.lit_stream = self.lit_stream_end - lit.len();
        Ok(())
    }
}

fn near_distance(offsets: &mut impl Iterator<Item = u16>) -> Res<usize> {
    Ok(usize::from(
        offsets
            .next()
            .filter(|&v| v != 0)
            .msg_of(&"invalid near offset")?,
    ))
}

#[inline(always)]
fn write_literals<const ADD: bool>(
    out: &mut [u8],
    pos: usize,
    distance: usize,
    literals: &mut &[u8],
    len: usize,
) -> Res<()> {
    let (source, tail) = literals.split_at_checked(len).msg_of(&"literal range")?;
    if ADD && len != 0 {
        let prior = pos.checked_sub(distance).msg_of(&"literal history")?;
        copy_added(out, pos, source, prior)?;
    } else {
        copy_run(&mut out[pos..pos + len], source);
    }
    *literals = tail;
    Ok(())
}

// Commands 0..=2 share one length stream and extension rule.
fn read_length(cmd: usize, cursor: &mut &[u8]) -> Res<usize> {
    let base = match cmd {
        0 => 64,
        1 => 91,
        2 => 29,
        _ => return Ok(cmd + 5),
    };
    let (&size, rest) = cursor.split_first().msg_of(&"missing length")?;
    let mut n = usize::from(size);
    *cursor = rest;
    if n > 251 {
        let (extra, rest) = cursor.split_first_chunk().msg_of(&"missing extension")?;
        n += usize::from(u16::from_le_bytes(*extra)) * 4;
        *cursor = rest;
    }
    Ok(n + base)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoder::pointer;

    fn short_run(cmd: u8, size: usize, near: Option<u16>) -> Res<()> {
        let mut table = MermaidLzTable {
            cmd_stream: pointer::tmp(0),
            cmd_stream_end: pointer::tmp(1),
            off16_stream: near.into_iter().collect::<Vec<_>>().into_iter(),
            length_stream: pointer::input(0),
            lit_stream: pointer::tmp(0),
            lit_stream_end: pointer::tmp(0),
            ..Default::default()
        };
        let mut out = [0; 16];
        let mut commands = [cmd];
        let mut core = Core::new(&[], &mut out, &mut [], &mut commands, 8, size);
        table.process::<false>(
            &mut core,
            pointer::output(8),
            size,
            pointer::input(0),
            &mut 8,
            0,
        )
    }

    #[test]
    fn a_short_match_requires_a_near_offset() {
        assert!(short_run(24, 3, None).is_err());
        assert!(short_run(24, 3, Some(0)).is_err());
        assert!(short_run(24, 3, Some(8)).is_ok());
        assert!(short_run(24, 3, Some(9)).is_err());
        assert!(short_run(0x80 | 24, 3, None).is_ok());
    }

    #[test]
    fn literals_cannot_consume_command_bytes() {
        // Literal stream ends just before the command, even though both
        // streams share a larger temporary buffer.
        assert!(
            short_run(0x80 | 25, 4, None).is_err(),
            "one leading literal"
        );
        assert!(short_run(0x80 | 24, 4, None).is_err(), "one final literal");
    }

    fn one_command<const ADD: bool>(cmd: u8, literals: usize, size: usize) -> (bool, [u8; 32]) {
        let mut out = [0xa5; 32];
        out[..8].copy_from_slice(b"abcdefgh");
        let mut tmp = [1, 2, 3, 4, 5, 6, 7, cmd];
        let mut table = MermaidLzTable {
            cmd_stream: pointer::tmp(7),
            cmd_stream_end: pointer::tmp(8),
            off16_stream: vec![8].into_iter(),
            length_stream: pointer::input(0),
            lit_stream: pointer::tmp(0),
            lit_stream_end: pointer::tmp(literals),
            ..Default::default()
        };
        let mut core = Core::new(&[], &mut out, &mut [], &mut tmp, 8, size);
        let result = table.process::<ADD>(
            &mut core,
            pointer::output(8),
            size,
            pointer::input(0),
            &mut 8,
            0,
        );
        (result.is_ok(), out)
    }

    // Independent eight-byte snapshots. In particular, a distance below
    // eight must not pick up writes within the same word.
    fn paired_commands<const ADD: bool>(near: u16) {
        let mut out: [u8; 80] = std::array::from_fn(|i| (i as u8).wrapping_mul(17));
        let mut want = out;
        let mut tmp = [0xf6; 25];
        tmp[23] = 127; // seven literals, new distance, fifteen matches
        tmp[24] = 255; // seven literals and fifteen matches at that distance
        let mut table = MermaidLzTable {
            cmd_stream: pointer::tmp(23),
            cmd_stream_end: pointer::tmp(24),
            off16_stream: vec![near].into_iter(),
            length_stream: pointer::input(0),
            lit_stream: pointer::tmp(0),
            lit_stream_end: pointer::tmp(23),
            ..Default::default()
        };
        let mut saved = 8;
        let mut core = Core::new(&[], &mut out, &mut [], &mut tmp, 16, 53);
        for (segment, (start, len)) in [(16, 22), (38, 31)].into_iter().enumerate() {
            table
                .process::<ADD>(
                    &mut core,
                    pointer::output(start),
                    len,
                    pointer::input(0),
                    &mut saved,
                    segment,
                )
                .unwrap();
            assert_eq!(saved, usize::from(near));
            table.cmd_stream = table.cmd_stream_end;
            table.cmd_stream_end += 1;
        }
        assert_eq!(table.lit_stream, table.lit_stream_end);
        let mut pos = 16;
        for (length, distance, lit) in [
            (7, 8, true),
            (15, saved, false),
            (7, saved, true),
            (15, saved, false),
            (9, saved, true),
        ] {
            let end = pos + length;
            while pos < end {
                let before = want;
                for _ in 0..8.min(end - pos) {
                    let history = before[pos - distance];
                    want[pos] = if !lit {
                        history
                    } else if ADD {
                        history.wrapping_add(0xf6)
                    } else {
                        0xf6
                    };
                    pos += 1;
                }
            }
        }
        assert_eq!(out, want, "distance {near}, add {ADD}");
    }

    #[test]
    fn the_next_segment_reuses_the_last_short_distance_and_literal_cursor() {
        for distance in 1..=23 {
            paired_commands::<true>(distance);
            paired_commands::<false>(distance);
        }
    }

    #[test]
    fn a_short_command_cannot_overwrite_the_following_segment() {
        for cmd in 24..=255 {
            let literals = usize::from(cmd & 7);
            let len = literals + usize::from(cmd >> 3 & 15);
            for size in 0..=len {
                for (ok, out) in [
                    one_command::<false>(cmd, literals, size),
                    one_command::<true>(cmd, literals, size),
                ] {
                    assert_eq!(ok, size == len, "command {cmd} with {size} available");
                    assert!(
                        out[8 + size..].iter().all(|&b| b == 0xa5),
                        "command {cmd}, size {size}"
                    );
                }
            }
        }
    }

    #[test]
    fn all_short_commands_emit_their_literals_then_the_matching_history() {
        for cmd in 24..=255 {
            let literals = usize::from(cmd & 7);
            let len = literals + usize::from(cmd >> 3 & 15);
            for (add, (ok, out)) in [
                (false, one_command::<false>(cmd, literals, len)),
                (true, one_command::<true>(cmd, literals, len)),
            ] {
                assert!(ok);
                let mut want = b"abcdefgh".to_vec();
                for i in 0..literals {
                    let history = if add { want[i] } else { 0 };
                    want.push(history.wrapping_add(i as u8 + 1));
                }
                for i in literals..len {
                    want.push(want[i]);
                }
                assert_eq!(&out[..8 + len], &want, "command {cmd}, add {add}");
            }
        }
    }

    #[test]
    fn a_short_command_checks_the_literal_window_before_copying() {
        for cmd in 24..=255 {
            let literals = usize::from(cmd & 7);
            let len = literals + usize::from(cmd >> 3 & 15);
            for avail in 0..literals {
                for (ok, out) in [
                    one_command::<false>(cmd, avail, len),
                    one_command::<true>(cmd, avail, len),
                ] {
                    assert!(!ok);
                    assert_eq!(&out[8..], &[0xa5; 24], "command {cmd}, literals {avail}");
                }
            }
        }
    }

    #[test]
    fn commands_share_the_length_stream_and_respect_its_end() {
        for (cmd, base) in [(0, 64), (1, 91), (2, 29)] {
            for (len, extra) in [(251, 251), (252, 252 + 4 * 257)] {
                let size = base + extra;
                let input = [len, 1, 1];
                let used = if len == 251 { 1 } else { 3 };
                let mut temp = vec![7; size];
                temp.push(cmd);
                let mut out = vec![3; size + 8];
                out[8..].fill(0);
                let mut table = MermaidLzTable {
                    cmd_stream: pointer::tmp(size),
                    cmd_stream_end: pointer::tmp(size + 1),
                    length_stream: pointer::input(0),
                    lit_stream: pointer::tmp(0),
                    lit_stream_end: pointer::tmp(if cmd == 0 { size } else { 0 }),
                    off16_stream: vec![8].into_iter(),
                    off32_stream: [if cmd == 2 { vec![8] } else { vec![] }, vec![]],
                    ..Default::default()
                };
                let mut core = Core::new(&input, &mut out, &mut [], &mut temp, 8, size);
                let mut process = |end| {
                    table.process::<false>(
                        &mut core,
                        pointer::output(8),
                        size,
                        pointer::input(end),
                        &mut 8,
                        0,
                    )
                };
                assert!(process(used - 1).is_err());
                process(used).unwrap();
                assert_eq!(table.length_stream, pointer::input(used));
                let expected = if cmd == 0 { 7 } else { 3 };
                assert!(out[8..].iter().all(|&b| b == expected));
            }
        }
    }

    fn raw(bytes: &mut Vec<u8>, values: &[u8]) {
        bytes.extend([0, 0, values.len() as u8]);
        bytes.extend(values);
    }

    fn tables(literals: &[u8], near: &[u8], far: &[u8]) -> Vec<u8> {
        let mut bytes = b"abcdefgh".to_vec();
        raw(&mut bytes, literals);
        raw(&mut bytes, &[1]);
        bytes.extend(near);
        bytes.extend(far);
        bytes.push(21); // repeat 91 + 21 = 112 bytes
        bytes
    }

    fn decode(mode: u8, bytes: &[u8], size: usize) -> Res<Vec<u8>> {
        let mut input = vec![0x80 | mode << 3, 0, bytes.len() as u8];
        input.extend(bytes);
        let mut output = vec![0xff; size];
        let (mut temp, mut scratch) = ([0; 512], [0; 512]);
        let mut core = Core::new(&input, &mut output, &mut scratch, &mut temp, 0, size);
        let used = core.decode_quantum(Mermaid)?;
        assert_eq!(used, input.len());
        Ok(output)
    }

    const NEAR: &[u8] = &[1, 0, 8, 0];
    const FAR: &[u8] = &[0; 3];

    #[test]
    fn near_offsets_support_raw_and_split_byte_tables() {
        for (mode, literals) in [(0, &[0; 8]), (1, b"abcdefgh")] {
            for near in [NEAR, &[255, 255, 0, 0, 1, 0, 0, 0, 1, 8]] {
                let bytes = tables(literals, near, FAR);
                assert_eq!(decode(mode, &bytes, 128).unwrap(), b"abcdefgh".repeat(16));
            }
        }
    }

    #[test]
    fn near_offsets_must_point_back() {
        let bytes = tables(&[0; 8], &[1, 0, 0, 0], FAR);
        assert!(decode(1, &bytes, 128).is_err());
    }

    #[test]
    fn a_sub_block_cannot_leave_unclaimed_literals() {
        let bytes = tables(&[0; 9], NEAR, FAR);
        assert!(decode(1, &bytes, 128).is_err());
    }

    #[test]
    fn extra_near_and_far_offsets_are_rejected() {
        for (near, far) in [
            (&[2, 0, 8, 0, 8, 0][..], FAR),
            (NEAR, &[0, 16, 0, 0, 0, 0]),
            (NEAR, &[1, 0, 0, 0, 0, 0]),
        ] {
            assert!(decode(1, &tables(&[0; 8], near, far), 128).is_err());
        }
    }

    #[test]
    fn only_two_mermaid_modes_are_defined() {
        let bytes = tables(&[0; 8], NEAR, FAR);
        for mode in 2..=15 {
            assert!(decode(mode, &bytes, 128).is_err());
        }
    }

    #[test]
    fn every_truncated_table_is_a_decode_error() {
        for near in [NEAR, &[255, 255, 0, 0, 1, 0, 0, 0, 1, 8]] {
            let bytes = tables(&[0; 8], near, FAR);
            for cut in 0..bytes.len() {
                assert!(decode(1, &bytes[..cut], 128).is_err(), "cut {cut}");
            }
        }
    }

    #[test]
    fn invalid_far_distances_and_truncated_count_extensions_return_errors() {
        for far in [
            &[0, 16, 0, 1, 0, 0][..],
            &[0, 16, 0],
            &[0, 240, 255],
            &[255, 15, 0],
        ] {
            assert!(decode(1, &tables(&[0; 8], NEAR, far), 128).is_err());
        }
    }

    #[test]
    fn far_count_and_distance_extensions_stay_inside_their_window() {
        // Both extended counts appear before either offset array. The
        // first distance has a fourth byte, the second only three.
        let bytes = [255, 255, 255, 1, 0, 1, 0, 0, 0, 192, 1, 8, 0, 0];
        for n in 0..=bytes.len() {
            let mut core = Core::new(&bytes, &mut [], &mut [], &mut [], 0, 0);
            let mut streams = Streams::new(
                &mut core,
                pointer::input(0),
                n,
                &mut pointer::output(0),
                false,
            )
            .unwrap();
            let far = read_far(&mut core, &mut streams, 0x0100_0000);
            if n == bytes.len() {
                assert_eq!(far.unwrap(), [vec![0x0100_0000], vec![8]]);
                assert_eq!(streams.position(), pointer::input(n));
            } else {
                assert!(far.is_err(), "cut {n}");
            }
        }
    }

    #[test]
    fn both_64k_segments_share_history_and_advance_the_length_stream() {
        let mut bytes = b"abcdefgh".to_vec();
        raw(&mut bytes, &[]);
        raw(&mut bytes, &[1, 2]);
        bytes.extend([1, 0]); // one command per segment
        bytes.extend(NEAR);
        bytes.extend([1, 0, 0, 8, 0, 0]); // one far match in the second segment
        bytes.extend([253, 0xa8, 0x3f, 99]);
        let size = 65_536 + 128;
        for mode in [0, 1] {
            assert_eq!(
                decode(mode, &bytes, size).unwrap(),
                b"abcdefgh".repeat(size / 8)
            );
        }
        bytes[16] = 3;
        assert!(decode(1, &bytes, size).is_err());
    }
}

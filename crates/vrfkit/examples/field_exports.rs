//! Main-stream field export chronology as versioned numeric TSV.
//!
//! The final manifest cannot tell which command first supplied a function.
//! Join path_name_index, handle and checksum to it only after checking the
//! final summary. A command can carry a path, a field, both or neither.
//! Output is provisional until successful completion. Keep traces private.

#![forbid(unsafe_code)]

use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};

use vrf_container::{ChunkType, read_chunk_header, read_preamble, read_replay_data_into};
use vrf_frame::walk_frames_with_exports;
use vrf_schema::NetGuidCache;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Default)]
struct Timeline {
    frames: u64,
    packets: u64,
    commands: u64,
    fields: u64,
    cache: NetGuidCache,
}

impl Timeline {
    fn chunk(&mut self, data: &[u8], flags: u32, out: &mut impl Write) -> Result<()> {
        // A command can arrive on a frame with no packets. Wait for the
        // frame walk before printing exclusive packet ends. A timestamp
        // alone need not identify a frame.
        let mut ends = Vec::new();
        let mut commands = Vec::new();
        let walk = walk_frames_with_exports(
            data,
            flags,
            &mut self.cache,
            |e| {
                let cmd = e.command;
                commands.push((
                    e.frame_index,
                    e.time_ms,
                    e.first_packet_index,
                    cmd.command_index,
                    cmd.group.path_name_index,
                    cmd.declared_slots,
                    cmd.group.len(),
                    cmd.field.map(|f| (f.handle, f.compatible_checksum)),
                ));
            },
            |p, _| {
                let index = p.frame.frame_index as usize;
                if index >= ends.len() {
                    ends.resize(index + 1, 0);
                }
                ends[index] = p.packet.packet_index + 1;
            },
        )?;
        if walk.non_finite_times != 0 {
            return Err("frame with non-finite time".into());
        }
        for (frame, ms, first, ordinal, path, declared, slots, field) in commands {
            let end = ends.get(frame as usize).copied().unwrap_or(0).max(first);
            write!(
                out,
                "D\t{}\t{ms}\t{}\t{}\t{ordinal}\t{path}\t",
                self.frames + u64::from(frame),
                self.packets + u64::from(first),
                self.packets + u64::from(end),
            )?;
            if let Some(count) = declared {
                write!(out, "{count}")?;
            }
            write!(out, "\t{slots}\t")?;
            if let Some((handle, checksum)) = field {
                writeln!(out, "{handle}\t{checksum}")?;
                self.fields += 1;
            } else {
                writeln!(out, "\t")?;
            }
            self.commands += 1;
        }
        self.packets += u64::from(walk.packets);
        self.frames += u64::from(walk.frames);
        Ok(())
    }
}

fn trace(mut input: impl Read + Seek, out: &mut impl Write) -> Result<()> {
    let len = input.seek(SeekFrom::End(0))?;
    let preamble = read_preamble(&mut input)?;
    let mut position = preamble.remaining_offset as u64;
    let mut timeline = Timeline::default();
    let mut plain = Vec::new();
    let mut trailing = 0_u64;
    let mut unknown = 0_u64;
    writeln!(out, "vrfkit-field-exports\t1")?;
    // Seeking alone can succeed past EOF. Check each extent first, even for
    // chunks that cannot contribute field declarations to the main stream.
    while let Some((kind, size)) = read_chunk_header(&mut input, len.saturating_sub(position))? {
        position += 8 + size as u64;
        if kind == ChunkType::ReplayData {
            trailing += read_replay_data_into(
                &mut input,
                size,
                preamble.info.compressed,
                preamble.info.encrypted,
                &mut plain,
            )? as u64;
            timeline.chunk(&plain, preamble.header.flags, out)?;
        } else {
            unknown += u64::from(matches!(kind, ChunkType::Unknown(_)));
            if size != 0 {
                input.seek(SeekFrom::Start(position))?;
            }
        }
    }
    if input.seek(SeekFrom::End(0))? != len {
        return Err("replay length changed while tracing".into());
    }
    let cache = &timeline.cache;
    writeln!(
        out,
        "S\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{trailing}\t{unknown}",
        timeline.frames,
        timeline.packets,
        timeline.commands,
        timeline.fields,
        cache.group_count(),
        cache.dropped_field_exports(),
        cache.replaced_export_groups(),
        cache.renamed_field_exports(),
    )?;
    out.flush()?;
    if trailing != 0
        || unknown != 0
        || cache.dropped_field_exports() != 0
        || cache.replaced_export_groups() != 0
        || cache.renamed_field_exports() != 0
    {
        return Err("check the trailing bytes, chunk and schema counters".into());
    }
    Ok(())
}

fn main() -> Result<()> {
    const USAGE: &str = "usage: field_exports <file.vrf>";
    let mut args = std::env::args_os().skip(1);
    let path = args.next().ok_or(USAGE)?;
    if args.next().is_some() {
        return Err(USAGE.into());
    }
    let input = BufReader::new(std::fs::File::open(path)?);
    trace(input, &mut BufWriter::new(io::stdout().lock()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use vrf_testkit::{BitWrite, BitWriter, Info, chunk, header_payload, pack, replay_info};

    fn frame(declare: bool, handle: Option<u32>, packets: u32) -> Vec<u8> {
        let mut w = BitWriter::new();
        w.i32(0).f32(1.25).int_packed(1).int_packed(17);
        if declare {
            w.int_packed(1)
                .fstring("/Script/Example.Test_ClassNetCache")
                .int_packed(5);
        } else {
            w.int_packed(0);
        }
        if let Some(h) = handle {
            w.u8(1).int_packed(h).u32(9876).u8(0).fstring("Call").i32(0);
        } else {
            w.u8(0);
        }
        w.int_packed(0)
            .int_packed(0)
            .bits(0, 64)
            .int_packed(0)
            .bits(0, 64);
        for _ in 0..packets {
            w.int_packed(0).i32(1).u8(3);
        }
        w.int_packed(0).i32(0);
        pack(&w)
    }

    fn replay(handle: u32) -> Vec<u8> {
        let mut bytes = replay_info(&Info::default());
        bytes.extend(chunk(0, &header_payload()));
        for data in [
            frame(true, Some(1), 3),
            [
                frame(false, None, 0),
                frame(false, Some(handle), 1),
                frame(false, None, 0),
            ]
            .concat(),
        ] {
            let n = data.len() as i32;
            let mut payload = vec![0; 8];
            payload.extend(n.to_le_bytes());
            payload.extend(n.to_le_bytes());
            payload.extend(data);
            bytes.extend(chunk(1, &payload));
        }
        bytes
    }

    #[test]
    fn absolute_indices_across_chunks_preserve_empty_fields_and_frames() {
        let mut out = Vec::new();
        trace(Cursor::new(replay(0)), &mut out).unwrap();
        assert_eq!(
            String::from_utf8(out).unwrap(),
            concat!(
                "vrfkit-field-exports\t1\n",
                "D\t0\t1250\t0\t3\t0\t17\t5\t5\t1\t9876\n",
                "D\t1\t1250\t3\t3\t0\t17\t\t5\t\t\n",
                "D\t2\t1250\t3\t4\t0\t17\t\t5\t0\t9876\n",
                "D\t3\t1250\t4\t4\t0\t17\t\t5\t\t\n",
                "S\t4\t4\t4\t2\t1\t0\t0\t0\t0\t0\n",
            )
        );
    }

    #[test]
    fn provisional_trace_does_not_hide_truncation_or_an_invalid_handle() {
        let mut out = Vec::new();
        let mut data = replay(0);
        data.pop();
        assert!(trace(Cursor::new(data), &mut out).is_err());
        assert!(!out.windows(3).any(|w| w == b"\nS\t"));
        out.clear();
        assert!(trace(Cursor::new(replay(5)), &mut out).is_err());
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("\t5\t5\t9876\n"));
        assert!(text.ends_with("S\t4\t4\t4\t2\t1\t1\t0\t0\t0\t0\n"));
    }

    #[test]
    fn skipped_unknown_trailing_and_truncated_chunks() {
        let mut out = Vec::new();
        let mut data = replay(0);
        data.extend(chunk(3, &[]));
        data.extend(chunk(9, &[1, 2, 3]));
        data.extend(chunk(1, &[0u8; 17]));
        assert!(trace(Cursor::new(data), &mut out).is_err());
        assert!(
            String::from_utf8(out)
                .unwrap()
                .ends_with("S\t4\t4\t4\t2\t1\t0\t0\t0\t1\t1\n")
        );

        let mut out = Vec::new();
        let mut data = replay(0);
        data.extend(chunk(2, &[1, 2, 3, 4]));
        data.pop();
        assert!(trace(Cursor::new(data), &mut out).is_err());
        assert!(!out.windows(3).any(|w| w == b"\nS\t"));
    }
}

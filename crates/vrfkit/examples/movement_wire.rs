//! Send main-stream moves to tools/extract_movement_inputs.py over a private
//! binary pipe. The receiving side checks all ordinary movement columns and
//! the terminal counters before publishing anything. See docs/MOVEMENT_INPUTS.md.

#![forbid(unsafe_code)]

use std::io::{self, BufWriter, Write};

use vrfkit::{
    MovementProvenance, MovementRecord, MovementWire, ReadOptions, ReplayEvent, ReplayReader,
};

const WIDTH: usize = 116;
const COUNTERS: [&str; 13] = [
    "movement_rpc_errors",
    "movement_component_streams",
    "movement_component_complete",
    "movement_component_errors",
    "movement_component_empty",
    "movement_component_envelopes",
    "movement_component_payload_bytes",
    "movement_component_unused_bits",
    "movement_component_input_headers",
    "movement_component_discrepancy_headers",
    "movement_skipped_properties",
    "movement_skipped_property_bits",
    "movement_fast_forward_flags",
];

fn invalid(reason: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}

// A fixed-size row makes the length check independent of anything inside
// the row. Preserve zero-valued references separately from absent ones.
fn encode(m: &MovementRecord, w: &MovementWire, p: &MovementProvenance) -> io::Result<[u8; WIDTH]> {
    let s = p.source.ok_or_else(|| invalid("no movement source"))?;
    if m.packet_id != s.completion_packet_id || s.initial_packet_id > m.packet_id {
        return Err(invalid("movement packet mismatch"));
    }
    if m.move_type != u8::from(w.variant1_flag.is_some()) || w.rotation_input >> 48 != 0 {
        return Err(invalid("inconsistent movement wire fields"));
    }
    let mut row = [0; WIDTH];
    let mut out = &mut row[..];
    for n in [m.time_ms, m.packet_id, m.character_net_guid, m.timestamp] {
        out.write_all(&n.to_le_bytes())?;
    }
    for f in [
        m.pos_x, m.pos_y, m.pos_z, m.yaw, m.pitch, m.vel_x, m.vel_y, m.vel_z,
    ] {
        if !f.is_finite() {
            return Err(invalid("non-finite movement"));
        }
        out.write_all(&f.to_le_bytes())?;
    }
    let flags = u8::from(w.flag48)
        | u8::from(w.variant1_flag.unwrap_or(false)) << 1
        | u8::from(w.optional_byte.is_some()) << 2
        | u8::from(s.object_net_guid.is_some()) << 3;
    out.write_all(&[
        m.movement_state,
        m.move_type,
        w.rotation_yaw_multiplier,
        w.unused_byte,
        w.optional_byte.unwrap_or(0),
        flags,
    ])?;
    out.write_all(&w.rotation_input_bytes())?;
    for n in [
        s.initial_packet_id,
        s.channel_index,
        s.actor_net_guid,
        s.object_net_guid.unwrap_or(0),
    ] {
        out.write_all(&n.to_le_bytes())?;
    }
    out.write_all(&s.bunch_index.to_le_bytes())?;
    for n in [
        s.block_index,
        s.rpc_index,
        s.rpc_handle,
        p.array_ordinal,
        p.update_ordinal,
        p.update_index,
        p.component_ordinal,
        p.move_index,
    ] {
        out.write_all(&n.to_le_bytes())?;
    }
    debug_assert!(out.is_empty());
    Ok(row)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args_os().skip(1);
    let path = args.next().ok_or("usage: movement_wire <file.vrf>")?;
    if args.next().is_some() {
        return Err("usage: movement_wire <file.vrf>".into());
    }
    let mut out = BufWriter::with_capacity(256 * 1024, io::stdout().lock());
    let options = ReadOptions::default().with_movement_wire(true);
    let summary = ReplayReader.read_path_with_options(path, options, |event| {
        match event {
            ReplayEvent::Metadata(meta) => {
                let branch = meta.header.replay_version.branch.as_bytes();
                let len = u16::try_from(branch.len()).map_err(|_| invalid("branch too long"))?;
                out.write_all(b"VRFMOV02")?;
                out.write_all(&len.to_le_bytes())?;
                out.write_all(branch)?;
            }
            ReplayEvent::Records(rows) => {
                let wire = rows
                    .movement_wire
                    .ok_or_else(|| invalid("missing wire values"))?;
                if wire.len() != rows.movement.len() || wire.len() != rows.movement_provenance.len()
                {
                    return Err(invalid("movement companion length mismatch"));
                }
                for ((m, w), p) in rows.movement.iter().zip(wire).zip(rows.movement_provenance) {
                    out.write_all(&encode(m, w, p)?)?;
                }
            }
            _ => {}
        }
        Ok::<(), io::Error>(())
    })?;
    out.write_all(b"VRFEND02")?;
    out.write_all(&summary.movement_rows.to_le_bytes())?;
    out.write_all(&summary.network.lost_content_blocks().to_le_bytes())?;
    for name in COUNTERS {
        let value = summary
            .decode_counters
            .get(name)
            .ok_or("missing movement counter")?;
        out.write_all(&value.to_le_bytes())?;
    }
    out.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use vrfkit::MovementSource;

    fn sample() -> (MovementRecord, MovementWire, MovementProvenance) {
        let m = MovementRecord {
            time_ms: 1,
            packet_id: 9,
            character_net_guid: 2,
            timestamp: 3,
            pos_x: 1.,
            pos_y: -2.,
            pos_z: 3.,
            yaw: 45.,
            pitch: 10.,
            vel_x: 0.,
            vel_y: -0.,
            vel_z: -12.,
            movement_state: 6,
            move_type: 1,
        };
        let w = MovementWire {
            rotation_yaw_multiplier: 16,
            unused_byte: 3,
            rotation_input: 0x1234_5678_abcd,
            optional_byte: Some(0),
            flag48: true,
            variant1_flag: Some(true),
        };
        let p = MovementProvenance {
            source: Some(MovementSource {
                initial_packet_id: 5,
                completion_packet_id: 9,
                channel_index: 6,
                actor_net_guid: 8,
                object_net_guid: Some(0),
                bunch_index: (1 << 48) + 12,
                block_index: 13,
                rpc_index: 14,
                rpc_handle: 15,
            }),
            array_ordinal: 16,
            update_ordinal: 17,
            update_index: 18,
            component_ordinal: 19,
            move_index: 20,
        };
        (m, w, p)
    }

    #[test]
    fn wire_pipe_has_unaligned_little_endian_rows_and_distinct_nulls() {
        let (mut m, mut w, mut p) = sample();
        let row = encode(&m, &w, &p).unwrap();
        let mut expected = Vec::new();
        for n in [1_u32, 9, 2, 3] {
            expected.extend(n.to_le_bytes());
        }
        for f in [1_f32, -2., 3., 45., 10., 0., -0., -12.] {
            expected.extend(f.to_le_bytes());
        }
        expected.extend([6, 1, 16, 3, 0, 15, 205, 171, 120, 86, 52, 18]);
        for n in [5_u32, 6, 8, 0, 12, 65_536, 13, 14, 15, 16, 17, 18, 19, 20] {
            expected.extend(n.to_le_bytes());
        }
        assert_eq!(row.as_slice(), expected);
        p.source.as_mut().unwrap().object_net_guid = None;
        w.optional_byte = None;
        assert_eq!(encode(&m, &w, &p).unwrap()[53], 3);
        w.optional_byte = Some(171);
        w.variant1_flag = None;
        m.move_type = 0;
        assert_eq!(&encode(&m, &w, &p).unwrap()[52..54], &[171, 5]);
    }

    #[test]
    fn reject_lossy_wire_or_impossible_source() {
        let (m, w, p) = sample();
        for bad in [
            MovementRecord { packet_id: 10, ..m },
            MovementRecord {
                pitch: f32::NAN,
                ..m
            },
            MovementRecord { move_type: 0, ..m },
            MovementRecord { move_type: 2, ..m },
        ] {
            assert!(encode(&bad, &w, &p).is_err());
        }
        let wide = MovementWire {
            rotation_input: 1 << 48,
            ..w
        };
        assert!(encode(&m, &wide, &p).is_err());
        let mut later = p.source.unwrap();
        later.initial_packet_id = 10;
        for source in [None, Some(later)] {
            assert!(encode(&m, &w, &MovementProvenance { source, ..p }).is_err());
        }
    }
}

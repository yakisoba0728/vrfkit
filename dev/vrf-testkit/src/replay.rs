//! Synthetic DemoFrames, ReplayData and Checkpoint payloads, and actor packets.

use super::*;

/// A complete continuous-effect stop RPC, including the leading flag and
/// terminal zero. The order and FName form are independent test inputs so
/// callers can exercise layout mismatches as well as the observed builds.
pub fn effect_stop(first: bool, indexed: bool, code: Option<u64>, clock: Option<f32>) -> BitWriter {
    let mut bits = vec![false];
    for i in 0..2 {
        bits.int_packed(i + 1);
        if i == u32::from(first) {
            bits.int_packed(64).bits(123, 64);
        } else if indexed {
            bits.int_packed(9).bit(true).int_packed(0);
        } else {
            bits.int_packed(297)
                .bit(false)
                .fstring("DedicatedServerWorldSourceID")
                .i32(0);
        }
    }
    bits.int_packed(3).int_packed(1).bit(false);
    bits.int_packed(4).int_packed(1).bit(true);
    if let Some(code) = code {
        bits.int_packed(6).int_packed(2).bits(code, 2);
    }
    if let Some(clock) = clock {
        bits.int_packed(7).int_packed(32).f32(clock);
    }
    bits.int_packed(0);
    bits
}

/// A synthetic melee trace along X, with an independently selectable set
/// of presence flags. Angular components and positions are integral.
pub fn melee_hit(flags: u8, bone: Option<&str>) -> BitWriter {
    let mut bits = BitWriter::new();
    let start = flags & 2 != 0;
    let x = if start { 300 } else { 360 };
    let point = |bits: &mut BitWriter, x| {
        bits.serialized_int(74, 128)
            .bits(x, 10)
            .bits(1017, 10)
            .bits(9, 10);
    };
    bits.u8(flags).f32(if start { 0.0 } else { 0.5 });
    point(&mut bits, x);
    bits.u16(1).u16(32768).u16(32768);
    if flags & 4 == 0 {
        point(&mut bits, x + 30);
    }
    if flags & 8 == 0 {
        bits.u16(32768).u16(65535).u16(32768);
    }
    point(&mut bits, 300);
    point(&mut bits, 420);
    if flags & 64 == 0 {
        bits.f32(2.25);
    }
    if flags & 16 == 0 {
        bits.i32(3);
    }
    bits.int_packed(301)
        .int_packed(500)
        .int_packed(0)
        .i32(-1)
        .int_packed(502);
    if let Some(name) = bone {
        bits.bit(false).fstring(name).i32(0);
    } else {
        bits.bit(true).int_packed(0);
    }
    bits.u8(2);
    bits
}

/// A complete melee RPC containing one result and an optional backstab flag.
pub fn melee_rpc(hit: &[bool], backstab: Option<bool>) -> BitWriter {
    let mut rpc = vec![false];
    rpc.int_packed(1)
        .int_packed(hit.len() as u32)
        .extend_bits(hit);
    if let Some(flag) = backstab {
        rpc.int_packed(2).int_packed(1).bit(flag);
    }
    rpc.int_packed(0);
    rpc
}

/// One DemoFrame under `header_payload`'s flags: no exports or streaming
/// levels, the ExternalData blobs `(numBits, netGuid)` -- each followed by
/// `ceil(numBits / 8)` payload bytes -- a GameSpecificFrameData block of
/// `game_bytes`, then `packets`.
pub fn frame(
    time_seconds: f32,
    external: &[(u32, u32)],
    game_bytes: usize,
    packets: &[&[u8]],
) -> Vec<u8> {
    frame_with_exports(time_seconds, &[], external, game_bytes, packets)
}

/// [`frame`] whose net-field export section holds `commands`, each built by
/// [`declare_export_group`] or [`export_field`].
pub fn frame_with_exports(
    time_seconds: f32,
    commands: &[Vec<u8>],
    external: &[(u32, u32)],
    game_bytes: usize,
    packets: &[&[u8]],
) -> Vec<u8> {
    build_frame(time_seconds, commands, None, external, game_bytes, packets)
}

/// [`frame_with_exports`] with one static actor path and no auxiliary data.
/// The GUID entry and the field commands arrive before any actor packet.
pub fn actor_frame(
    time_seconds: f32,
    commands: &[Vec<u8>],
    actor: u32,
    path: &str,
    packets: &[&[u8]],
) -> Vec<u8> {
    build_frame(time_seconds, commands, Some((actor, path)), &[], 0, packets)
}

fn build_frame(
    time_seconds: f32,
    commands: &[Vec<u8>],
    actor: Option<(u32, &str)>,
    external: &[(u32, u32)],
    game_bytes: usize,
    packets: &[&[u8]],
) -> Vec<u8> {
    let mut buf = Vec::new();
    add_i32(&mut buf, 0); // currentLevelIndex
    add_f32(&mut buf, time_seconds);
    add_int_packed(&mut buf, commands.len() as u32);
    buf.extend(commands.concat());
    add_int_packed(&mut buf, u32::from(actor.is_some()));
    if let Some((guid, path)) = actor {
        let mut entry = Vec::new();
        add_int_packed(&mut entry, guid);
        entry.push(1); // path follows
        add_int_packed(&mut entry, 0); // no outer
        add_fstring(&mut entry, path);
        add_i32(&mut buf, entry.len() as i32);
        buf.extend(entry);
    }
    add_int_packed(&mut buf, 0); // no streaming levels
    add_u64(&mut buf, 0); // externalOffset
    for &(num_bits, net_guid) in external {
        add_int_packed(&mut buf, num_bits);
        add_int_packed(&mut buf, net_guid);
        buf.extend(std::iter::repeat_n(0xA5, num_bits.div_ceil(8) as usize));
    }
    add_int_packed(&mut buf, 0); // ExternalData terminator
    add_u64(&mut buf, game_bytes as u64);
    buf.extend(std::iter::repeat_n(0x5A, game_bytes));
    for packet in packets.iter().copied().chain([&[][..]]) {
        add_int_packed(&mut buf, 0); // seenLevelIndex
        add_i32(&mut buf, packet.len() as i32); // 0 ends the frame
        buf.extend_from_slice(packet);
    }
    buf
}

/// An export command declaring the group `path` with `slots` fields at
/// path-name index `index`, carrying no field.
pub fn declare_export_group(index: u32, path: &str, slots: u32) -> Vec<u8> {
    let mut buf = Vec::new();
    add_int_packed(&mut buf, index);
    add_int_packed(&mut buf, 1); // isExported: path and slot count follow
    add_fstring(&mut buf, path);
    add_int_packed(&mut buf, slots);
    buf.push(0); // no field
    buf
}

/// An export command naming `handle` of the group at `index` as `name`.
pub fn export_field(index: u32, handle: u32, name: &str) -> Vec<u8> {
    export_field_with_checksum(index, handle, name, 0)
}

/// [`export_field`] carrying the specified compatible checksum.
pub fn export_field_with_checksum(index: u32, handle: u32, name: &str, checksum: u32) -> Vec<u8> {
    let mut buf = Vec::new();
    add_int_packed(&mut buf, index);
    add_int_packed(&mut buf, 0); // a known index
    buf.push(1); // a field follows
    add_int_packed(&mut buf, handle);
    add_u32(&mut buf, checksum);
    buf.push(0); // a spelled FName
    add_fstring(&mut buf, name);
    add_i32(&mut buf, 0); // FName number
    buf
}

/// A ReplayData chunk payload: SizeInBytes is `body`'s length (the frames,
/// or their archive in a compressed replay), MemorySizeInBytes `frames_len`.
pub fn replay_data(body: &[u8], frames_len: usize) -> Vec<u8> {
    let mut buf = Vec::new();
    add_u32(&mut buf, 0); // time1
    add_u32(&mut buf, 60_000); // time2
    add_i32(&mut buf, body.len() as i32);
    add_i32(&mut buf, frames_len as i32);
    buf.extend_from_slice(body);
    buf
}

/// A checkpoint archive's plain bytes: no GUIDs and no export groups, then
/// `frames`. The first word is the frame offset minus 8; the tables end at
/// byte 24.
pub fn checkpoint_tables(frames: &[u8]) -> Vec<u8> {
    let mut plain = Vec::new();
    add_u32(&mut plain, 16); // frame offset word: 24 - 8
    for _ in 0..5 {
        add_u32(&mut plain, 0); // three reserved words, GUID entries, export groups
    }
    plain.extend_from_slice(frames);
    plain
}

/// A Checkpoint chunk payload around `archive`, then `trailing` bytes inside
/// the chunk.
pub fn checkpoint(index: u32, archive: &[u8], trailing: usize) -> Vec<u8> {
    let mut buf = Vec::new();
    add_fstring(&mut buf, &format!("checkpoint{index}"));
    add_fstring(&mut buf, "checkpoint");
    add_fstring(&mut buf, &(index + 1).to_string());
    add_u32(&mut buf, 1000 * (index + 1)); // time1
    add_u32(&mut buf, 1000 * (index + 1)); // time2
    add_i32(&mut buf, archive.len() as i32);
    buf.extend_from_slice(archive);
    buf.extend(std::iter::repeat_n(0xCD, trailing));
    buf
}

/// A single reliable bunch. The optional partial flags are (initial, final).
pub fn reliable_packet(
    channel: u32,
    payload: &[bool],
    open: bool,
    partial: Option<(bool, bool)>,
) -> Vec<u8> {
    let mut bits = BitWriter::new();
    bits.bit(open); // control present only for the channel open
    if open {
        bits.bit(true).bit(false); // open, close
    }
    bits.bit(false)
        .bit(true) // paused, reliable
        .int_packed(channel)
        .bit(false)
        .bit(false)
        .bit(partial.is_some())
        .bit(false); // exports, mapped GUIDs, partial, VALORANT bit
    if let Some((initial, final_fragment)) = partial {
        bits.bit(initial).bit(final_fragment);
    }
    bits.bit(true)
        .int_packed(1) // reliable channel FName
        .serialized_int(payload.len() as u32, 16_384)
        .extend_bits(payload)
        .bit(true); // packet sentinel
    pack(&bits)
}

/// A static actor with an unresolved ClassNetCache block. Seven zero wire
/// bits become 0x61: the 12.10 tail XOR is 0xe5 and seed is 7 ^ actor 3.
pub fn unresolved_packet() -> Vec<u8> {
    unresolved_packet_with(2, &[false; 7])
}

/// One static actor open with the given opaque ClassNetCache block.
pub fn unresolved_packet_with(channel: u32, wire_bits: &[bool]) -> Vec<u8> {
    let mut payload = BitWriter::new();
    payload
        .int_packed(3)
        .extend_bits(&[false, true]) // ClassNetCache, actor
        .int_packed(wire_bits.len() as u32)
        .extend_bits(wire_bits);
    reliable_packet(channel, &payload, true, None)
}

/// A packet whose one reliable bunch opens a partial reassembly on channel 2
/// and never finishes it: 8 payload bits at end of stream.
pub fn unfinished_partial_packet() -> Vec<u8> {
    let mut payload = BitWriter::new();
    payload.int_packed(3);
    reliable_packet(2, &payload, true, Some((true, false)))
}

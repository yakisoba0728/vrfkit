//! DemoFrame sections, in the order consumed by a replay stream.
#![forbid(unsafe_code)]

use crate::container::{DEFAULT_FLAGS, GAME_SPECIFIC, STREAMING_FIXES};
use crate::packet::Bunch;
use crate::schema::{Group, Guid, Snapshot};
use crate::{add_blob, add_f32, add_fstring, add_i32, add_int_packed, add_u64, count};

#[derive(Clone, Debug)]
pub struct Level {
    pub name: String,
    /// Only written in the verbose form, when streaming fixes are off.
    pub package: String,
    pub transform: [u8; 40],
}

impl Level {
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            package: name.to_owned(),
            transform: [0; 40],
        }
    }
}

/// A payload may end in the middle of the last byte. Padding is preserved.
#[derive(Clone, Debug)]
pub struct External {
    pub guid: u32,
    pub bit_len: u32,
    pub bytes: Vec<u8>,
}

/// A packetless frame is valid. Set flags to match the [crate::Header].
/// Commands and GUID payloads are independent byte strings and can be malformed.
#[derive(Clone, Debug)]
pub struct Frame {
    pub level: i32,
    pub time_seconds: f32,
    pub flags: u32,
    pub commands: Vec<Vec<u8>>,
    pub guids: Vec<Vec<u8>>,
    pub levels: Vec<Level>,
    pub external_offset: u64,
    pub external: Vec<External>,
    pub game_data: Vec<u8>,
    /// Each pair holds the seen level index and the raw packet with sentinel.
    pub packets: Vec<(u32, Vec<u8>)>,
}

impl Frame {
    pub fn new(time_seconds: f32) -> Self {
        Self {
            level: 0,
            time_seconds,
            flags: DEFAULT_FLAGS,
            commands: Vec::new(),
            guids: Vec::new(),
            levels: Vec::new(),
            external_offset: 0,
            external: Vec::new(),
            game_data: Vec::new(),
            packets: Vec::new(),
        }
    }

    pub fn schema(&mut self, declarations: &Snapshot) -> &mut Self {
        self.commands
            .extend(declarations.groups.iter().flat_map(Group::commands));
        self.guids
            .extend(declarations.guids.iter().map(|g| g.export(None)));
        self
    }

    pub fn packet(&mut self, bytes: impl Into<Vec<u8>>) -> &mut Self {
        self.packets.push((0, bytes.into()));
        self
    }

    /// Append one complete logical bunch, splitting it at the packet limit.
    pub fn bunch(&mut self, bunch: Bunch) -> &mut Self {
        self.packets
            .extend(bunch.packets().into_iter().map(|packet| (0, packet)));
        self
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        self.write_to(&mut out);
        out
    }

    /// Append directly to a plaintext ReplayData or checkpoint stream.
    pub fn write_to(&self, out: &mut Vec<u8>) {
        let compact = self.flags & STREAMING_FIXES != 0;
        add_i32(out, self.level);
        add_f32(out, self.time_seconds);
        add_int_packed(out, count(self.commands.len()));
        for command in &self.commands {
            out.extend_from_slice(command);
        }
        add_int_packed(out, count(self.guids.len()));
        for payload in &self.guids {
            add_blob(out, payload);
        }
        add_int_packed(out, count(self.levels.len()));
        for level in &self.levels {
            add_fstring(out, &level.name);
            if !compact {
                add_fstring(out, &level.package);
                out.extend(level.transform);
            }
        }
        if compact {
            add_u64(out, self.external_offset);
        }
        for blob in &self.external {
            assert_eq!(blob.bytes.len(), blob.bit_len.div_ceil(8) as usize);
            add_int_packed(out, blob.bit_len);
            add_int_packed(out, blob.guid);
            out.extend_from_slice(&blob.bytes);
        }
        add_int_packed(out, 0);
        if self.flags & GAME_SPECIFIC != 0 {
            add_u64(out, self.game_data.len() as u64);
            out.extend_from_slice(&self.game_data);
        }
        for (seen_level, packet) in &self.packets {
            if compact {
                add_int_packed(out, *seen_level);
            }
            add_blob(out, packet);
        }
        if compact {
            add_int_packed(out, 0);
        }
        add_i32(out, 0);
    }
}

/// Default flags. Each external pair is (number of bits, net GUID).
pub fn frame(
    time_seconds: f32,
    external: &[(u32, u32)],
    game_bytes: usize,
    packets: &[&[u8]],
) -> Vec<u8> {
    frame_with_exports(time_seconds, &[], external, game_bytes, packets)
}

pub fn frame_with_exports(
    time_seconds: f32,
    commands: &[Vec<u8>],
    external: &[(u32, u32)],
    game_bytes: usize,
    packets: &[&[u8]],
) -> Vec<u8> {
    let mut frame = with_packets(time_seconds, commands, packets);
    frame
        .external
        .extend(external.iter().map(|&(bit_len, guid)| External {
            guid,
            bit_len,
            bytes: vec![0xa5; bit_len.div_ceil(8) as usize],
        }));
    frame.game_data.resize(game_bytes, 0x5a);
    frame.encode()
}

pub fn actor_frame(
    time_seconds: f32,
    commands: &[Vec<u8>],
    actor: u32,
    path: &str,
    packets: &[&[u8]],
) -> Vec<u8> {
    let mut frame = with_packets(time_seconds, commands, packets);
    frame.guids.push(Guid::new(actor, 0, path).export(None));
    frame.encode()
}

fn with_packets(seconds: f32, commands: &[Vec<u8>], packets: &[&[u8]]) -> Frame {
    let mut frame = Frame::new(seconds);
    frame.commands.extend_from_slice(commands);
    for &packet in packets {
        frame.packet(packet);
    }
    frame
}

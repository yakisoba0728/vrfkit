//! A small authoring language for replay packets. Handles are zero-based here.
use crate::encoding::Build;
use std::collections::{BTreeMap, BTreeSet};
use vrf_net::types::{ChannelCloseReason, MAX_PACKET_SIZE_BITS};
use vrf_testkit::{replay::*, *};

pub type Bits = BitWriter;
pub type Cells = Vec<(u32, Bits)>;
pub type Member = (u32, &'static str, u32);

fn n(len: usize) -> u32 {
    len.try_into().unwrap()
}
pub fn uint(value: u32, width: u32) -> Bits {
    assert!(width <= 32 && u64::from(value) < (1u64 << width));
    Bits::new().bits(value.into(), width).clone()
}
pub fn float(value: f32) -> Bits {
    uint(value.to_bits(), 32)
}
pub fn guid(value: u32) -> Bits {
    Bits::new().int_packed(value).clone()
}
pub fn vector(xyz: [f64; 3]) -> Bits {
    let mut b = Bits::new();
    for v in xyz {
        b.bits(v.to_bits(), 64);
    }
    b
}
pub fn name(label: &str) -> Bits {
    vec![false].fstring(label).u32(0).clone()
}

pub fn leaves(out: &mut Bits, fields: Cells) {
    for (handle, data) in fields {
        out.int_packed(handle + 1)
            .int_packed(data.bit_len())
            .extend(data);
    }
    out.int_packed(0);
}
pub fn array(capacity: u32, entries: Vec<(u32, Cells)>) -> Bits {
    let mut out = guid(capacity);
    for (index, fields) in entries {
        assert!(index < capacity);
        out.int_packed(index + 1);
        leaves(&mut out, fields);
    }
    out.int_packed(0);
    out
}
pub fn layout(fields: Cells) -> Bits {
    let mut b = vec![false]; // no property checksums
    leaves(&mut b, fields);
    b
}

struct Group {
    path: String,
    slots: u32,
    fields: BTreeMap<u32, (&'static str, u32)>,
}
#[derive(Default)]
pub struct Schema {
    groups: Vec<Group>,
    paths: BTreeMap<u32, (u32, &'static str)>,
}
impl Schema {
    pub fn group(&mut self, path: &str, slots: u32, fields: &[Member]) {
        let g = match self.groups.iter_mut().find(|g| g.path == path) {
            Some(g) => {
                assert_eq!(g.slots, slots);
                g
            }
            None => {
                self.groups.push(Group {
                    path: path.to_owned(),
                    slots,
                    fields: BTreeMap::new(),
                });
                self.groups.last_mut().unwrap()
            }
        };
        for &(h, name, crc) in fields {
            assert!(h < slots);
            if let Some(prev) = g.fields.insert(h, (name, crc)) {
                assert_eq!(prev, (name, crc));
            }
        }
    }
    pub fn cache(&mut self, class: &str, slots: u32, fields: &[Member]) {
        self.group(&format!("{class}_ClassNetCache"), slots, fields);
    }
    pub fn path(&mut self, id: u32, outer: u32, path: &'static str) {
        assert!(id > 1);
        if let Some(prev) = self.paths.insert(id, (outer, path)) {
            assert_eq!(prev, (outer, path));
        }
    }
    fn class(&mut self, path: &'static str) -> u32 {
        if let Some((&id, _)) = self.paths.iter().find(|(_, x)| **x == (0, path)) {
            return id;
        }
        let id = (3..)
            .step_by(2)
            .find(|i| !self.paths.contains_key(i))
            .unwrap();
        self.path(id, 0, path);
        id
    }
    fn archetype(&mut self, path: &'static str) -> u32 {
        let (package, leaf) = path.rsplit_once('.').unwrap();
        let outer = self.class(package);
        if let Some((&id, _)) = self.paths.iter().find(|(_, x)| **x == (outer, leaf)) {
            return id;
        }
        let id = (3..)
            .step_by(2)
            .find(|i| !self.paths.contains_key(i))
            .unwrap();
        self.path(id, outer, leaf);
        id
    }
    fn main(&self, out: &mut Vec<u8>) {
        add_int_packed(out, n(self.groups.iter().map(|g| 1 + g.fields.len()).sum()));
        for (i, g) in self.groups.iter().enumerate() {
            let id = n(i) + 1;
            out.extend(declare_export_group(id, &g.path, g.slots));
            for (&h, &(label, crc)) in &g.fields {
                out.extend(export_field_with_checksum(id, h, label, crc));
            }
        }
        add_int_packed(out, n(self.paths.len()));
        for (&id, &(outer, path)) in &self.paths {
            let mut entry = Vec::new();
            add_int_packed(&mut entry, id);
            entry.push(1);
            add_int_packed(&mut entry, outer);
            if outer != 0 {
                entry.push(0);
            }
            add_fstring(&mut entry, path);
            add_i32(out, entry.len().try_into().unwrap());
            out.extend(entry);
        }
    }
    fn saved(&self) -> Vec<u8> {
        let mut buf = vec![0; 16];
        add_u32(&mut buf, n(self.paths.len()));
        for (&id, &(outer, path)) in &self.paths {
            add_int_packed(&mut buf, id);
            add_int_packed(&mut buf, outer);
            buf.push(1);
            add_fstring(&mut buf, path);
            buf.push(0);
        }
        add_u32(&mut buf, n(self.groups.len()));
        for (i, g) in self.groups.iter().enumerate() {
            add_fstring(&mut buf, &g.path);
            add_int_packed(&mut buf, n(i) + 1);
            add_int_packed(&mut buf, g.slots);
            for h in 0..g.slots {
                if let Some(&(label, crc)) = g.fields.get(&h) {
                    buf.push(1);
                    add_int_packed(&mut buf, h);
                    add_u32(&mut buf, crc);
                    buf.push(0);
                    add_fstring(&mut buf, label);
                    add_i32(&mut buf, 0);
                } else {
                    buf.push(0);
                }
            }
        }
        let offset = n(buf.len() - 8);
        buf[..4].copy_from_slice(&offset.to_le_bytes());
        buf
    }
}

#[derive(Default)]
struct Frame {
    packets: Vec<Vec<u8>>,
    seconds: Option<f32>,
    empty_before: bool,
}

#[derive(Default)]
pub struct Stream {
    pub schema: Schema,
    pub build: Build,
    frames: BTreeMap<u32, Frame>,
    actors: BTreeSet<u32>,
    events: Vec<Vec<u8>>,
    declared: bool,
}
impl Stream {
    pub fn packetless(&mut self, ms: u32) {
        self.frames.entry(ms).or_default().empty_before = true;
    }
    pub fn exact_time(&mut self, ms: u32, seconds: f32) {
        self.frames.entry(ms).or_default().seconds = Some(seconds);
    }
    fn packet(&mut self, ms: u32, packet: Vec<u8>) {
        assert!(packet.len() <= 2048);
        self.frames.entry(ms).or_default().packets.push(packet);
    }
    pub fn open(&mut self, t: u32, id: u32, class: &'static str) {
        self.open_at(t, id, class, None);
    }
    pub fn open_at(&mut self, t: u32, id: u32, class: &'static str, xyz: Option<[f64; 3]>) {
        self.open_with(t, id, class, xyz, vec![]);
    }
    pub fn open_with(
        &mut self,
        t: u32,
        id: u32,
        class: &'static str,
        xyz: Option<[f64; 3]>,
        fields: Cells,
    ) {
        assert!(id > 0 && id & 1 == 0 && self.actors.insert(id));
        let mut b = guid(id);
        b.int_packed(self.schema.archetype(class))
            .int_packed(0)
            .bit(xyz.is_some());
        if let Some(v) = xyz {
            b.bit(false).extend(vector(v));
        }
        b.repeat(false, 3);
        if !fields.is_empty() {
            let plain = layout(fields);
            b.bit(true)
                .bit(true)
                .int_packed(plain.bit_len())
                .extend(self.build.encode(id, &plain));
        }
        self.packet(t, reliable_packet(id, &b, true, None));
    }
    pub fn close(&mut self, t: u32, id: u32) {
        assert!(self.actors.remove(&id));
        let mut b = vec![true, false, true];
        b.serialized_int(0, ChannelCloseReason::MAX)
            .bit(false)
            .bit(true)
            .int_packed(id)
            .repeat(false, 4)
            .bit(true)
            .int_packed(1)
            .serialized_int(0, MAX_PACKET_SIZE_BITS)
            .bit(true);
        self.packet(t, pack(&b));
    }
    fn block(
        &mut self,
        t: u32,
        actor: u32,
        object: Option<(u32, &'static str)>,
        properties: bool,
        plain: Bits,
        split: bool,
    ) {
        assert!(self.actors.contains(&actor));
        let mut b = vec![properties, object.is_none()];
        if let Some((id, class)) = object {
            b.int_packed(id)
                .bit(false)
                .bit(false)
                .int_packed(self.schema.class(class))
                .bit(true);
        }
        b.int_packed(plain.bit_len())
            .extend(self.build.encode(actor, &plain));
        assert!(b.bit_len() < MAX_PACKET_SIZE_BITS);
        if split {
            self.packet(
                t,
                reliable_packet(actor, &b[..16], false, Some((true, false))),
            );
            self.packet(t, vec![1]);
            self.packet(
                t,
                reliable_packet(actor, &b[16..], false, Some((false, true))),
            );
        } else {
            self.packet(t, reliable_packet(actor, &b, false, None));
        }
    }
    pub fn props(&mut self, t: u32, actor: u32, fields: Cells) {
        self.block(t, actor, None, true, layout(fields), false);
    }
    pub fn component(&mut self, t: u32, actor: u32, object: (u32, &'static str), fields: Cells) {
        self.block(t, actor, Some(object), true, layout(fields), false);
    }
    pub fn calls(
        &mut self,
        t: u32,
        actor: u32,
        object: Option<(u32, &'static str)>,
        slots: u32,
        calls: Cells,
        split: bool,
    ) {
        let mut b = Bits::new();
        for (h, data) in calls {
            assert!(h < slots);
            b.serialized_int(h, slots.max(2))
                .int_packed(data.bit_len())
                .extend(data);
        }
        self.block(t, actor, object, false, b, split);
    }
    pub fn event(&mut self, t: u32, group: &str, tag: u32, words: &[u32], label: &str) {
        let mut payload = tag.to_le_bytes().to_vec();
        for &v in words {
            add_u32(&mut payload, v);
        }
        add_fstring(&mut payload, &format!("EReplayEventGroup::{label}"));
        add_f32(&mut payload, t as f32 / 1000.);
        let metadata = if group == "switchTeams" {
            words[0].to_string()
        } else {
            String::new()
        };
        self.events.push(chunk(
            3,
            &event_body(
                t,
                &format!("synth-{}", self.events.len()),
                group,
                &metadata,
                &payload,
            ),
        ));
    }
    fn drain(&mut self, snapshot: bool) -> Vec<u8> {
        let mut buf = Vec::new();
        for (ms, f) in std::mem::take(&mut self.frames) {
            let seconds = f.seconds.unwrap_or(ms as f32 / 1000.);
            if f.empty_before {
                assert!(self.declared);
                add_i32(&mut buf, 0);
                add_f32(&mut buf, seconds);
                buf.extend([0; 25]); // no schema, levels, side data or packets
            }
            add_i32(&mut buf, 0);
            add_f32(&mut buf, seconds);
            if !snapshot && !self.declared {
                self.schema.main(&mut buf);
                self.declared = true;
            } else {
                buf.extend([0, 0]);
            }
            buf.push(0); // no streaming levels
            add_u64(&mut buf, 0);
            buf.push(0); // no external data
            add_u64(&mut buf, 0);
            for packet in f.packets {
                buf.push(0);
                add_i32(&mut buf, packet.len().try_into().unwrap());
                buf.extend(packet);
            }
            buf.extend([0; 5]);
        }
        buf
    }
    pub fn flush(&mut self, out: &mut Vec<u8>) {
        let start = *self.frames.keys().next().unwrap();
        let end = *self.frames.keys().next_back().unwrap();
        let frames = self.drain(false);
        let mut data = replay_data(&frames, frames.len());
        data[..4].copy_from_slice(&start.to_le_bytes());
        data[4..8].copy_from_slice(&end.to_le_bytes());
        out.extend(chunk(1, &data));
        for event in self.events.drain(..) {
            out.extend(event);
        }
    }
    pub fn checkpoint(mut self, index: u32, t: u32) -> Vec<u8> {
        let mut body = self.schema.saved();
        body.extend(self.drain(true));
        chunk(
            2,
            &event_body(
                t,
                &format!("checkpoint{index}"),
                "checkpoint",
                &(index + 1).to_string(),
                &body,
            ),
        )
    }
}
fn event_body(t: u32, id: &str, group: &str, metadata: &str, data: &[u8]) -> Vec<u8> {
    let mut b = Vec::new();
    for s in [id, group, metadata] {
        add_fstring(&mut b, s);
    }
    add_u32(&mut b, t);
    add_u32(&mut b, t);
    add_i32(&mut b, data.len().try_into().unwrap());
    b.extend_from_slice(data);
    b
}

pub fn preamble(branch: &str, duration: u32, swift: bool) -> Vec<u8> {
    let info = Info {
        friendly_name: "SynthFriendlyCanary",
        ..Info::default()
    };
    let mut out = replay_info(&info);
    let offset = 12 + 20 * info.custom_versions.len();
    out[offset..offset + 4].copy_from_slice(&duration.to_le_bytes());
    // Testkit's generic header fixes version 12.10 and a competitive map.
    // Keep the branch and numeric version in sync even for the refusal case.
    let mut header = Vec::new();
    for word in [0x2CF5_A13D, 19, 0, 0x1122_3344, 32, 0x5566_7788] {
        add_u32(&mut header, word);
    }
    add_guid(&mut header, [101, 202, 303, 404]);
    let version = if branch.ends_with("14.00") {
        [14, 0, 0]
    } else {
        [13, 11, 0]
    };
    for v in version {
        add_u16(&mut header, v);
    }
    add_u32(&mut header, 1234);
    add_fstring(&mut header, branch);
    add_fstring(&mut header, "18");
    for n in [1001, 1002, 1003, 1] {
        add_u32(&mut header, n);
    }
    add_fstring(&mut header, "SyntheticArena");
    add_u32(&mut header, 0);
    add_u32(&mut header, 10); // streaming fixes + game-specific frame data
    add_i32(&mut header, 2);
    add_fstring(&mut header, "valorant");
    add_fstring(&mut header, if swift { "swiftplay" } else { "competitive" });
    for rate in [15., 32., 31.25, 250.] {
        add_f32(&mut header, rate);
    }
    add_fstring(&mut header, "Windows");
    header.extend([7, 3]);
    out.extend(chunk(0, &header));
    out
}

impl Schema {
    pub fn lose_movement(&mut self) {
        self.groups
            .retain(|g| !g.path.contains("ReplayPlayerController:"));
    }
    pub fn bad_phase(&mut self) {
        self.groups
            .iter_mut()
            .find(|g| g.path.ends_with(":MulticastSetPhase"))
            .unwrap()
            .fields
            .get_mut(&0)
            .unwrap()
            .1 ^= 1;
    }
}
impl Stream {
    pub fn unfinished(&mut self, t: u32) {
        self.packet(
            t,
            reliable_packet(4, &[false; 8], false, Some((true, false))),
        );
    }
    pub fn cut_packet(&mut self, t: u32) {
        let mut packet = reliable_packet(4, &[false; 96], false, None);
        packet.truncate(8);
        packet.push(1);
        self.packet(t, packet);
    }

    /// Combine setup packets ahead of the first 32 Hz tick in original order.
    pub fn setup_at(&mut self, t: u32) {
        let mut setup = Frame::default();
        for (ms, f) in std::mem::take(&mut self.frames) {
            assert!(ms <= t);
            setup.packets.extend(f.packets);
        }
        self.frames.insert(t, setup);
    }
}

//! LocalFileReplay version 7 and NetworkDemo version 19.
#![forbid(unsafe_code)]

use crate::event::{Event, envelope};
use crate::mermaid::{stored_len, write_stored};
use crate::{
    Build, add_blob, add_f32, add_fstring, add_guid, add_i32, add_i64, add_u16, add_u32, size,
};

pub const LOCAL_REPLAY: [u32; 4] = [0x95a4_f03e, 0x7e0b_49e4, 0xba43_d356, 0x94ff_87d9];
pub const STREAMING_FIXES: u32 = 2;
pub const GAME_SPECIFIC: u32 = 8;
pub const DEFAULT_FLAGS: u32 = STREAMING_FIXES | GAME_SPECIFIC;

type Version = ([u32; 4], i32);

/// Adjustable file information. Compression applies to ReplayData and checkpoints.
#[derive(Debug, Clone)]
pub struct Info<'a> {
    pub magic: u32,
    pub file_version: u32,
    pub custom_versions: Vec<Version>,
    pub duration_ms: i32,
    pub friendly_name: &'a str,
    pub network_version: u32,
    pub changelist: u32,
    pub live: bool,
    pub timestamp: i64,
    pub compressed: bool,
    pub encrypted: bool,
    pub encryption_key: &'a [u8],
}

impl Default for Info<'_> {
    fn default() -> Self {
        Self {
            magic: 0x43f4_efdd,
            file_version: 7,
            custom_versions: vec![(LOCAL_REPLAY, 7)],
            duration_ms: 60_000,
            friendly_name: "Match",
            network_version: 19,
            changelist: 1234,
            live: false,
            timestamp: 42,
            compressed: false,
            encrypted: false,
            encryption_key: &[],
        }
    }
}

fn versions(out: &mut Vec<u8>, entries: &[Version]) {
    add_i32(out, size(entries.len()));
    for &(id, version) in entries {
        add_guid(out, id);
        add_i32(out, version);
    }
}

pub fn replay_info(info: &Info<'_>) -> Vec<u8> {
    let mut out = Vec::new();
    add_u32(&mut out, info.magic);
    add_u32(&mut out, info.file_version);
    versions(&mut out, &info.custom_versions);
    add_i32(&mut out, info.duration_ms);
    add_u32(&mut out, info.network_version);
    add_u32(&mut out, info.changelist);
    add_fstring(&mut out, info.friendly_name);
    add_u32(&mut out, u32::from(info.live));
    add_i64(&mut out, info.timestamp);
    add_u32(&mut out, u32::from(info.compressed));
    add_u32(&mut out, u32::from(info.encrypted));
    add_blob(&mut out, info.encryption_key);
    out
}

/// Header payload settings. The optional extension excludes its length word.
#[derive(Clone, Debug)]
pub struct Header<'a> {
    pub branch: &'a str,
    pub version: [u16; 3],
    pub custom_versions: Vec<Version>,
    pub extension: Option<&'a [u8]>,
    pub flags: u32,
    pub levels: Vec<(&'a str, u32)>,
    pub game_data: Vec<&'a str>,
    pub rates: [f32; 4],
    pub platform: &'a str,
}

impl Default for Header<'_> {
    fn default() -> Self {
        Self {
            branch: Build::V1210.branch(),
            version: [12, 10, 1],
            custom_versions: Vec::new(),
            extension: Some(b"18\0"),
            flags: DEFAULT_FLAGS,
            levels: vec![("Ascent", 42)],
            game_data: vec!["valorant", "competitive"],
            rates: [15., 30., 33.3, 250.],
            platform: "Windows",
        }
    }
}

impl Header<'_> {
    /// Keep the branch, numeric version and extension layout in sync.
    pub fn for_build(build: Build) -> Self {
        let branch = build.branch();
        let release = branch.rsplit('-').next().unwrap();
        let (major, minor) = release.split_once('.').unwrap();
        let major = major.parse().unwrap();
        let minor = minor.parse().unwrap();
        Self {
            branch,
            version: [major, minor, u16::from(build == Build::V1210)],
            extension: ((major, minor) >= (12, 6)).then_some(b"18\0"),
            ..Self::default()
        }
    }

    pub fn payload(&self) -> Vec<u8> {
        let mut extension = Vec::new();
        if let Some(bytes) = self.extension {
            add_blob(&mut extension, bytes);
        }
        self.encode(None, &extension)
    }

    fn encode(&self, raw_count: Option<i32>, extension: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        add_u32(&mut out, 0x2cf5_a13d);
        add_u32(&mut out, 19);
        if let Some(n) = raw_count {
            add_i32(&mut out, n);
            out.extend(std::iter::repeat_n(0, n.max(0) as usize * 20));
        } else {
            versions(&mut out, &self.custom_versions);
        }
        for word in [0x1122_3344, 32, 0x5566_7788] {
            add_u32(&mut out, word);
        }
        add_guid(
            &mut out,
            [0x0011_2233, 0x4455_6677, 0x8899_aabb, 0xccdd_eeff],
        );
        for number in self.version {
            add_u16(&mut out, number);
        }
        add_u32(&mut out, 123_456);
        add_fstring(&mut out, self.branch);
        out.extend_from_slice(extension);
        for version in [1001, 1002, 1003] {
            add_u32(&mut out, version);
        }
        add_i32(&mut out, size(self.levels.len()));
        for &(level, ms) in &self.levels {
            add_fstring(&mut out, level);
            add_u32(&mut out, ms);
        }
        add_u32(&mut out, self.flags);
        add_i32(&mut out, size(self.game_data.len()));
        for value in &self.game_data {
            add_fstring(&mut out, value);
        }
        for rate in self.rates {
            add_f32(&mut out, rate);
        }
        add_fstring(&mut out, self.platform);
        out.extend([7, 3]);
        out
    }
}

pub fn header_payload() -> Vec<u8> {
    Header::default().payload()
}

/// Raw extension includes the length word, if present. Retains the default
/// numeric version even for test branches and accepts negative counts.
pub fn header_payload_for_branch(
    branch: &str,
    custom_version_count: i32,
    valorant_skip: &[u8],
) -> Vec<u8> {
    Header {
        branch,
        ..Header::default()
    }
    .encode(Some(custom_version_count), valorant_skip)
}

pub fn chunk(kind: u32, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + payload.len());
    add_u32(&mut out, kind);
    add_blob(&mut out, payload);
    out
}

/// ReplayData payload. The stored and decoded sizes are independent inputs.
pub fn replay_data_at(start: u32, end: u32, body: &[u8], frames_len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(16 + body.len());
    data_header(&mut out, start, end, body.len(), frames_len);
    out.extend_from_slice(body);
    out
}

fn data_header(out: &mut Vec<u8>, start: u32, end: u32, stored: usize, decoded: usize) {
    add_u32(out, start);
    add_u32(out, end);
    add_i32(out, size(stored));
    add_i32(out, size(decoded));
}

pub fn replay_data(body: &[u8], frames_len: usize) -> Vec<u8> {
    replay_data_at(0, 60_000, body, frames_len)
}

/// Checkpoint payload. The index is zero based, and metadata is one based.
pub fn checkpoint_at(index: u32, time_ms: u32, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    checkpoint_header(&mut out, index, time_ms, body.len());
    out.extend_from_slice(body);
    out
}

fn checkpoint_header(out: &mut Vec<u8>, index: u32, time_ms: u32, len: usize) {
    let id = format!("checkpoint{index}");
    let metadata = (u64::from(index) + 1).to_string();
    envelope(out, [&id, "checkpoint", &metadata], time_ms, time_ms, len);
}

pub fn checkpoint(index: u32, archive: &[u8], trailing: usize) -> Vec<u8> {
    let time_ms = (u64::from(index) + 1) * 1000;
    let mut out = checkpoint_at(index, time_ms.try_into().unwrap(), archive);
    out.extend(std::iter::repeat_n(0xcd, trailing));
    out
}

/// Append complete chunks in physical order. Methods taking plaintext
/// automatically apply stored Mermaid framing when the info flag is set.
#[derive(Debug, Clone)]
pub struct Replay {
    bytes: Vec<u8>,
    compressed: bool,
}

impl Default for Replay {
    fn default() -> Self {
        Self::new(Build::V1210)
    }
}

impl Replay {
    pub fn new(build: Build) -> Self {
        Self::from_parts(&Info::default(), &Header::for_build(build))
    }

    pub fn stored(build: Build) -> Self {
        Self::from_parts(
            &Info {
                compressed: true,
                ..Info::default()
            },
            &Header::for_build(build),
        )
    }

    pub fn from_parts(info: &Info<'_>, header: &Header<'_>) -> Self {
        let mut replay = Self {
            bytes: replay_info(info),
            compressed: info.compressed,
        };
        replay.push_chunk(0, &header.payload());
        replay
    }

    /// Append an arbitrary payload verbatim, without automatic compression.
    pub fn push_chunk(&mut self, kind: u32, payload: &[u8]) -> &mut Self {
        add_u32(&mut self.bytes, kind);
        add_blob(&mut self.bytes, payload);
        self
    }

    pub fn data(&mut self, start: u32, end: u32, frames: &[u8]) -> &mut Self {
        self.write_stream(1, frames, |out, len| {
            data_header(out, start, end, len, frames.len())
        })
    }

    /// Supply plaintext including the independent checkpoint tables.
    pub fn checkpoint(&mut self, index: u32, time_ms: u32, plain: &[u8]) -> &mut Self {
        self.write_stream(2, plain, |out, len| {
            checkpoint_header(out, index, time_ms, len)
        })
    }

    // Append large payloads directly into the final buffer, including all
    // Oodle block headers. Only the outer chunk size needs backpatching.
    fn write_stream(
        &mut self,
        kind: u32,
        plain: &[u8],
        header: impl FnOnce(&mut Vec<u8>, usize),
    ) -> &mut Self {
        let len = if self.compressed {
            stored_len(plain.len())
        } else {
            plain.len()
        };
        let out = &mut self.bytes;
        add_u32(out, kind);
        let at = out.len();
        add_i32(out, 0);
        header(out, len);
        let payload_size = size(out.len() - at - 4 + len);
        out[at..at + 4].copy_from_slice(&payload_size.to_le_bytes());
        if self.compressed {
            write_stored(out, plain);
        } else {
            out.extend_from_slice(plain);
        }
        self
    }

    pub fn event(&mut self, event: &Event) -> &mut Self {
        self.push_chunk(3, &event.body())
    }

    pub fn finish(self) -> Vec<u8> {
        self.bytes
    }
}

pub fn replay_preamble() -> Vec<u8> {
    Replay::default().finish()
}

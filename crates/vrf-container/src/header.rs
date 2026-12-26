//! Replay header chunk parser.
//!
//! # Wire layout (inside the Header chunk payload)
//!
//! | Offset | Type | Field |
//! |--------|------|-------|
//! | 0 | u32 | NetworkMagic (`0x2CF5A13D`) |
//! | 4 | u32 | NetworkVersion (19) |
//! | 8 | i32 | CustomVersionCount |
//! | 12 | [20 x N] | CustomVersionEntries (GUID 16B + i32 version), kept |
//! | ... | u32 | NetworkChecksum |
//! | ... | u32 | EngineNetworkProtocolVersion (32) |
//! | ... | u32 | GameNetworkProtocolVersion |
//! | ... | 16 bytes | GUID (4 x u32) |
//! | ... | u16 | ReplayVersion.Major |
//! | ... | u16 | ReplayVersion.Minor |
//! | ... | u16 | ReplayVersion.Patch |
//! | ... | u32 | ReplayVersion.Changelist |
//! | ... | FString | ReplayVersion.Branch |
//! | ... | u32 | ValorantSkipByteCount (release-12.06 onward) |
//! | ... | N bytes | Valorant-specific skip bytes (release-12.06 onward) |
//! | ... | u32 | UE4Version |
//! | ... | u32 | UE5Version |
//! | ... | u32 | PackageVersionLicense |
//! | ... | TupleArray | LevelNamesAndTimes |
//! | ... | u32 | Flags |
//! | ... | Array | GameSpecificData |
//! | ... | f32 | MinRecordHz |
//! | ... | f32 | MaxRecordHz |
//! | ... | f32 | FrameLimitInMs |
//! | ... | f32 | CheckpointLimitInMs |
//! | ... | FString | Platform |
//! | ... | u8 | BuildConfig |
//! | ... | u8 | BuildTargetType |

use vrf_bitio::{BitReader, MAX_ARCHIVE_FSTRING_BYTES};

use crate::error::ContainerError;
use crate::io::{
    bit_io, read_bytes, read_count, read_custom_version, read_f32, read_fstring, read_guid,
    read_u16, read_u32,
};
use crate::limits::{
    CUSTOM_VERSION_ENTRY_BYTES, EXPECTED_ENGINE_NET_PROTO_VERSION, EXPECTED_NETWORK_VERSION,
    MAX_CUSTOM_VERSION_COUNT, MAX_GAME_SPECIFIC_DATA, MAX_LEVEL_NAMES_AND_TIMES, NETWORK_MAGIC,
};

/// Replay version embedded in the header.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ReplayVersion {
    pub major: u16,
    pub minor: u16,
    pub patch: u16,
    pub changelist: u32,
    /// The Unreal branch string, e.g. `"++Ares-Core+release-13.01"`. It selects
    /// the payload transform, and the legacy or modern header layout here.
    pub branch: String,
}

/// Parsed replay header from the first chunk.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct ReplayHeader {
    /// Pinned at 19.
    pub network_version: u32,
    /// The header's custom-version table: `(GUID words, version)` in wire
    /// order. Not validated (the info section's own table carries the one
    /// pinned entry); kept so a consumer can see what the engine declared.
    pub custom_versions: Vec<([u32; 4], i32)>,
    pub network_checksum: u32,
    /// Pinned at 32.
    pub engine_network_protocol_version: u32,
    pub game_network_protocol_version: u32,
    /// The bytes of the length-prefixed extension 12.06 and later insert
    /// after the branch, verbatim and uninterpreted; `None` for the legacy
    /// 11.06-12.05 layout, which has none (`Some` of an empty vector is an
    /// extension that declared zero bytes).
    pub valorant_header_extension_raw: Option<Vec<u8>>,
    /// The extension as text: the u32 ahead of it is an Unreal FString's
    /// length, so the bytes are one NUL-terminated UTF-8 string (`"19"`,
    /// `"8"`, ... in measured 12.06-13.11 and china-13.11 headers). `None`
    /// for the legacy layout, and for bytes that are not exactly one such
    /// string (an interior NUL, no terminator, invalid UTF-8): those stay in
    /// `valorant_header_extension_raw`, never guessed at.
    pub valorant_header_extension: Option<String>,
    /// Session GUID stored as four u32 values (Unreal serialisation order).
    pub guid: [u32; 4],
    pub replay_version: ReplayVersion,
    pub ue4_version: u32,
    pub ue5_version: u32,
    pub package_version_license: u32,
    /// `(level name, time in milliseconds)` pairs.
    pub level_names_and_times: Vec<(String, u32)>,
    pub flags: u32,
    pub game_specific_data: Vec<String>,
    pub min_record_hz: f32,
    pub max_record_hz: f32,
    pub frame_limit_in_ms: f32,
    pub checkpoint_limit_in_ms: f32,
    pub platform: String,
    pub build_config: u8,
    pub build_target_type: u8,
    /// Payload bytes past `BuildTargetType`, reported uninterpreted: non-zero
    /// means the header grew. The manifest's `header_trailing_bytes`.
    pub trailing_bytes: usize,
}

/// `raw` as text when it is exactly one NUL-terminated UTF-8 string with no
/// other NUL, else `None`.
fn extension_text(raw: &[u8]) -> Option<&str> {
    let (&nul, text) = raw.split_last()?;
    if nul != 0 || text.contains(&0) {
        return None;
    }
    std::str::from_utf8(text).ok()
}

pub(crate) fn parse_replay_header(payload: &[u8]) -> Result<ReplayHeader, ContainerError> {
    let mut reader = BitReader::new(payload);

    let net_magic = read_u32(&mut reader, "network magic")?;
    if net_magic != NETWORK_MAGIC {
        return Err(ContainerError::NetworkMagicMismatch { actual: net_magic });
    }

    let network_version = read_u32(&mut reader, "network version")?;
    if network_version != EXPECTED_NETWORK_VERSION {
        return Err(ContainerError::UnexpectedNetworkVersion {
            actual: network_version,
        });
    }

    let custom_versions = read_custom_versions(&mut reader)?;

    let network_checksum = read_u32(&mut reader, "network checksum")?;

    let engine_network_protocol_version = read_u32(&mut reader, "engine net proto version")?;
    if engine_network_protocol_version != EXPECTED_ENGINE_NET_PROTO_VERSION {
        return Err(ContainerError::UnexpectedEngineNetProtoVersion {
            actual: engine_network_protocol_version,
        });
    }

    let game_network_protocol_version = read_u32(&mut reader, "game net proto version")?;

    let guid = read_guid(&mut reader)?;

    let major = read_u16(&mut reader, "replay version major")?;
    let minor = read_u16(&mut reader, "replay version minor")?;
    let patch = read_u16(&mut reader, "replay version patch")?;
    let changelist = read_u32(&mut reader, "replay version changelist")?;
    let branch = read_fstring(
        &mut reader,
        "replay version branch",
        MAX_ARCHIVE_FSTRING_BYTES,
    )?;

    let replay_version = ReplayVersion {
        major,
        minor,
        patch,
        changelist,
        branch,
    };

    let valorant_header_extension_raw = read_extension(&mut reader, &replay_version.branch)?;
    let valorant_header_extension = valorant_header_extension_raw
        .as_deref()
        .and_then(extension_text)
        .map(str::to_owned);

    let ue4_version = read_u32(&mut reader, "UE4 version")?;
    let ue5_version = read_u32(&mut reader, "UE5 version")?;
    let package_version_license = read_u32(&mut reader, "package version license")?;

    let level_names_and_times = read_level_names(&mut reader)?;

    let flags = read_u32(&mut reader, "flags")?;

    let game_specific_data = read_game_specific_data(&mut reader)?;

    let min_record_hz = read_f32(&mut reader, "min record hz")?;
    let max_record_hz = read_f32(&mut reader, "max record hz")?;
    let frame_limit_in_ms = read_f32(&mut reader, "frame limit")?;
    let checkpoint_limit_in_ms = read_f32(&mut reader, "checkpoint limit")?;

    let platform = read_fstring(&mut reader, "platform", MAX_ARCHIVE_FSTRING_BYTES)?;
    let build_config = reader.read_u8().map_err(bit_io)?;
    let build_target_type = reader.read_u8().map_err(bit_io)?;

    // Every read above is byte-granular, so this division loses nothing.
    let trailing_bytes = (reader.bits_remaining() / 8) as usize;

    Ok(ReplayHeader {
        network_version,
        custom_versions,
        network_checksum,
        engine_network_protocol_version,
        game_network_protocol_version,
        valorant_header_extension_raw,
        valorant_header_extension,
        guid,
        replay_version,
        ue4_version,
        ue5_version,
        package_version_license,
        level_names_and_times,
        flags,
        game_specific_data,
        min_record_hz,
        max_record_hz,
        frame_limit_in_ms,
        checkpoint_limit_in_ms,
        platform,
        build_config,
        build_target_type,
        trailing_bytes,
    })
}

/// The custom-version table. The count is in range and each entry is
/// `CUSTOM_VERSION_ENTRY_BYTES`, so a short table is refused before any entry.
fn read_custom_versions(
    reader: &mut BitReader<'_>,
) -> Result<Vec<([u32; 4], i32)>, ContainerError> {
    let count = read_count(
        reader,
        "custom version count",
        "header custom version count",
        MAX_CUSTOM_VERSION_COUNT,
    )?;
    let bits = count as u64 * u64::from(CUSTOM_VERSION_ENTRY_BYTES) * 8;
    let mut table = reader.sub_reader(bits).map_err(bit_io)?;
    (0..count)
        .map(|_| read_custom_version(&mut table))
        .collect()
}

/// The length-prefixed extension after `branch`, `None` on a legacy build,
/// which has no such field and consumes nothing.
///
/// 11.06-12.05 put UE4Version (522) right after Branch; the extension starts
/// at 12.06. A malformed modern header is not retried as legacy, which would
/// read its length as a package version; a legacy build missing here fails on
/// the modern path (BitIo EOF or CountOverflow).
fn read_extension(
    reader: &mut BitReader<'_>,
    branch: &str,
) -> Result<Option<Vec<u8>>, ContainerError> {
    if matches!(
        branch,
        "++Ares-Core+release-11.06"
            | "++Ares-Core+release-11.07"
            | "++Ares-Core+release-11.08"
            | "++Ares-Core+release-11.09"
            | "++Ares-Core+release-11.10"
            | "++Ares-Core+release-11.11"
            | "++Ares-Core+release-12.00"
            | "++Ares-Core+release-12.01"
            | "++Ares-Core+release-12.02"
            | "++Ares-Core+release-12.03"
            | "++Ares-Core+release-12.04"
            | "++Ares-Core+release-12.05"
    ) {
        return Ok(None);
    }
    let len = read_u32(reader, "valorant skip byte count")?;
    // Bounded by the payload before `len` sizes an allocation.
    let mut extension = reader.sub_reader(u64::from(len) * 8).map_err(bit_io)?;
    read_bytes(&mut extension, len as usize).map(Some)
}

fn read_level_names(reader: &mut BitReader<'_>) -> Result<Vec<(String, u32)>, ContainerError> {
    let count = read_count(
        reader,
        "level names count",
        "level names and times",
        MAX_LEVEL_NAMES_AND_TIMES,
    )?;
    let mut levels = Vec::with_capacity(count);
    for _ in 0..count {
        let name = read_fstring(reader, "level name", MAX_ARCHIVE_FSTRING_BYTES)?;
        let time = read_u32(reader, "level time")?;
        levels.push((name, time));
    }
    Ok(levels)
}

fn read_game_specific_data(reader: &mut BitReader<'_>) -> Result<Vec<String>, ContainerError> {
    let count = read_count(
        reader,
        "game specific data count",
        "game specific data",
        MAX_GAME_SPECIFIC_DATA,
    )?;
    let mut entries = Vec::with_capacity(count);
    for _ in 0..count {
        entries.push(read_fstring(
            reader,
            "game specific data entry",
            MAX_ARCHIVE_FSTRING_BYTES,
        )?);
    }
    Ok(entries)
}

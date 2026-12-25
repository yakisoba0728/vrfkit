//! Replay info section parser.
//!
//! # Wire layout
//!
//! | Offset | Type | Field |
//! |--------|------|-------|
//! | 0 | u32 | FileMagic (`0x43F4EFDD`) |
//! | 4 | u32 | LegacyFileVersion (must be 7) |
//! | 8 | i32 | CustomVersionCount |
//! | 12 | [20 x N] | CustomVersionEntries (GUID 16B + i32 version) |
//! | ... | i32 | LengthInMs |
//! | ... | u32 | NetworkVersion (NOT 19 here; unvalidated -- see the field doc) |
//! | ... | u32 | Changelist |
//! | ... | FString | FriendlyName |
//! | ... | u32 | IsLive (bool as u32) |
//! | ... | i64 | Timestamp (`FDateTime` ticks) |
//! | ... | u32 | Compressed (bool as u32) |
//! | ... | u32 | Encrypted (bool as u32) |
//! | ... | i32+[u8] | EncryptionKey (length-prefixed byte array) |

use vrf_bitio::BitReader;

use crate::error::ContainerError;
use crate::io::{
    read_bytes, read_count, read_custom_version, read_fstring, read_i32, read_i64, read_u32,
};
use crate::limits::{
    EXPECTED_FILE_VERSION, FILE_MAGIC, LOCAL_REPLAY_GUID, LOCAL_REPLAY_VERSION,
    MAX_CUSTOM_VERSION_COUNT, MAX_ENCRYPTION_KEY_BYTES, MAX_FRIENDLY_NAME_BYTES,
};

/// Parsed replay info from the file's leading section.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct ReplayInfo {
    /// Match duration in milliseconds.
    pub length_in_ms: i32,
    /// The info section's custom-version table: `(GUID words, version)` in
    /// wire order, every entry (the one pinned `LocalReplay` entry among
    /// them). Kept so an engine bump that adds a GUID is visible, not merely
    /// tolerated.
    pub custom_versions: Vec<([u32; 4], i32)>,
    /// Network version as the info section declares it: unvalidated, and not
    /// the 19 the Header chunk pins.
    pub network_version: u32,
    /// Disagrees with the header's changelist, which `manifest.json` reports.
    pub changelist: u32,
    /// Human-readable name (trailing whitespace trimmed).
    pub friendly_name: String,
    pub is_live: bool,
    /// Unreal `FDateTime` ticks (100 ns since 0001-01-01), not a Windows FILETIME.
    /// No timezone is on the wire, so they are exported raw as `timestamp_ticks`.
    pub timestamp: i64,
    pub compressed: bool,
    pub encrypted: bool,
    pub encryption_key: Vec<u8>,
}

/// The replay info and the byte offset where chunks begin.
pub(crate) fn parse_replay_info(data: &[u8]) -> Result<(ReplayInfo, usize), ContainerError> {
    let mut reader = BitReader::new(data);

    let magic = read_u32(&mut reader, "file magic")?;
    if magic != FILE_MAGIC {
        return Err(ContainerError::FileMagicMismatch { actual: magic });
    }

    let file_version = read_u32(&mut reader, "file version")?;
    if file_version != EXPECTED_FILE_VERSION {
        return Err(ContainerError::UnsupportedFileVersion {
            actual: file_version,
        });
    }

    let custom_versions = read_custom_versions(&mut reader)?;

    let length_in_ms = read_i32(&mut reader, "length_in_ms")?;
    let network_version = read_u32(&mut reader, "network version")?;
    let changelist = read_u32(&mut reader, "changelist")?;
    let friendly_name_raw = read_fstring(&mut reader, "friendly name", MAX_FRIENDLY_NAME_BYTES)?;
    let friendly_name = friendly_name_raw.trim_end().to_string();

    let is_live = read_u32(&mut reader, "is_live")? != 0;
    let timestamp = read_i64(&mut reader, "timestamp")?;
    let compressed = read_u32(&mut reader, "compressed")? != 0;
    let encrypted = read_u32(&mut reader, "encrypted")? != 0;

    let key_len = read_count(
        &mut reader,
        "encryption key length",
        "encryption key",
        MAX_ENCRYPTION_KEY_BYTES,
    )?;
    let encryption_key = read_bytes(&mut reader, key_len)?;

    if !is_live && encrypted && encryption_key.is_empty() {
        return Err(ContainerError::EncryptedWithoutKey);
    }

    let bytes_consumed = (reader.position() / 8) as usize;

    Ok((
        ReplayInfo {
            length_in_ms,
            custom_versions,
            network_version,
            changelist,
            friendly_name,
            is_live,
            timestamp,
            compressed,
            encrypted,
            encryption_key,
        },
        bytes_consumed,
    ))
}

/// The custom-version table: no GUID twice, and `LocalReplay` present at its
/// pinned version. Each entry is judged before the next is read, so a bad one
/// wins over a table cut short after it.
fn read_custom_versions(
    reader: &mut BitReader<'_>,
) -> Result<Vec<([u32; 4], i32)>, ContainerError> {
    let count = read_count(
        reader,
        "custom version count",
        "custom version count",
        MAX_CUSTOM_VERSION_COUNT,
    )?;

    let mut found_local_replay = false;
    let mut entries: Vec<([u32; 4], i32)> = Vec::new();
    for _ in 0..count {
        let (guid, version) = read_custom_version(reader)?;

        if entries.iter().any(|(seen, _)| *seen == guid) {
            return Err(ContainerError::DuplicateCustomVersion);
        }
        entries.push((guid, version));

        if guid == LOCAL_REPLAY_GUID {
            // The only pin. Other GUIDs are ignored, as Unreal readers do, so an
            // engine bump that adds one leaves every replay readable.
            if version != LOCAL_REPLAY_VERSION {
                return Err(ContainerError::UnsupportedLocalReplayVersion { actual: version });
            }
            found_local_replay = true;
        }
    }

    if !found_local_replay {
        return Err(ContainerError::MissingLocalReplayVersion);
    }
    Ok(entries)
}

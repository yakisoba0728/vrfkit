#![forbid(unsafe_code)]

//! ReplayInfo and network-header layouts. These tables have different
//! validation rules even though their entries have identical wire widths.

use crate::ContainerError as Error;
use crate::wire::{Fields, Prefix};
use std::borrow::Cow;
use std::io::Read;

pub const FILE_MAGIC: u32 = 0x43f4_efdd;
pub const NETWORK_MAGIC: u32 = 0x2cf5_a13d;
const LOCAL: [u32; 4] = [0x95a4_f03e, 0x7e0b_49e4, 0xba43_d356, 0x94ff_87d9];
const VERSION_LIMIT: i32 = 1024;
const KEY_LIMIT: i32 = 4096;
const FRIENDLY_LIMIT: i64 = 64 * 1024;
const VERSION_BYTES: usize = 20;

type Versions = Vec<([u32; 4], i32)>;

#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct ReplayInfo {
    pub length_in_ms: i32,
    /// GUID words and signed versions in wire order.
    pub custom_versions: Vec<([u32; 4], i32)>,
    /// Independent of the network-header version.
    pub network_version: u32,
    pub changelist: u32,
    pub friendly_name: String,
    pub is_live: bool,
    /// Unreal FDateTime ticks, without timezone conversion.
    pub timestamp: i64,
    pub compressed: bool,
    pub encrypted: bool,
    pub encryption_key: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct ReplayVersion {
    pub major: u16,
    pub minor: u16,
    pub patch: u16,
    pub changelist: u32,
    pub branch: String,
}

#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct ReplayHeader {
    pub network_version: u32,
    pub custom_versions: Vec<([u32; 4], i32)>,
    pub network_checksum: u32,
    pub engine_network_protocol_version: u32,
    pub game_network_protocol_version: u32,
    pub guid: [u32; 4],
    pub replay_version: ReplayVersion,
    /// Preserved even if the optional text projection is invalid.
    pub valorant_header_extension_raw: Option<Vec<u8>>,
    pub valorant_header_extension: Option<String>,
    pub ue4_version: u32,
    pub ue5_version: u32,
    pub package_version_license: u32,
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
    /// Bytes inside the payload through the last known field.
    pub consumed_bytes: usize,
    pub trailing_bytes: usize,
}

/// The info table is validated entry by entry so that a duplicate or
/// unsupported version wins over a later truncated entry.
fn local_versions(fields: &mut Fields<'_>) -> Result<Versions, Error> {
    let n = fields.count(
        "custom version count",
        "custom version count",
        VERSION_LIMIT,
    )?;
    let mut versions = Versions::with_capacity(n);
    let mut found = false;
    for _ in 0..n {
        let key = fields.guid()?;
        let version = fields.word("custom version")? as i32;
        if versions.iter().any(|(prior, _)| key == *prior) {
            return Err(Error::DuplicateCustomVersion);
        }
        if key == LOCAL {
            if version != 7 {
                return Err(Error::UnsupportedLocalReplayVersion { actual: version });
            }
            found = true;
        }
        versions.push((key, version));
    }
    if found {
        Ok(versions)
    } else {
        Err(Error::MissingLocalReplayVersion)
    }
}

/// The network header records arbitrary versions, including duplicates.
/// A short table fails as one atomic bit read before parsing any entry.
fn network_versions(fields: &mut Fields<'_>) -> Result<Versions, Error> {
    let n = fields.count(
        "custom version count",
        "header custom version count",
        VERSION_LIMIT,
    )?;
    let mut table = Fields::new(fields.bytes(n * VERSION_BYTES)?);
    (0..n)
        .map(|_| Ok((table.guid()?, table.word("custom version")? as i32)))
        .collect()
}

/// Read the leading replay information and return the first chunk offset.
pub fn parse_replay_info(bytes: &[u8]) -> Result<(ReplayInfo, usize), Error> {
    let mut f = Fields::new(bytes);
    let magic = f.word("file magic")?;
    if magic != FILE_MAGIC {
        return Err(Error::FileMagicMismatch { actual: magic });
    }
    let version = f.word("file version")?;
    if version != 7 {
        return Err(Error::UnsupportedFileVersion { actual: version });
    }
    let custom_versions = local_versions(&mut f)?;
    let length_in_ms = f.word("length_in_ms")? as i32;
    let network_version = f.word("network version")?;
    let changelist = f.word("changelist")?;
    let mut friendly_name = f.limited_text("friendly name", FRIENDLY_LIMIT)?;
    friendly_name.truncate(friendly_name.trim_end().len());
    let is_live = f.word("is_live")? != 0;
    let low = f.word("timestamp")?;
    let high = f.word("timestamp")?;
    let timestamp = (i64::from(high) << 32) | i64::from(low);
    let compressed = f.word("compressed")? != 0;
    let encrypted = f.word("encrypted")? != 0;
    let key_len = f.count("encryption key length", "encryption key", KEY_LIMIT)?;
    if key_len > f.left() {
        // The wire diagnostic names the first missing byte of the key.
        f.bytes(f.left())?;
        f.byte()?;
    }
    let encryption_key = f.bytes(key_len)?.to_vec();
    if encrypted && !is_live && encryption_key.is_empty() {
        return Err(Error::EncryptedWithoutKey);
    }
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
        f.used(),
    ))
}

/// Frame only the variable lengths and leave all field validation to the
/// same parser as the slice path. This reads no bytes of the first chunk.
pub(crate) fn info_prefix(input: impl Read) -> std::io::Result<Vec<u8>> {
    let mut prefix = Prefix::new(input);
    if prefix.pull(12)? {
        let n = prefix.last_i32();
        if (0..=VERSION_LIMIT).contains(&n)
            && prefix.pull(n as usize * VERSION_BYTES + 16)?
            && prefix.string_body(FRIENDLY_LIMIT)?
            && prefix.pull(24)?
        {
            let key = prefix.last_i32();
            if (0..=KEY_LIMIT).contains(&key) {
                prefix.pull(key as usize)?;
            }
        }
    }
    Ok(prefix.bytes)
}

// Exact branch admissions. Unknown branches use the modern header layout
// but do not qualify for measured event and checkpoint observations.
const PREFIX: &str = "++Ares-Core+release-";
const LEGACY: [&str; 12] = [
    "11.06", "11.07", "11.08", "11.09", "11.10", "11.11", "12.00", "12.01", "12.02", "12.03",
    "12.04", "12.05",
];
const MODERN: [&str; 17] = [
    "12.06",
    "12.07",
    "12.08",
    "12.09",
    "12.10",
    "12.11",
    "13.00",
    "13.01",
    "13.02",
    "13.04",
    "13.05",
    "13.06",
    "13.08",
    "13.09",
    "13.10",
    "13.11",
    "china-13.11",
];

pub(crate) fn release(branch: &str) -> Option<&str> {
    let v = branch.strip_prefix(PREFIX)?;
    (LEGACY.contains(&v) || MODERN.contains(&v)).then_some(v)
}

fn version(f: &mut Fields<'_>) -> Result<ReplayVersion, Error> {
    Ok(ReplayVersion {
        major: f.u16("replay version major")?,
        minor: f.u16("replay version minor")?,
        patch: f.u16("replay version patch")?,
        changelist: f.word("replay version changelist")?,
        branch: f.text("replay version branch")?,
    })
}

/// Parse a Header payload, excluding the outer chunk header. The optional
/// extension is text only if it contains one complete NUL-terminated UTF-8
/// string. Never retry a malformed modern extension as a legacy header.
pub fn parse_replay_header(bytes: &[u8]) -> Result<ReplayHeader, Error> {
    parse_header(Cow::Borrowed(bytes))
}

pub(crate) fn parse_header(payload: Cow<'_, [u8]>) -> Result<ReplayHeader, Error> {
    let mut f = Fields::new(&payload);
    let magic = f.word("network magic")?;
    if magic != NETWORK_MAGIC {
        return Err(Error::NetworkMagicMismatch { actual: magic });
    }
    let network_version = f.word("network version")?;
    if network_version != 19 {
        return Err(Error::UnexpectedNetworkVersion {
            actual: network_version,
        });
    }
    let custom_versions = network_versions(&mut f)?;
    let network_checksum = f.word("network checksum")?;
    let engine_network_protocol_version = f.word("engine net proto version")?;
    if engine_network_protocol_version != 32 {
        return Err(Error::UnexpectedEngineNetProtoVersion {
            actual: engine_network_protocol_version,
        });
    }
    let game_network_protocol_version = f.word("game net proto version")?;
    let guid = f.guid()?;
    let replay_version = version(&mut f)?;
    let legacy = replay_version
        .branch
        .strip_prefix(PREFIX)
        .is_some_and(|v| LEGACY.contains(&v));
    let valorant_header_extension_raw = if legacy {
        None
    } else {
        let len = f.word("valorant skip byte count")?;
        Some(f.bytes(len as usize)?.to_vec())
    };
    let valorant_header_extension = valorant_header_extension_raw
        .as_deref()
        .and_then(|bytes| std::ffi::CStr::from_bytes_with_nul(bytes).ok())
        .and_then(|s| s.to_str().ok())
        .map(str::to_owned);
    let ue4_version = f.word("UE4 version")?;
    let ue5_version = f.word("UE5 version")?;
    let package_version_license = f.word("package version license")?;
    let levels = f.count("level names count", "level names and times", 1024)?;
    let mut level_names_and_times = Vec::with_capacity(levels);
    for _ in 0..levels {
        level_names_and_times.push((f.text("level name")?, f.word("level time")?));
    }
    let flags = f.word("flags")?;
    let count = f.count("game specific data count", "game specific data", 128)?;
    // A single UTF-8 entry can occupy nearly the entire header. Validate
    // it in place, then keep the I/O buffer instead of allocating a second
    // copy. At most one entry qualifies and we retain under 4 KiB of slack.
    const SPARE: usize = 4096;
    let threshold = match &payload {
        Cow::Owned(bytes) if bytes.capacity() >= SPARE * 2 => bytes.capacity() - SPARE,
        _ => usize::MAX,
    };
    let mut reuse = None;
    let mut game_specific_data = Vec::with_capacity(count);
    for index in 0..count {
        let start = f.used() + 4; // Past the FString length word.
        let text = f.text_cow("game specific data entry")?;
        if matches!(text, Cow::Borrowed(_)) && text.len() > threshold {
            reuse = Some((index, start, text.len()));
            game_specific_data.push(String::new());
        } else {
            game_specific_data.push(text.into_owned());
        }
    }
    let mut header = ReplayHeader {
        network_version,
        custom_versions,
        network_checksum,
        engine_network_protocol_version,
        game_network_protocol_version,
        guid,
        replay_version,
        valorant_header_extension_raw,
        valorant_header_extension,
        ue4_version,
        ue5_version,
        package_version_license,
        level_names_and_times,
        flags,
        game_specific_data,
        min_record_hz: f.float("min record hz")?,
        max_record_hz: f.float("max record hz")?,
        frame_limit_in_ms: f.float("frame limit")?,
        checkpoint_limit_in_ms: f.float("checkpoint limit")?,
        platform: f.text("platform")?,
        build_config: f.byte()?,
        build_target_type: f.byte()?,
        consumed_bytes: f.used(),
        trailing_bytes: f.left(),
    };
    if let (Some((index, start, len)), Cow::Owned(mut bytes)) = (reuse, payload) {
        bytes.copy_within(start..start + len, 0);
        bytes.truncate(len);
        header.game_specific_data[index] = String::from_utf8(bytes).expect("validated UTF-8 field");
    }
    Ok(header)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buffered_header_keeps_only_a_dominant_string() {
        let value = "a\0\u{2603}".repeat(5000);
        let mut bytes = vrf_testkit::Header {
            game_data: vec!["one", &value, "three"],
            ..Default::default()
        }
        .payload();
        for reuse in [true, false] {
            let buf = bytes.clone();
            let ptr = buf.as_ptr();
            let header = parse_header(Cow::Owned(buf)).unwrap();
            assert_eq!(header, parse_replay_header(&bytes).unwrap());
            let text = &header.game_specific_data[1];
            assert_eq!(text, &value);
            assert_eq!(text.as_ptr() == ptr, reuse);
            bytes.extend([0; 4096]);
        }
    }
}

//! `inspect` subcommand -- print replay info, header, and chunk summary: as
//! text (the default, whose lines scripts read) or, with `--json`, as one JSON
//! document carrying every header and info field the container parses.

use std::fmt::Write;
use std::io::{self, Write as _};
use std::path::Path;

use vrf_container::{ChunkType, Preamble};

use crate::error::CliError;
use crate::json::{Hex, Object, Optional, ascii};
use crate::reader_input::FileInput;
use crate::terminal::safe;

fn friendly_name(value: &str, redact_identifiers: bool) -> &str {
    if redact_identifiers {
        "[redacted]"
    } else {
        value
    }
}

/// Header counts fit in the file length (at least eight bytes per chunk).
#[derive(Default)]
struct ChunkCounts {
    replay_data: u64,
    replay_data_bytes: u64,
    checkpoint: u64,
    event: u64,
    unknown: u64,
    header: u64,
}

impl ChunkCounts {
    fn record(&mut self, kind: ChunkType, size: usize) {
        match kind {
            ChunkType::ReplayData => {
                self.replay_data += 1;
                self.replay_data_bytes += size as u64;
            }
            ChunkType::Checkpoint => self.checkpoint += 1,
            ChunkType::Event => self.event += 1,
            ChunkType::Unknown(_) => self.unknown += 1,
            // After the one preamble read: no reader reads these.
            ChunkType::Header => self.header += 1,
        }
    }
}

fn count_chunks(input: FileInput) -> Result<ChunkCounts, CliError> {
    let mut counts = ChunkCounts::default();
    input.for_each_header(&mut |kind, size| counts.record(kind, size))?;
    Ok(counts)
}

pub fn run(path: &str, redact_identifiers: bool, json: bool) -> Result<(), CliError> {
    // The preamble and each chunk header are read from the file; no payload is.
    let (preamble, input) = FileInput::open(Path::new(path))?;
    let file_size = input.len();
    let mut out = io::stdout();
    if json {
        let counts = count_chunks(input)?;
        let text = inspect_json(&preamble, file_size, &counts, redact_identifiers);
        out.write_all(text.as_bytes())?;
        out.flush()?;
        return Ok(());
    }

    let info = &preamble.info;
    let header = &preamble.header;
    let ver = &header.replay_version;

    writeln!(out, "=== Replay Info ===")?;
    writeln!(out, "  File size:        {} bytes", input.len())?;
    writeln!(out, "  Duration:         {} ms", info.length_in_ms)?;
    writeln!(out, "  Compressed:       {}", info.compressed)?;
    writeln!(out, "  Encrypted:        {}", info.encrypted)?;
    writeln!(
        out,
        "  Friendly name:    {}",
        safe(friendly_name(&info.friendly_name, redact_identifiers))
    )?;

    writeln!(out)?;
    writeln!(out, "=== Header ===")?;
    writeln!(
        out,
        "  Replay version:   {}.{}.{} (changelist {})",
        ver.major, ver.minor, ver.patch, ver.changelist
    )?;
    writeln!(out, "  Branch:           {}", safe(&ver.branch))?;
    writeln!(out, "  Network version:  {}", header.network_version)?;
    writeln!(
        out,
        "  Engine net proto: {}",
        header.engine_network_protocol_version
    )?;
    writeln!(
        out,
        "  Game net proto:   {}",
        header.game_network_protocol_version
    )?;
    writeln!(out, "  Flags:            0x{:04X}", header.flags)?;
    writeln!(
        out,
        "    HasStreamingFixes:      {}",
        header.flags & vrf_frame::FLAG_HAS_STREAMING_FIXES != 0
    )?;
    writeln!(
        out,
        "    GameSpecificFrameData:  {}",
        header.flags & vrf_frame::FLAG_GAME_SPECIFIC_FRAME_DATA != 0
    )?;
    writeln!(out, "  Platform:         {}", safe(&header.platform))?;
    writeln!(
        out,
        "  Levels:           {}",
        header.level_names_and_times.len()
    )?;

    writeln!(out)?;
    writeln!(out, "=== Chunks ===")?;
    let counts = count_chunks(input)?;
    let (replay_data_count, total_replay_data_bytes) =
        (counts.replay_data, counts.replay_data_bytes);
    let (checkpoint_count, event_count) = (counts.checkpoint, counts.event);
    let (unknown_count, header_count) = (counts.unknown, counts.header);

    writeln!(
        out,
        "  ReplayData:   {replay_data_count:>6} chunks ({total_replay_data_bytes} bytes)"
    )?;
    writeln!(out, "  Checkpoint:   {checkpoint_count:>6} chunks")?;
    writeln!(out, "  Event:        {event_count:>6} chunks")?;
    // Zero included, so a `ChunkType::from_raw` regression cannot hide.
    writeln!(out, "  Unknown:      {unknown_count:>6} chunks")?;
    writeln!(out, "  Header (extra):{header_count:>5} chunks")?;

    Ok(())
}

fn push_custom_versions(object: &mut Object<'_>, versions: &[([u32; 4], i32)]) {
    object.array("custom_versions", versions, |out, _, (guid, version)| {
        let _ = write!(
            out,
            "{{ \"guid\": [{}, {}, {}, {}], \"version\": {version} }}",
            guid[0], guid[1], guid[2], guid[3]
        );
    });
}

/// In redacted JSON the friendly name, timestamp and session GUID are null.
/// Custom-version GUIDs identify formats. Game-specific data can contain
/// match rosters, so only byte lengths are listed in either mode.
fn inspect_json(
    preamble: &Preamble,
    file_size: u64,
    counts: &ChunkCounts,
    redact_identifiers: bool,
) -> String {
    let (info, header) = (&preamble.info, &preamble.header);
    let ver = &header.replay_version;
    let mut text = String::with_capacity(4096);
    let mut doc = Object::begin(&mut text, 0);
    doc.add("file_size_bytes", file_size);
    doc.object("replay_info", |info_object| {
        let friendly = (!redact_identifiers).then(|| ascii(&info.friendly_name));
        info_object
            .add("length_in_ms", info.length_in_ms)
            .add("network_version", info.network_version)
            .add("changelist", info.changelist)
            .add("friendly_name", Optional(friendly))
            .add("is_live", info.is_live)
            .add(
                "timestamp_ticks",
                Optional((!redact_identifiers).then_some(info.timestamp)),
            )
            .add("compressed", info.compressed)
            .add("encrypted", info.encrypted)
            .add("encryption_key_bytes", info.encryption_key.len());
        push_custom_versions(info_object, &info.custom_versions);
    });
    doc.object("header", |h| {
        h.add("network_version", header.network_version)
            .add("network_checksum", header.network_checksum)
            .add(
                "engine_network_protocol_version",
                header.engine_network_protocol_version,
            )
            .add(
                "game_network_protocol_version",
                header.game_network_protocol_version,
            )
            .guid((!redact_identifiers).then_some(header.guid))
            .add(
                "replay_version",
                format_args!(
                    "{{ \"major\": {}, \"minor\": {}, \"patch\": {}, \"changelist\": {}, \
                     \"branch\": {} }}",
                    ver.major,
                    ver.minor,
                    ver.patch,
                    ver.changelist,
                    ascii(&ver.branch)
                ),
            )
            .add("ue4_version", header.ue4_version)
            .add("ue5_version", header.ue5_version)
            .add("package_version_license", header.package_version_license)
            .add("flags", header.flags)
            .add("platform", ascii(&header.platform))
            .add("build_config", header.build_config)
            .add("build_target_type", header.build_target_type)
            .add("trailing_bytes", header.trailing_bytes);
        h.recording_limits(header);
        push_custom_versions(h, &header.custom_versions);
        // Both forms of the 12.06+ extension: the text when it is exactly one
        // NUL-terminated string, and the bytes always (null for the legacy layout, which
        // has no extension).
        h.add(
            "valorant_header_extension",
            Optional(header.valorant_header_extension.as_deref().map(ascii)),
        )
        .add(
            "valorant_header_extension_hex",
            Optional(header.valorant_header_extension_raw.as_deref().map(Hex)),
        );
        h.levels(header, ascii);
        h.array(
            "game_specific_data_lengths",
            &header.game_specific_data,
            |out, _, entry| {
                let _ = write!(out, "{}", entry.len());
            },
        );
    });
    doc.object("chunks", |c| {
        c.add(
            "replay_data",
            format_args!(
                "{{ \"count\": {}, \"bytes\": {} }}",
                counts.replay_data, counts.replay_data_bytes
            ),
        )
        .add("checkpoint", counts.checkpoint)
        .add("event", counts.event)
        .add("unknown", counts.unknown)
        .add("header_extra", counts.header);
    });
    doc.finish();
    text.push('\n');
    text
}

#[cfg(test)]
mod tests {
    use super::{ChunkCounts, ChunkType, friendly_name};

    #[test]
    fn file_chunk_counts_can_cross_the_u32_boundary() {
        // A file can hold more than u32::MAX eight-byte headers. Seed
        // the counters just before the boundary to avoid a 32 GiB fixture.
        let mut counts = ChunkCounts {
            replay_data: u32::MAX.into(),
            replay_data_bytes: 0,
            checkpoint: u32::MAX.into(),
            event: u32::MAX.into(),
            unknown: u32::MAX.into(),
            header: u32::MAX.into(),
        };
        for kind in 0..=4 {
            counts.record(ChunkType::from_raw(kind), 0);
        }
        assert_eq!(counts.replay_data_bytes, 0);
        for count in [
            counts.replay_data,
            counts.checkpoint,
            counts.event,
            counts.unknown,
            counts.header,
        ] {
            assert_eq!(count, 1 << 32);
        }
    }

    #[test]
    fn redaction_never_returns_the_replay_value() {
        let private = "identity-bearing replay label";
        let shown = friendly_name(private, true);
        assert_eq!(shown, "[redacted]");
        assert!(!shown.contains(private));
    }

    #[test]
    fn default_output_remains_backward_compatible() {
        assert_eq!(friendly_name("ordinary label", false), "ordinary label");
    }
}

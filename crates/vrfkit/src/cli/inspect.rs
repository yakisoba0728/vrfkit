#![forbid(unsafe_code)]

use super::json::Document;
use crate::command::{open, safe};
use crate::{ChunkType, CommandError, Preamble, ReplayFile, ReplayHeader, ReplayInfo};
use std::fmt::Write as _;
use std::io::{self, Write};
use std::path::Path;
use vrf_base::json::{Hex, Optional, ascii, finite};
use vrf_net::{FLAG_GAME_SPECIFIC_FRAME_DATA, FLAG_HAS_STREAMING_FIXES};

#[derive(Default)]
struct Chunks {
    data: u64,
    bytes: u64,
    checkpoints: u64,
    events: u64,
    unknown: u64,
    extra_headers: u64,
}

fn count(input: ReplayFile) -> Result<Chunks, CommandError> {
    let mut totals = Chunks::default();
    input.for_each_header(|kind, size| match kind {
        ChunkType::Header => totals.extra_headers += 1,
        ChunkType::ReplayData => {
            totals.data += 1;
            totals.bytes += size as u64;
        }
        ChunkType::Checkpoint => totals.checkpoints += 1,
        ChunkType::Event => totals.events += 1,
        ChunkType::Unknown(_) => totals.unknown += 1,
    })?;
    Ok(totals)
}

pub(super) fn run(
    path: &Path,
    redact: bool,
    json: bool,
    out: &mut dyn Write,
) -> Result<(), CommandError> {
    let input = open(path)?;
    if json {
        let mut report = Document::new(4096);
        report.add("file_size_bytes", input.len());
        report.object("replay_info", |d| info(d, &input.metadata().info, redact));
        report.object("header", |d| header(d, &input.metadata().header, redact));
        let chunks = count(input)?;
        report.object("chunks", |d| {
            d.add(
                "replay_data",
                format_args!(
                    "{{ \"count\": {}, \"bytes\": {} }}",
                    chunks.data, chunks.bytes
                ),
            );
            d.add("checkpoint", chunks.checkpoints);
            d.add("event", chunks.events);
            d.add("unknown", chunks.unknown);
            d.add("header_extra", chunks.extra_headers);
        });
        out.write_all(report.finish().as_bytes())?;
        out.flush()?;
        return Ok(());
    }

    // Only the unredacted text command exposes a prefix on a late failure.
    let mut prefix = Vec::new();
    text_header(&mut prefix, input.metadata(), input.len(), redact)?;
    let result = count(input);
    if result.is_ok() || !redact {
        out.write_all(&prefix)?;
    }
    let chunks = result?;
    writeln!(
        out,
        "  ReplayData:   {:>6} chunks ({} bytes)",
        chunks.data, chunks.bytes
    )?;
    writeln!(out, "  Checkpoint:   {:>6} chunks", chunks.checkpoints)?;
    writeln!(out, "  Event:        {:>6} chunks", chunks.events)?;
    writeln!(out, "  Unknown:      {:>6} chunks", chunks.unknown)?;
    writeln!(out, "  Header (extra):{:>5} chunks", chunks.extra_headers)?;
    Ok(())
}

fn text_header(out: &mut dyn Write, pre: &Preamble, size: u64, hide: bool) -> io::Result<()> {
    let i = &pre.info;
    let h = &pre.header;
    let v = &h.replay_version;
    let name = if hide { "[redacted]" } else { &i.friendly_name };
    writeln!(out, "=== Replay Info ===")?;
    writeln!(out, "  File size:        {size} bytes")?;
    writeln!(out, "  Duration:         {} ms", i.length_in_ms)?;
    writeln!(out, "  Compressed:       {}", i.compressed)?;
    writeln!(out, "  Encrypted:        {}", i.encrypted)?;
    writeln!(out, "  Friendly name:    {}", safe(name))?;
    writeln!(out, "\n=== Header ===")?;
    writeln!(
        out,
        "  Replay version:   {}.{}.{} (changelist {})",
        v.major, v.minor, v.patch, v.changelist
    )?;
    writeln!(out, "  Branch:           {}", safe(&v.branch))?;
    writeln!(out, "  Network version:  {}", h.network_version)?;
    writeln!(
        out,
        "  Engine net proto: {}",
        h.engine_network_protocol_version
    )?;
    writeln!(
        out,
        "  Game net proto:   {}",
        h.game_network_protocol_version
    )?;
    writeln!(out, "  Flags:            0x{:04X}", h.flags)?;
    writeln!(
        out,
        "    HasStreamingFixes:      {}",
        h.flags & FLAG_HAS_STREAMING_FIXES != 0
    )?;
    writeln!(
        out,
        "    GameSpecificFrameData:  {}",
        h.flags & FLAG_GAME_SPECIFIC_FRAME_DATA != 0
    )?;
    writeln!(out, "  Platform:         {}", safe(&h.platform))?;
    writeln!(out, "  Levels:           {}", h.level_names_and_times.len())?;
    writeln!(out, "\n=== Chunks ===")
}

fn guid(out: &mut String, [a, b, c, d]: [u32; 4]) {
    write!(out, "[{a}, {b}, {c}, {d}]").unwrap();
}

fn versions(doc: &mut Document, data: &[([u32; 4], i32)]) {
    doc.array("custom_versions", data, |s, &(words, version)| {
        s.push_str("{ \"guid\": ");
        guid(s, words);
        write!(s, ", \"version\": {version} }}").unwrap();
    });
}

fn info(doc: &mut Document, data: &ReplayInfo, hide: bool) {
    doc.add("length_in_ms", data.length_in_ms);
    doc.add("network_version", data.network_version);
    doc.add("changelist", data.changelist);
    doc.optional(
        "friendly_name",
        Optional((!hide).then(|| ascii(&data.friendly_name))),
    );
    doc.add("is_live", data.is_live);
    doc.optional(
        "timestamp_ticks",
        Optional((!hide).then_some(data.timestamp)),
    );
    doc.add("compressed", data.compressed);
    doc.add("encrypted", data.encrypted);
    doc.add("encryption_key_bytes", data.encryption_key.len());
    versions(doc, &data.custom_versions);
}

fn header(doc: &mut Document, data: &ReplayHeader, hide: bool) {
    let v = &data.replay_version;
    doc.add("network_version", data.network_version);
    doc.add("network_checksum", data.network_checksum);
    doc.add(
        "engine_network_protocol_version",
        data.engine_network_protocol_version,
    );
    doc.add(
        "game_network_protocol_version",
        data.game_network_protocol_version,
    );
    if hide {
        doc.key("guid").push_str("null");
    } else {
        guid(doc.key("guid"), data.guid);
    }
    doc.add(
        "replay_version",
        format_args!(
            "{{ \"major\": {}, \"minor\": {}, \"patch\": {}, \"changelist\": {}, \"branch\": {} }}",
            v.major,
            v.minor,
            v.patch,
            v.changelist,
            ascii(&v.branch),
        ),
    );
    doc.add("ue4_version", data.ue4_version);
    doc.add("ue5_version", data.ue5_version);
    doc.add("package_version_license", data.package_version_license);
    doc.add("flags", data.flags);
    doc.add("platform", ascii(&data.platform));
    doc.add("build_config", data.build_config);
    doc.add("build_target_type", data.build_target_type);
    doc.add("trailing_bytes", data.trailing_bytes);
    doc.optional("min_record_hz", finite(data.min_record_hz));
    doc.optional("max_record_hz", finite(data.max_record_hz));
    doc.optional("frame_limit_in_ms", finite(data.frame_limit_in_ms));
    doc.optional(
        "checkpoint_limit_in_ms",
        finite(data.checkpoint_limit_in_ms),
    );
    versions(doc, &data.custom_versions);
    doc.optional(
        "valorant_header_extension",
        Optional(data.valorant_header_extension.as_deref().map(ascii)),
    );
    doc.optional(
        "valorant_header_extension_hex",
        Optional(data.valorant_header_extension_raw.as_deref().map(Hex)),
    );
    doc.array(
        "level_names_and_times",
        &data.level_names_and_times,
        |s, (name, time)| {
            write!(s, "{{ \"name\": {}, \"time_ms\": {time} }}", ascii(name)).unwrap();
        },
    );
    // Roster data is never part of inspect, even in private mode.
    doc.array(
        "game_specific_data_lengths",
        &data.game_specific_data,
        |s, value| {
            write!(s, "{}", value.len()).unwrap();
        },
    );
}

#![forbid(unsafe_code)]

use super::json::{Document, hex, quoted, signed, unsigned};
use crate::command::{open, safe};
use crate::{ChunkType, CommandError, Preamble, ReplayFile, ReplayHeader, ReplayInfo};
use std::io::{self, Write};
use std::path::Path;
use vrf_base::json::finite;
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
        report.uint("file_size_bytes", input.len());
        report.object("replay_info", |d| info(d, &input.metadata().info, redact));
        report.object("header", |d| header(d, &input.metadata().header, redact));
        let chunks = count(input)?;
        report.object("chunks", |d| {
            let text = d.key("replay_data");
            text.push_str("{ \"count\": ");
            unsigned(text, chunks.data);
            text.push_str(", \"bytes\": ");
            unsigned(text, chunks.bytes);
            text.push_str(" }");
            d.uint("checkpoint", chunks.checkpoints);
            d.uint("event", chunks.events);
            d.uint("unknown", chunks.unknown);
            d.uint("header_extra", chunks.extra_headers);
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

fn guid(out: &mut String, words: [u32; 4]) {
    out.push('[');
    for (i, word) in words.into_iter().enumerate() {
        if i != 0 {
            out.push_str(", ");
        }
        unsigned(out, word.into());
    }
    out.push(']');
}

fn versions(doc: &mut Document, data: &[([u32; 4], i32)]) {
    doc.array("custom_versions", data, |s, &(words, version)| {
        s.push_str("{ \"guid\": ");
        guid(s, words);
        s.push_str(", \"version\": ");
        signed(s, version.into());
        s.push_str(" }");
    });
}

fn info(doc: &mut Document, data: &ReplayInfo, hide: bool) {
    signed(doc.key("length_in_ms"), data.length_in_ms.into());
    doc.uint("network_version", data.network_version);
    doc.uint("changelist", data.changelist);
    doc.optional(
        "friendly_name",
        (!hide).then_some(data.friendly_name.as_str()),
        quoted,
    );
    doc.boolean("is_live", data.is_live);
    doc.optional("timestamp_ticks", (!hide).then_some(data.timestamp), signed);
    doc.boolean("compressed", data.compressed);
    doc.boolean("encrypted", data.encrypted);
    doc.uint("encryption_key_bytes", data.encryption_key.len() as u64);
    versions(doc, &data.custom_versions);
}

fn rate(doc: &mut Document, key: &'static str, value: f32) {
    // Whole rates and frame limits have the same spelling as short
    // integers. Keep the float formatter off that startup path. Compare
    // bits so negative zero still uses the original representation.
    let integer = value as i16;
    if f32::from(integer).to_bits() == value.to_bits() {
        signed(doc.key(key), integer.into());
    } else {
        doc.add(key, finite(value));
    }
}

fn header(doc: &mut Document, data: &ReplayHeader, hide: bool) {
    let v = &data.replay_version;
    doc.uint("network_version", data.network_version);
    doc.uint("network_checksum", data.network_checksum);
    doc.uint(
        "engine_network_protocol_version",
        data.engine_network_protocol_version,
    );
    doc.uint(
        "game_network_protocol_version",
        data.game_network_protocol_version,
    );
    doc.optional("guid", (!hide).then_some(data.guid), guid);
    let version = doc.key("replay_version");
    version.push_str("{ \"major\": ");
    unsigned(version, v.major.into());
    version.push_str(", \"minor\": ");
    unsigned(version, v.minor.into());
    version.push_str(", \"patch\": ");
    unsigned(version, v.patch.into());
    version.push_str(", \"changelist\": ");
    unsigned(version, v.changelist.into());
    version.push_str(", \"branch\": ");
    quoted(version, &v.branch);
    version.push_str(" }");
    doc.uint("ue4_version", data.ue4_version);
    doc.uint("ue5_version", data.ue5_version);
    doc.uint("package_version_license", data.package_version_license);
    doc.uint("flags", data.flags);
    quoted(doc.key("platform"), &data.platform);
    doc.uint("build_config", data.build_config);
    doc.uint("build_target_type", data.build_target_type);
    doc.uint("trailing_bytes", data.trailing_bytes as u64);
    rate(doc, "min_record_hz", data.min_record_hz);
    rate(doc, "max_record_hz", data.max_record_hz);
    rate(doc, "frame_limit_in_ms", data.frame_limit_in_ms);
    rate(doc, "checkpoint_limit_in_ms", data.checkpoint_limit_in_ms);
    versions(doc, &data.custom_versions);
    doc.optional(
        "valorant_header_extension",
        data.valorant_header_extension.as_deref(),
        quoted,
    );
    doc.optional(
        "valorant_header_extension_hex",
        data.valorant_header_extension_raw.as_deref(),
        hex,
    );
    doc.array(
        "level_names_and_times",
        &data.level_names_and_times,
        |s, (name, time)| {
            s.push_str("{ \"name\": ");
            quoted(s, name);
            s.push_str(", \"time_ms\": ");
            unsigned(s, (*time).into());
            s.push_str(" }");
        },
    );
    // Roster data is never part of inspect, even in private mode.
    doc.array(
        "game_specific_data_lengths",
        &data.game_specific_data,
        |s, value| {
            unsigned(s, value.len() as u64);
        },
    );
}

#[cfg(test)]
#[test]
fn header_rates_keep_float_spelling_at_integer_boundaries() {
    for value in [
        f32::NEG_INFINITY,
        -32769.0,
        -32768.0,
        -0.0,
        0.0,
        f32::from_bits(1),
        59.94,
        60.0,
        32767.0,
        32768.0,
        f32::MAX,
        f32::INFINITY,
        f32::NAN,
    ] {
        let mut doc = Document::new(32);
        rate(&mut doc, "rate", value);
        let mut expected = Document::new(32);
        expected.add("rate", finite(value));
        assert_eq!(doc.finish(), expected.finish());
    }
}

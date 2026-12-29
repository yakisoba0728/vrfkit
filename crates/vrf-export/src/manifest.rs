#![forbid(unsafe_code)]

//! A streaming manifest for a completed export. This intentionally contains
//! original source metadata and identity observations. Treat it as private.

mod prior;
mod quality;

use std::fmt::{self, Display};
use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::Path;

use vrf_base::json::{Optional, finite, verbatim};
use vrf_container::Preamble;
use vrf_net::NetStats;
use vrf_records::Registry;

use crate::TableStats;
pub use prior::check_prior;
pub use quality::{CheckpointStats, RunStats, SINK_COUNTERS, SinkStats};

/// Workspace producer version. The 0.9.0 JSON format has no version member
/// for the exporter. replay_version belongs to the input header.
pub const PRODUCER_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Main-stream player state and distinct nonzero bodies, latest write last.
pub struct Player<'a> {
    pub actor_net_guid: u32,
    pub subject: Option<&'a str>,
    pub character_net_guids: &'a [u32],
}

/// Assemble after closing all tables. The caller supplies the decoder's
/// final registry and network counters, never an entire private summary.
pub struct Manifest<'a> {
    pub source_file: &'a str,
    pub source_size_bytes: u64,
    pub preamble: &'a Preamble,
    pub registry: &'a Registry,
    pub network: &'a NetStats,
    pub tables: &'a TableStats,
    /// Resolved subjects in ascending player-state GUID order.
    pub players: &'a [Player<'a>],
    pub run: RunStats,
    /// Serialized only when the table receipts include a checkpoint pass.
    pub checkpoints: CheckpointStats,
}

impl<'a> Manifest<'a> {
    /// Fill the run, checkpoint counters and players before writing.
    pub fn new(
        source_file: &'a str,
        source_size_bytes: u64,
        preamble: &'a Preamble,
        registry: &'a Registry,
        network: &'a NetStats,
        tables: &'a TableStats,
    ) -> Self {
        Self {
            source_file,
            source_size_bytes,
            preamble,
            registry,
            network,
            tables,
            players: &[],
            run: RunStats {
                packets: network.packets,
                ..Default::default()
            },
            checkpoints: CheckpointStats::default(),
        }
    }

    /// Create the caller's staged manifest without overwriting any file.
    /// Flush and sync the original handle before returning.
    pub fn write_file(&self, path: &Path) -> io::Result<()> {
        let file = File::create_new(path)?;
        let mut out = BufWriter::with_capacity(64 << 10, &file);
        self.write_json(&mut out)?;
        out.flush()?;
        file.sync_all()
    }

    /// Stream a single UTF-8 document with two-space indentation and one LF.
    pub fn write_json(&self, out: &mut dyn Write) -> io::Result<()> {
        object(out, 0, |root| {
            self.source(root)?;
            self.counts(root)?;
            root.nested("quality", |quality| self.quality(quality))?;
            root.array("players", self.players, |out, _, player| {
                let bodies = player.character_net_guids;
                write!(
                    out,
                    "{{ \"actor_net_guid\": {}, \"subject\": {}, \"character_net_guid\": {}, \
                     \"character_net_guids\": {} }}",
                    player.actor_net_guid,
                    Optional(player.subject.map(verbatim)),
                    Optional(bodies.last()),
                    Numbers(bodies),
                )
            })?;
            let registry = self.registry;
            root.put("dropped_field_exports", registry.dropped_field_exports())?;
            root.put("replaced_export_groups", registry.replaced_export_groups())?;
            root.put("renamed_field_exports", registry.renamed_field_exports())?;
            root.array(
                "net_field_export_groups",
                registry.groups(),
                |out, level, group| {
                    object(out, level, |item| {
                        item.put("path", verbatim(&group.path))?;
                        item.put("path_name_index", group.path_name_index)?;
                        item.array("fields", group.populated_fields(), |out, _, field| {
                            write!(
                                out,
                                "{{ \"handle\": {}, \"name\": {}, \"compatible_checksum\": {} }}",
                                field.handle,
                                verbatim(&field.name),
                                field.compatible_checksum,
                            )
                        })
                    })
                },
            )
        })?;
        out.write_all(b"\n")
    }

    fn source(&self, doc: &mut Object<'_>) -> io::Result<()> {
        let info = &self.preamble.info;
        let header = &self.preamble.header;
        let version = &header.replay_version;
        doc.put("source_file", verbatim(self.source_file))?;
        doc.put("source_size_bytes", self.source_size_bytes)?;
        doc.put("replay_build", verbatim(&version.branch))?;
        doc.put(
            "replay_version",
            format_args!("\"{}.{}.{}\"", version.major, version.minor, version.patch),
        )?;
        doc.put("replay_changelist", version.changelist)?;
        doc.put("duration_ms", info.length_in_ms)?;
        doc.put("elapsed_ms", self.run.elapsed.as_millis())?;
        doc.put("friendly_name", verbatim(&info.friendly_name))?;
        doc.put("is_live", info.is_live)?;
        doc.put("compressed", info.compressed)?;
        doc.put("encrypted", info.encrypted)?;
        doc.put("timestamp_ticks", info.timestamp)?;
        doc.put("info_network_version", info.network_version)?;
        doc.put("header_network_version", header.network_version)?;
        doc.put(
            "engine_network_protocol_version",
            header.engine_network_protocol_version,
        )?;
        doc.put("network_checksum", header.network_checksum)?;
        doc.put(
            "game_network_protocol_version",
            header.game_network_protocol_version,
        )?;
        doc.put("custom_version_count", header.custom_versions.len())?;
        doc.put("info_custom_version_count", info.custom_versions.len())?;
        doc.put(
            "valorant_header_extension",
            Optional(header.valorant_header_extension.as_deref().map(verbatim)),
        )?;
        doc.put("guid", Numbers(&header.guid))?;
        doc.put("ue4_version", header.ue4_version)?;
        doc.put("ue5_version", header.ue5_version)?;
        doc.put("package_version_license", header.package_version_license)?;
        doc.put("flags", header.flags)?;
        doc.put("platform", verbatim(&header.platform))?;
        doc.put("build_config", header.build_config)?;
        doc.put("build_target_type", header.build_target_type)?;
        doc.put("header_trailing_bytes", header.trailing_bytes)?;
        doc.put("min_record_hz", finite(header.min_record_hz))?;
        doc.put("max_record_hz", finite(header.max_record_hz))?;
        doc.put("frame_limit_in_ms", finite(header.frame_limit_in_ms))?;
        doc.put(
            "checkpoint_limit_in_ms",
            finite(header.checkpoint_limit_in_ms),
        )?;
        doc.array(
            "level_names_and_times",
            &header.level_names_and_times,
            |out, _, (name, time)| {
                write!(
                    out,
                    "{{ \"name\": {}, \"time_ms\": {time} }}",
                    verbatim(name)
                )
            },
        )?;
        // Embedded JSON is an opaque string. Parsing it can reorder keys,
        // lose duplicate members, and change number spellings.
        doc.array(
            "game_specific_data",
            &header.game_specific_data,
            |out, _, text| write!(out, "{}", verbatim(text)),
        )
    }
}

struct Numbers<'a>(&'a [u32]);

impl Display for Numbers<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[")?;
        let mut separator = "";
        for n in self.0 {
            write!(f, "{separator}{n}")?;
            separator = ", ";
        }
        f.write_str("]")
    }
}

/// All keys are internal constants. String values use vrf_base::json.
struct Object<'a> {
    out: &'a mut dyn Write,
    depth: usize,
    separator: &'static str,
}

fn indent(out: &mut dyn Write, depth: usize) -> io::Result<()> {
    out.write_all(&b"\n                "[..1 + 2 * depth])
}

fn object(
    out: &mut dyn Write,
    depth: usize,
    fill: impl FnOnce(&mut Object<'_>) -> io::Result<()>,
) -> io::Result<()> {
    out.write_all(b"{")?;
    fill(&mut Object {
        out,
        depth,
        separator: "",
    })?;
    indent(out, depth)?;
    out.write_all(b"}")
}

impl Object<'_> {
    fn key(&mut self, name: impl Display) -> io::Result<()> {
        self.out.write_all(self.separator.as_bytes())?;
        self.separator = ",";
        indent(self.out, self.depth + 1)?;
        write!(self.out, "\"{name}\": ")
    }

    fn put(&mut self, name: impl Display, value: impl Display) -> io::Result<()> {
        self.key(name)?;
        write!(self.out, "{value}")
    }

    fn nested(
        &mut self,
        name: &str,
        fill: impl FnOnce(&mut Object<'_>) -> io::Result<()>,
    ) -> io::Result<()> {
        self.key(name)?;
        object(self.out, self.depth + 1, fill)
    }

    fn array<T>(
        &mut self,
        name: &str,
        items: impl IntoIterator<Item = T>,
        mut element: impl FnMut(&mut dyn Write, usize, T) -> io::Result<()>,
    ) -> io::Result<()> {
        self.key(name)?;
        self.out.write_all(b"[")?;
        let mut first = true;
        for item in items {
            if !first {
                self.out.write_all(b",")?;
            }
            first = false;
            indent(self.out, self.depth + 2)?;
            element(self.out, self.depth + 2, item)?;
        }
        if !first {
            indent(self.out, self.depth + 1)?;
        }
        self.out.write_all(b"]")
    }
}

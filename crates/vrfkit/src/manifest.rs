//! Hand-rolled output for manifest.json, one member per line, written
//! straight into one buffer by [`Object`] and [`crate::json::write_array`].
//!
//! The header's game-specific data entries are JSON documents themselves (entry
//! 1 is a match roster of ~200 KB). They are emitted as
//! JSON strings, never parsed and re-serialised, which could silently alter
//! number formatting, key order or duplicate keys; a consumer recovers the
//! object with one nested parse.

use std::fmt::Write;
use std::fs;
use std::io::{self, BufReader, Read as _, Write as _};
use std::path::Path;

use vrf_container::Preamble;
use vrf_decode::OverlayErrorReport;
use vrf_frame::FrameSkips;
use vrf_net::stats::NetStats;
use vrf_schema::NetGuidCache;

use crate::driver::RunTotals;
use crate::driver::checkpoints::CheckpointStats;
use crate::error::{CliError, io_at};
use crate::json::{Object, Optional, verbatim};
use crate::sink::{ExportStats, PlayerIdentity};

/// Every run-level value needed to judge whether the published tables are
/// complete and how much typed decoding fell back to preserved raw data.
pub(crate) struct ManifestQuality<'a> {
    pub run: &'a RunTotals,
    pub net: &'a NetStats,
    pub error_report: &'a OverlayErrorReport,
    pub checkpoints: Option<&'a CheckpointStats>,
}

pub fn write_manifest(
    path: &Path,
    source_file: &str,
    file_size: usize,
    preamble: &Preamble,
    cache: &NetGuidCache,
    players: &[(u32, &PlayerIdentity)],
    quality: &ManifestQuality<'_>,
) -> Result<(), CliError> {
    let stats = quality.net;
    let header = &preamble.header;
    let ver = &header.replay_version;
    let info = &preamble.info;

    let mut text = String::with_capacity(1 << 16);
    let mut doc = Object::begin(&mut text, 0);
    // The first six keys are read by tools/to_valplay_bundle.py; keep their
    // names and types stable.
    doc.add("source_file", verbatim(source_file))
        .add("source_size_bytes", file_size)
        .add("replay_build", verbatim(&ver.branch))
        .add(
            "replay_version",
            format_args!("\"{}.{}.{}\"", ver.major, ver.minor, ver.patch),
        )
        .add("replay_changelist", ver.changelist)
        .add("duration_ms", info.length_in_ms)
        .add("elapsed_ms", quality.run.elapsed.as_millis())
        .add("friendly_name", verbatim(&info.friendly_name))
        .add("is_live", info.is_live)
        .add("compressed", info.compressed)
        .add("encrypted", info.encrypted)
        // Unreal FDateTime ticks (100 ns since 0001-01-01, not FILETIME's
        // 1601), raw: the wire records no timezone.
        .add("timestamp_ticks", info.timestamp)
        // The info section's unvalidated copy.
        .add("info_network_version", info.network_version)
        // The header's own, validated copies (19 and 32): the unvalidated
        // `info_network_version` above is the one that differs between builds.
        .add("header_network_version", header.network_version)
        .add(
            "engine_network_protocol_version",
            header.engine_network_protocol_version,
        )
        .add("network_checksum", header.network_checksum)
        .add(
            "game_network_protocol_version",
            header.game_network_protocol_version,
        )
        // Entries in the two custom-version tables; the entries themselves
        // are `vrfkit inspect --json`'s.
        .add("custom_version_count", header.custom_versions.len())
        .add("info_custom_version_count", info.custom_versions.len())
        // The 12.06+ extension text; null for the legacy layout, and for an
        // extension that is not exactly one NUL-terminated string.
        .add(
            "valorant_header_extension",
            Optional(header.valorant_header_extension.as_deref().map(verbatim)),
        )
        .guid(Some(header.guid))
        .add("ue4_version", header.ue4_version)
        .add("ue5_version", header.ue5_version)
        .add("package_version_license", header.package_version_license)
        .add("flags", header.flags)
        .add("platform", verbatim(&header.platform))
        .add("build_config", header.build_config)
        .add("build_target_type", header.build_target_type)
        // Expected zero; see `ReplayHeader::trailing_bytes`.
        .add("header_trailing_bytes", header.trailing_bytes);
    doc.recording_limits(header);
    doc.levels(header, verbatim);
    // After the scalars, so the readable metadata precedes the large blob.
    doc.array(
        "game_specific_data",
        header.game_specific_data.iter(),
        |out, _, entry| {
            let _ = write!(out, "{}", verbatim(entry));
        },
    );

    doc.object("stats", |summary| {
        summary
            .add("packet_count", quality.run.total_packets)
            .add("bunch_count", stats.bunches)
            .add("malformed_packet_count", stats.malformed_packets)
            .add("partial_error_count", stats.partial_errors)
            .add("partial_fragments", stats.partial_fragments)
            .add("partial_completed", stats.partial_completed);
    });
    doc.object("counts", |counts| {
        counts
            .add("content_blocks", stats.content_blocks)
            .add("rep_layout_blocks", stats.rep_layout_blocks)
            .add("class_net_cache_blocks", stats.class_net_cache_blocks)
            .add("deleted_blocks", stats.deleted_blocks)
            .add("fields", stats.fields)
            .add("rpcs", stats.rpcs)
            .add("actor_opens", stats.actor_opens)
            .add("actor_closes", stats.actor_closes)
            .add("exported_guids", stats.exported_guids)
            .add("skipped_bits", stats.skipped_bits)
            .add("malformed_content_blocks", stats.malformed_content_blocks);
    });
    // Every loss and fallback counter, checkpoint pass included; `stats` and
    // `counts` above stay unchanged for the readers they already have.
    doc.object("quality", |out| write_quality(out, quality));

    doc.array("players", players.iter(), |out, _, &(guid, id)| {
        write_player(out, guid, id)
    });
    // Net-field exports the cache could not place (an out-of-range handle), and
    // declarations that renamed what later rows mean. Expected zero.
    doc.add("dropped_field_exports", cache.dropped_field_exports())
        .add("replaced_export_groups", cache.replaced_export_groups())
        .add("renamed_field_exports", cache.renamed_field_exports());
    doc.array(
        "net_field_export_groups",
        cache.groups().iter(),
        |out, level, group| {
            let mut object = Object::begin(out, level);
            object
                .add("path", verbatim(&group.path))
                .add("path_name_index", group.path_name_index);
            object.array("fields", group.populated_fields(), |out, _, field| {
                let _ = write!(
                    out,
                    "{{ \"handle\": {}, \"name\": {}, \"compatible_checksum\": {} }}",
                    field.handle,
                    verbatim(&field.name),
                    field.compatible_checksum
                );
            });
            object.finish();
        },
    );
    doc.finish();
    text.push('\n');

    fs::File::create_new(path)
        .and_then(|mut file| {
            file.write_all(text.as_bytes())?;
            file.sync_all()
        })
        .map_err(|error| io_at(path, error))?;
    Ok(())
}

/// Recognise output written by vrfkit before replacing an existing directory.
/// Parse the identifying keys and their types, ignoring the large bodies of
/// the group declarations and any new keys a different version may add.
pub(crate) fn check_prior(path: &Path) -> io::Result<()> {
    // A derived struct alone also accepts a positional JSON array. Require
    // objects so these named keys really were present in the document.
    struct Named<T>(T);
    impl<'de, T: serde::Deserialize<'de>> serde::Deserialize<'de> for Named<T> {
        fn deserialize<D: serde::Deserializer<'de>>(reader: D) -> Result<Self, D::Error> {
            struct ObjectVisitor<T>(std::marker::PhantomData<T>);
            impl<'de, T: serde::Deserialize<'de>> serde::de::Visitor<'de> for ObjectVisitor<T> {
                type Value = Named<T>;

                fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                    f.write_str("an object with vrfkit metadata")
                }

                fn visit_map<M: serde::de::MapAccess<'de>>(
                    self,
                    map: M,
                ) -> Result<Self::Value, M::Error> {
                    T::deserialize(serde::de::value::MapAccessDeserializer::new(map)).map(Named)
                }
            }
            reader.deserialize_map(ObjectVisitor(std::marker::PhantomData))
        }
    }

    #[derive(serde::Deserialize)]
    struct PriorExport {
        #[serde(rename = "source_file")]
        _source: String,
        #[serde(rename = "source_size_bytes")]
        _size: u64,
        #[serde(rename = "replay_build")]
        _build: String,
        #[serde(rename = "quality")]
        _quality: Named<PriorQuality>,
        #[serde(rename = "net_field_export_groups")]
        _groups: Vec<serde::de::IgnoredAny>,
    }
    #[derive(serde::Deserialize)]
    struct PriorQuality {
        #[serde(rename = "movement_rows")]
        _movement: u64,
    }

    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a regular file",
        ));
    }
    // Bound work on an unrelated file, including a single large JSON string.
    const LIMIT: u64 = 128 * 1024 * 1024;
    let too_large = || io::Error::new(io::ErrorKind::InvalidData, "manifest exceeds 128 MiB");
    if metadata.len() > LIMIT {
        return Err(too_large());
    }
    let mut file = fs::File::open(path)?.take(LIMIT + 1);
    serde_json::from_reader::<_, Named<PriorExport>>(BufReader::new(&mut file))
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    if file.limit() == 0 {
        return Err(too_large());
    }
    Ok(())
}

/// One BombPlayerState actor's account `subject` and `SpawnedCharacter`
/// (== movement.character_net_guid): the join from actor-keyed tables to
/// playerLoadouts identities, even when two players share an agent. The last
/// body is `character_net_guid`; `character_net_guids` keeps the pawns a
/// reconnect replaced.
fn write_player(out: &mut String, guid: u32, id: &PlayerIdentity) {
    let bodies = &id.character_net_guids;
    let _ = write!(
        out,
        "{{ \"actor_net_guid\": {guid}, \"subject\": {}, \"character_net_guid\": {}, \
         \"character_net_guids\": [",
        Optional(id.subject.as_deref().map(verbatim)),
        Optional(bodies.last()),
    );
    for (i, body) in bodies.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        let _ = write!(out, "{body}");
    }
    out.push_str("] }");
}

fn write_quality(out: &mut Object<'_>, quality: &ManifestQuality<'_>) {
    let run = quality.run;
    // First: the verdict on whether anything is missing from the main pass's
    // tables, from the function `validate` prints. The snapshot pass's own
    // failures are only in `checkpoints.net`. Everything after it is evidence.
    out.add("content_blocks_lost", quality.net.lost_content_blocks())
        .add("chunks_processed", run.chunks_processed)
        .add("unknown_chunks", run.unknown_chunks)
        .add("export_groups", run.export_groups)
        .add("movement_rows", run.movement_rows)
        .add("net_guid_rows", run.net_guid_rows)
        .add("event_rows", run.event_rows)
        .add("partial_rows", run.partial_rows)
        .add("partial_bits", run.partial_bits)
        .add("event_trailing_bytes", run.event_trailing_bytes)
        .add("replay_data_trailing_bytes", run.replay_data_trailing_bytes);
    add_frame_skips(out, "frame_", &run.frame_skips);
    out.add("frame_non_finite_times", run.non_finite_frame_times)
        .add("event_layout_mismatches", run.event_layout_mismatches)
        .add(
            "event_first_layout_mismatch",
            Optional(run.event_first_layout_mismatch.as_deref().map(verbatim)),
        )
        .add("event_payloads_decoded", run.event_payloads_decoded)
        .add(
            "event_payload_unknown_groups",
            run.event_payload_unknown_groups,
        )
        .add("overlay_error_buckets", quality.error_report.bucket_count())
        .add(
            "overlay_errors_reported",
            quality.error_report.total_errors(),
        )
        .add(
            "overlay_errors_unattributed",
            quality.error_report.overflow_errors(),
        )
        .add("checkpoints_enabled", quality.checkpoints.is_some())
        .object("net", |net| write_net(net, quality.net))
        .object("sink", |sink| write_sink(sink, &run.sink));
    match quality.checkpoints {
        Some(cp) => {
            out.object("checkpoints", |object| write_checkpoints(object, cp));
        }
        None => {
            out.add("checkpoints", "null");
        }
    }
}

fn write_checkpoints(out: &mut Object<'_>, cp: &CheckpointStats) {
    out.add(
        "checkpoint_path_resolution_mode",
        verbatim("preceding_literal_zero_based"),
    )
    .add("checkpoint_literal_paths", cp.literal_paths)
    .add("checkpoint_indexed_paths", cp.indexed_paths)
    .add("checkpoint_resolved_path_indices", cp.resolved_path_indices)
    .add("checkpoint_chunks", cp.chunks)
    // The summary's `Trailing bytes:`; its ReplayData twin is
    // `replay_data_trailing_bytes`.
    .add("checkpoint_trailing_bytes", cp.trailing_bytes)
    .add("checkpoint_guid_entries", cp.guid_entries)
    .add("checkpoint_group_records", cp.group_records)
    .add("checkpoint_exported_fields", cp.exported_fields)
    .add("checkpoint_frames", cp.frames);
    add_frame_skips(out, "checkpoint_frame_", &cp.frame_skips);
    out.add(
        "checkpoint_frame_non_finite_times",
        cp.non_finite_frame_times,
    )
    .add("checkpoint_packets", cp.packets)
    .add("checkpoint_field_rows", cp.field_rows)
    .add("checkpoint_actor_rows_written", cp.actor_rows_written)
    .add("checkpoint_net_guid_rows_written", cp.net_guid_rows_written)
    .add("checkpoint_block_rows_written", cp.block_rows_written)
    .add(
        "checkpoint_guid_entry_rows_written",
        cp.guid_entry_rows_written,
    )
    .add(
        "checkpoint_export_group_rows_written",
        cp.export_group_rows_written,
    )
    .add(
        "checkpoint_export_field_rows_written",
        cp.export_field_rows_written,
    )
    .add("checkpoint_partial_rows", cp.partial_rows)
    .add("checkpoint_partial_bits", cp.partial_bits)
    .add("checkpoint_actor_rows_dropped", cp.actor_rows_dropped)
    .add("checkpoint_movement_rows_dropped", cp.movement_rows_dropped)
    .add("checkpoint_dropped_field_exports", cp.dropped_field_exports)
    .add(
        "checkpoint_replaced_export_groups",
        cp.replaced_export_groups,
    )
    .add("checkpoint_renamed_field_exports", cp.renamed_field_exports)
    .object("net", |net| write_net(net, &cp.net))
    .object("sink", |sink| write_sink(sink, &cp.sink));
}

/// The three [`FrameSkips`] tallies, each key after `prefix`.
fn add_frame_skips(out: &mut Object<'_>, prefix: &str, skips: &FrameSkips) {
    out.add(
        format_args!("{prefix}external_data_blobs"),
        skips.external_data_blobs,
    )
    .add(
        format_args!("{prefix}external_data_bytes"),
        skips.external_data_bytes,
    )
    .add(
        format_args!("{prefix}game_specific_bytes"),
        skips.game_specific_bytes,
    );
}

fn write_net(out: &mut Object<'_>, stats: &NetStats) {
    for (key, value) in stats.counters() {
        out.add(key, value);
    }
    out.add("diagnostics_retained", stats.diagnostics.len());
}

/// A sink counter's manifest key: `sink_` on the four that must equal the
/// `net` block's same-named counter (tools/verify_build_corpus.py), so the
/// two sources stay apart.
fn write_sink(out: &mut Object<'_>, sink: &ExportStats) {
    for (key, value) in sink.counters() {
        let prefix = match key {
            "rpcs_emitted" | "actor_opens" | "actor_closes" | "content_blocks" => "sink_",
            _ => "",
        };
        out.add(format_args!("{prefix}{key}"), value);
    }
    out.add(
        "struct_blob_first_error",
        Optional(sink.struct_blob_first_error.as_deref().map(verbatim)),
    )
    .add(
        "movement_first_error",
        Optional(sink.movement_first_error.as_deref().map(verbatim)),
    );
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use vrf_decode::{DecodeErrorKind, FieldType};

    /// `write_quality` as the standalone level-1 object it nests as.
    fn quality_json(quality: &ManifestQuality<'_>) -> String {
        let mut text = String::new();
        let mut object = Object::begin(&mut text, 1);
        write_quality(&mut object, quality);
        object.finish();
        text
    }

    fn player_json(guid: u32, id: &PlayerIdentity) -> String {
        let mut text = String::new();
        write_player(&mut text, guid, id);
        text
    }

    #[test]
    fn manifest_keeps_the_top_level_and_schema_counts_independent() {
        use vrf_schema::NetFieldExport;
        let mut cache = NetGuidCache::new();
        cache.declare_export_group("First".into(), 7, 1).unwrap();
        for name in ["Second", "Third"] {
            cache.declare_export_group(name.into(), 7, 1).unwrap();
        }
        for (handle, name) in [(3, "drop"), (0, "A"), (0, "B"), (0, "C"), (0, "D")] {
            cache
                .set_field_on_group(
                    7,
                    NetFieldExport {
                        handle,
                        name: name.into(),
                        compatible_checksum: 0,
                    },
                )
                .unwrap();
        }
        let preamble = vrf_container::parse_preamble(&vrf_testkit::replay_preamble()).unwrap();
        let directory = vrf_testkit::TestDir::temp();
        let path = directory.path().join("manifest.json");
        let run = RunTotals {
            total_packets: 10,
            ..Default::default()
        };
        let mut net = NetStats::default();
        net.bunches = 11;
        net.malformed_packets = 12;
        net.partial_errors = 13;
        net.partial_fragments = 14;
        net.partial_completed = 15;
        net.content_blocks = 16;
        net.rep_layout_blocks = 17;
        net.class_net_cache_blocks = 18;
        net.deleted_blocks = 19;
        net.fields = 20;
        net.rpcs = 21;
        net.actor_opens = 22;
        net.actor_closes = 23;
        net.exported_guids = 24;
        net.skipped_bits = 25;
        net.malformed_content_blocks = 26;
        write_manifest(
            &path,
            "synthetic.vrf",
            123,
            &preamble,
            &cache,
            &[],
            &ManifestQuality {
                run: &run,
                net: &net,
                error_report: &OverlayErrorReport::default(),
                checkpoints: None,
            },
        )
        .unwrap();
        let text = fs::read_to_string(path).unwrap();
        let (head, rest) = text.split_once("\"quality\": {").unwrap();
        let (stats, counts) = head.split_once("\"counts\": {").unwrap();
        for (start, object, names) in [
            (
                10,
                stats.split_once("\"stats\": {").unwrap().1,
                &[
                    "packet_count",
                    "bunch_count",
                    "malformed_packet_count",
                    "partial_error_count",
                    "partial_fragments",
                    "partial_completed",
                ][..],
            ),
            (
                16,
                counts,
                &[
                    "content_blocks",
                    "rep_layout_blocks",
                    "class_net_cache_blocks",
                    "deleted_blocks",
                    "fields",
                    "rpcs",
                    "actor_opens",
                    "actor_closes",
                    "exported_guids",
                    "skipped_bits",
                    "malformed_content_blocks",
                ][..],
            ),
            (
                1,
                rest.split_once("\"players\": [").unwrap().1,
                &[
                    "dropped_field_exports",
                    "replaced_export_groups",
                    "renamed_field_exports",
                ][..],
            ),
        ] {
            for (n, name) in (start..).zip(names) {
                let expected = format!("\"{name}\": {n}");
                assert_eq!(
                    object
                        .lines()
                        .filter(|line| line.trim().trim_end_matches(',') == expected)
                        .count(),
                    1,
                    "{expected} missing or duplicated in {object}"
                );
            }
        }
    }

    /// The path says which export could not be finished.
    #[test]
    fn a_manifest_that_cannot_be_written_names_its_path() {
        let preamble = vrf_container::parse_preamble(&vrf_testkit::replay_preamble()).unwrap();
        let directory = vrf_testkit::TestDir::temp();
        let path = directory.path().join("absent").join("manifest.json");
        let error = write_manifest(
            &path,
            "match.vrf",
            0,
            &preamble,
            &NetGuidCache::default(),
            &[],
            &ManifestQuality {
                run: &RunTotals::default(),
                net: &NetStats::default(),
                error_report: &OverlayErrorReport::default(),
                checkpoints: None,
            },
        )
        .expect_err("the directory does not exist");
        assert!(matches!(error, CliError::Io(_)), "{error:?}");
        assert!(
            error.to_string().contains(&path.display().to_string()),
            "{error}"
        );
    }

    #[test]
    fn replay_data_counts_can_outgrow_the_frame_counter() {
        let mut run = RunTotals {
            chunks_processed: u32::MAX.into(),
            ..Default::default()
        };
        run.record_replay_data(7);
        let json = quality_json(&ManifestQuality {
            run: &run,
            net: &NetStats::default(),
            error_report: &OverlayErrorReport::default(),
            checkpoints: None,
        });
        assert!(json.contains("\"chunks_processed\": 4294967296,"));
        assert!(json.contains("\"replay_data_trailing_bytes\": 7,"));
    }

    /// Every scalar member of `quality`, both passes included, against the
    /// values the test put in: each counter of both passes' `NetStats` and
    /// `ExportStats` (named by their own lists) and each `RunTotals` and
    /// `CheckpointStats` field (named here) gets a distinct number, so a key
    /// that is missing, duplicated, misspelled or wired to another field or
    /// pass changes the multiset.
    #[test]
    fn quality_json_publishes_every_member_once_with_its_own_value() {
        let mut expected: Vec<(String, String)> = Vec::new();
        let mut last = 1000u64;
        let mut next = |key: &str| {
            last += 1;
            if !key.is_empty() {
                expected.push((key.to_owned(), last.to_string()));
            }
            last
        };
        let (mut net, mut cp_net) = (NetStats::default(), NetStats::default());
        let (mut sink, mut cp_sink) = (ExportStats::default(), ExportStats::default());
        for stats in [&mut net, &mut cp_net] {
            for (name, value) in stats.counters_mut() {
                *value = next(name);
            }
        }
        let paired = [
            "rpcs_emitted",
            "actor_opens",
            "actor_closes",
            "content_blocks",
        ];
        for stats in [&mut sink, &mut cp_sink] {
            for (name, value) in stats.counters_mut() {
                let prefix = if paired.contains(&name) { "sink_" } else { "" };
                *value = next(&format!("{prefix}{name}"));
            }
        }
        let mut run = RunTotals {
            chunks_processed: next("chunks_processed"),
            unknown_chunks: next("unknown_chunks"),
            // Not in `quality`: printed by the summary only.
            frames: next("") as u32,
            frame_skips: FrameSkips::default(),
            non_finite_frame_times: next("frame_non_finite_times"),
            total_packets: next("") as u32,
            export_groups: next("export_groups") as usize,
            movement_rows: next("movement_rows"),
            net_guid_rows: next("net_guid_rows") as usize,
            event_rows: next("event_rows"),
            partial_rows: next("partial_rows"),
            partial_bits: next("partial_bits"),
            event_trailing_bytes: next("event_trailing_bytes"),
            replay_data_trailing_bytes: next("replay_data_trailing_bytes"),
            elapsed: Duration::ZERO,
            event_layout_mismatches: next("event_layout_mismatches"),
            event_first_layout_mismatch: Some("event".to_owned()),
            event_payloads_decoded: next("event_payloads_decoded"),
            event_payload_unknown_groups: next("event_payload_unknown_groups"),
            sink: ExportStats::default(),
            stale_checkpoint_note: None,
        };
        run.frame_skips.external_data_blobs = next("frame_external_data_blobs");
        run.frame_skips.external_data_bytes = next("frame_external_data_bytes");
        run.frame_skips.game_specific_bytes = next("frame_game_specific_bytes");
        let mut cp = CheckpointStats {
            chunks: next("checkpoint_chunks"),
            trailing_bytes: next("checkpoint_trailing_bytes"),
            guid_entries: next("checkpoint_guid_entries"),
            literal_paths: next("checkpoint_literal_paths"),
            indexed_paths: next("checkpoint_indexed_paths"),
            resolved_path_indices: next("checkpoint_resolved_path_indices"),
            group_records: next("checkpoint_group_records"),
            exported_fields: next("checkpoint_exported_fields"),
            frames: next("checkpoint_frames"),
            frame_skips: FrameSkips::default(),
            non_finite_frame_times: next("checkpoint_frame_non_finite_times"),
            packets: next("checkpoint_packets"),
            field_rows: next("checkpoint_field_rows"),
            actor_rows_written: next("checkpoint_actor_rows_written"),
            net_guid_rows_written: next("checkpoint_net_guid_rows_written"),
            block_rows_written: next("checkpoint_block_rows_written"),
            guid_entry_rows_written: next("checkpoint_guid_entry_rows_written"),
            export_group_rows_written: next("checkpoint_export_group_rows_written"),
            export_field_rows_written: next("checkpoint_export_field_rows_written"),
            partial_rows: next("checkpoint_partial_rows"),
            partial_bits: next("checkpoint_partial_bits"),
            actor_rows_dropped: next("checkpoint_actor_rows_dropped"),
            movement_rows_dropped: next("checkpoint_movement_rows_dropped"),
            dropped_field_exports: next("checkpoint_dropped_field_exports"),
            replaced_export_groups: next("checkpoint_replaced_export_groups"),
            renamed_field_exports: next("checkpoint_renamed_field_exports"),
            sink: ExportStats::default(),
            net: NetStats::default(),
        };
        cp.frame_skips.external_data_blobs = next("checkpoint_frame_external_data_blobs");
        cp.frame_skips.external_data_bytes = next("checkpoint_frame_external_data_bytes");
        cp.frame_skips.game_specific_bytes = next("checkpoint_frame_game_specific_bytes");
        sink.struct_blob_first_error = Some("blob".to_owned());
        cp_sink.movement_first_error = Some("movement".to_owned());
        (run.sink, cp.sink, cp.net) = (sink, cp_sink, cp_net);
        let mut errors = OverlayErrorReport::default();
        for field in ["A", "B", "B"] {
            errors.record("/Group", field, FieldType::Int32, 32, DecodeErrorKind::Eof);
        }
        for (key, value) in [
            ("content_blocks_lost", net.lost_content_blocks().to_string()),
            ("overlay_error_buckets", "2".to_owned()),
            ("overlay_errors_reported", "3".to_owned()),
            ("overlay_errors_unattributed", "0".to_owned()),
            ("checkpoints_enabled", "true".to_owned()),
            ("event_first_layout_mismatch", "\"event\"".to_owned()),
            (
                "checkpoint_path_resolution_mode",
                "\"preceding_literal_zero_based\"".to_owned(),
            ),
            ("diagnostics_retained", "0".to_owned()),
            ("diagnostics_retained", "0".to_owned()),
            ("struct_blob_first_error", "\"blob\"".to_owned()),
            ("struct_blob_first_error", "null".to_owned()),
            ("movement_first_error", "null".to_owned()),
            ("movement_first_error", "\"movement\"".to_owned()),
        ] {
            expected.push((key.to_owned(), value));
        }

        let json = quality_json(&ManifestQuality {
            run: &run,
            net: &net,
            error_report: &errors,
            checkpoints: Some(&cp),
        });
        let mut published: Vec<(String, String)> = (json.lines())
            .filter_map(|line| line.trim().split_once("\": "))
            .filter(|(_, value)| !value.starts_with(['{', '[']))
            .map(|(key, value)| (key[1..].to_owned(), value.trim_end_matches(',').to_owned()))
            .collect();
        published.sort();
        expected.sort();
        assert_eq!(published, expected);
    }

    /// The number a consumer reads before any coverage claim, checked with all
    /// five failure depths non-zero and unequal: a constant would read as
    /// nothing lost.
    #[test]
    fn content_blocks_lost_publishes_the_measured_number() {
        let mut net = NetStats::default();
        net.content_block_framing_failures = 8;
        net.malformed_content_blocks = 1;
        net.transform_failures = 2;
        net.field_stream_failures = 4;
        net.rpc_stream_failures = 100;
        net.unresolved_rpc_payloads_preserved = 92;
        let json = quality_json(&ManifestQuality {
            run: &RunTotals::default(),
            net: &net,
            error_report: &OverlayErrorReport::default(),
            checkpoints: None,
        });
        assert!(json.contains("\"content_blocks_lost\": 23,"), "{json}");
        assert!(json.contains("\"checkpoints\": null\n"), "{json}");
    }

    #[test]
    fn a_player_lists_every_body_and_names_the_last() {
        let mut id = PlayerIdentity {
            subject: Some("uuid".to_owned()),
            character_net_guids: vec![1510, 45530],
        };
        assert_eq!(
            player_json(9, &id),
            "{ \"actor_net_guid\": 9, \"subject\": \"uuid\", \"character_net_guid\": 45530, \
             \"character_net_guids\": [1510, 45530] }"
        );
        id.character_net_guids.clear();
        assert!(
            player_json(9, &id)
                .ends_with("\"character_net_guid\": null, \"character_net_guids\": [] }")
        );
    }

    fn json_str(s: &str) -> String {
        verbatim(s).to_string()
    }

    #[test]
    fn json_str_escapes_only_what_rfc_8259_requires() {
        assert_eq!(json_str("plain"), "\"plain\"");
        assert_eq!(json_str("a\"b"), "\"a\\\"b\"");
        assert_eq!(json_str("a\\b"), "\"a\\\\b\"");
        assert_eq!(json_str("a\nb\rc\td"), "\"a\\nb\\rc\\td\"");
        // Control characters without a short form take the \u escape.
        assert_eq!(json_str("\u{0}\u{1}\u{1f}"), "\"\\u0000\\u0001\\u001f\"");
    }

    #[test]
    fn json_str_passes_non_ascii_through_verbatim() {
        // ASCII source (check_ascii.py), non-ASCII values. DEL and the C1
        // range sit above U+001F, so escaping them would be wrong.
        for s in [
            "\u{7f}",           // DEL
            "\u{80}\u{9f}",     // C1 controls
            "\u{e9}\u{440}",    // Latin-1 supplement, Cyrillic
            "\u{d55c}\u{ad6d}", // Hangul, as a Valorant player name may carry
            "\u{1f600}",        // astral plane (surrogate pair on the wire)
            "\u{2028}\u{2029}", // line/paragraph separator: legal JSON
            "\u{feff}",         // BOM as an interior character
        ] {
            assert_eq!(json_str(s), format!("\"{s}\""), "mangled {s:?}");
        }
    }

    #[test]
    fn objects_and_arrays_render_one_member_per_line() {
        let mut text = String::new();
        let mut object = Object::begin(&mut text, 1);
        object
            .array("empty", Vec::<&str>::new(), |_, _, _| {})
            .array("pair", ["1", "2"], |out, _, item| out.push_str(item));
        object.finish();
        assert_eq!(
            text,
            "{\n    \"empty\": [],\n    \"pair\": [\n      1,\n      2\n    ]\n  }"
        );
    }

    /// A nested object closes at its own indentation and an empty one keeps
    /// the blank line the buffered writer produced.
    #[test]
    fn nested_objects_close_at_their_own_level() {
        let mut text = String::new();
        let mut doc = Object::begin(&mut text, 0);
        doc.object("a", |a| {
            a.add("x", 1).object("b", |b| {
                b.add("y", 2);
            });
        })
        .object("empty", |_| {})
        .add("z", 3);
        doc.finish();
        assert_eq!(
            text,
            "{\n  \"a\": {\n    \"x\": 1,\n    \"b\": {\n      \"y\": 2\n    }\n  },\n  \"empty\": {\n\n  },\n  \"z\": 3\n}"
        );
    }
}

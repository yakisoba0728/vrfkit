#![forbid(unsafe_code)]

use std::fs::{self, File};
use std::io;
use std::time::Duration;

use serde_json::{Value, json};
use vrf_export::manifest::{CheckpointStats, Player, SINK_COUNTERS, SinkStats, check_prior};
use vrf_export::*;
use vrf_net::NetStats;
use vrf_records::{NetFieldExport, Registry};
use vrf_testkit::TestDir;

fn encode(manifest: &Manifest<'_>) -> (String, Value) {
    let mut bytes = Vec::new();
    manifest.write_json(&mut bytes).unwrap();
    let value = serde_json::from_slice(&bytes).unwrap();
    (String::from_utf8(bytes).unwrap(), value)
}

fn registry() -> Registry {
    let mut registry = Registry::new();
    registry
        .declare_export_group("Test.\"A".into(), 3, 10)
        .unwrap();
    registry.declare_export_group("Empty".into(), 7, 0).unwrap();
    for (handle, name) in [
        (7, "Seventh"),
        (1, "First"),
        (1, "New\tName"),
        (10, "Outside"),
    ] {
        let field = NetFieldExport {
            handle,
            name: name.into(),
            compatible_checksum: handle * 100,
        };
        assert_eq!(registry.set_field_on_group(3, field).unwrap(), handle != 10);
    }
    registry
}

#[test]
fn exact_header_order_opaque_data_and_compact_lists() {
    const ROOT: &str = "source_file source_size_bytes replay_build replay_version replay_changelist \
        duration_ms elapsed_ms friendly_name is_live compressed encrypted timestamp_ticks \
        info_network_version header_network_version engine_network_protocol_version network_checksum \
        game_network_protocol_version custom_version_count info_custom_version_count valorant_header_extension \
        guid ue4_version ue5_version package_version_license flags platform build_config build_target_type \
        header_trailing_bytes min_record_hz max_record_hz frame_limit_in_ms checkpoint_limit_in_ms \
        level_names_and_times game_specific_data stats counts quality players dropped_field_exports \
        replaced_export_groups renamed_field_exports net_field_export_groups";
    let mut meta = vrf_container::preamble(&vrf_testkit::replay_preamble()).unwrap();
    meta.info.friendly_name = "a\n\"\\\u{08}\u{1f}\u{03bb}".into();
    meta.info.encryption_key = vec![1, 2, 3, 123];
    meta.header.guid = [1, 2, 3, u32::MAX];
    meta.header.min_record_hz = f32::NAN;
    meta.header.max_record_hz = 128.0;
    meta.header.frame_limit_in_ms = f32::INFINITY;
    meta.header.checkpoint_limit_in_ms = -0.125;
    meta.header.valorant_header_extension = None;
    meta.header.level_names_and_times = vec![("Test\nLevel".into(), 111)];
    let opaque = r#"{ "x":1.00, "x":3e3 }"#;
    meta.header.game_specific_data = vec![opaque.into()];
    let registry = registry();
    let net = NetStats::default();
    let tables = TableStats::default();
    let mut doc = Manifest::new("synthetic", u64::MAX, &meta, &registry, &net, &tables);
    doc.run.elapsed = Duration::from_micros(1999);
    doc.players = &[
        Player {
            actor_net_guid: 3,
            subject: None,
            character_net_guids: &[],
        },
        Player {
            actor_net_guid: 8,
            subject: Some("sample"),
            character_net_guids: &[40, 12],
        },
    ];
    let (text, value) = encode(&doc);
    assert_eq!(PRODUCER_VERSION, env!("CARGO_PKG_VERSION"));
    let keys: Vec<_> = text
        .lines()
        .filter_map(|line| line.strip_prefix("  \"")?.split_once("\": ").map(|p| p.0))
        .collect();
    assert_eq!(keys, ROOT.split_whitespace().collect::<Vec<_>>());
    assert_eq!(value.as_object().unwrap().len(), 43);
    assert!(text.starts_with(
        "{\n  \"source_file\": \"synthetic\",\n  \"source_size_bytes\": 18446744073709551615,\n"
    ));
    assert!(text.contains(
        "  \"elapsed_ms\": 1,\n  \"friendly_name\": \"a\\n\\\"\\\\\\u0008\\u001f\u{03bb}\",\n"
    ));
    assert!(text.contains("  \"guid\": [1, 2, 3, 4294967295],\n"));
    assert!(text.contains("  \"min_record_hz\": null,\n  \"max_record_hz\": 128,\n  \"frame_limit_in_ms\": null,\n  \"checkpoint_limit_in_ms\": -0.125,\n"));
    assert!(text.contains("    { \"name\": \"Test\\nLevel\", \"time_ms\": 111 }\n"));
    assert!(text.contains(r#"    { "actor_net_guid": 3, "subject": null, "character_net_guid": null, "character_net_guids": [] },"#));
    assert!(text.contains(r#"    { "actor_net_guid": 8, "subject": "sample", "character_net_guid": 12, "character_net_guids": [40, 12] }"#));
    assert!(
        text.contains(
            r#"        { "handle": 1, "name": "New\tName", "compatible_checksum": 100 },"#
        )
    );
    assert!(text.ends_with("      \"fields\": []\n    }\n  ]\n}\n"));
    assert!(!text.contains('\r'));
    assert_eq!(value["game_specific_data"], json!([opaque]));
    assert_eq!(value["net_field_export_groups"][0]["path"], "Test.\"A");
    assert_eq!(
        value["net_field_export_groups"][0]["fields"][1]["handle"],
        7
    );
    assert_eq!(value["dropped_field_exports"], 1);
    assert_eq!(value["renamed_field_exports"], 1);
    assert_eq!(value["quality"]["checkpoints"], Value::Null);
    assert_eq!(value["quality"]["checkpoints_enabled"], false);
    assert_eq!(value["valorant_header_extension"], Value::Null);
    assert!(!text.contains("encryption_key"));

    let directory = TestDir::temp();
    let path = directory.join(MANIFEST);
    doc.write_file(&path).unwrap();
    check_prior(&path).unwrap();
    assert_eq!(
        doc.write_file(&path).unwrap_err().kind(),
        io::ErrorKind::AlreadyExists
    );
    assert_eq!(fs::read(path).unwrap(), text.as_bytes());
    assert_eq!(
        doc.write_json(&mut &mut [0; 4][..]).unwrap_err().kind(),
        io::ErrorKind::WriteZero
    );
}

fn file(rows: u64) -> FileStats {
    FileStats {
        rows,
        ..Default::default()
    }
}

#[test]
fn quality_keeps_main_and_saved_counters_distinct_and_ordered() {
    let meta = vrf_container::preamble(&vrf_testkit::replay_preamble()).unwrap();
    let registry = registry();
    let mut net = NetStats::default();
    for (n, (_, counter)) in net.counters_mut().into_iter().enumerate() {
        *counter = n as u64 + 101;
    }
    let files = TableStats {
        movement: file(12),
        net_guids: file(34),
        events: file(5),
        event_stats: EventStats {
            trailing_bytes: 7,
            layout_mismatches: 2,
            first_layout_mismatch: Some("unknown\nlayout".into()),
            payloads_decoded: 2,
            payload_unknown_groups: 1,
        },
        main_partials: PartialStats { rows: 10, bits: 56 },
        partials: file(15),
        checkpoints: Some(CheckpointFileStats {
            fields: file(41),
            actors: file(42),
            net_guids: file(43),
            blocks: file(44),
            guid_entries: file(45),
            export_groups: file(46),
            export_fields: file(47),
            partials: PartialStats { rows: 5, bits: 123 },
        }),
        ..Default::default()
    };
    let mut doc = Manifest::new("synthetic", 17, &meta, &registry, &net, &files);
    doc.run.frame_skips.external_data_blobs = 11;
    doc.run.frame_skips.external_data_bytes = 22;
    doc.run.frame_skips.game_specific_bytes = 33;
    doc.run.non_finite_frame_times = 44;
    doc.run.overlay_error_buckets = 2;
    doc.run.overlay_errors_reported = 12;
    doc.run.overlay_errors_unattributed = 3;
    for (name, n) in SINK_COUNTERS.into_iter().zip(1..) {
        doc.run.sink.counters.insert(name, n);
    }
    doc.run.sink.counters.insert("unpublished", 19);
    doc.run.sink.struct_blob_first_error = Some("bad\tblob".into());
    doc.checkpoints.chunks = 2;
    doc.checkpoints.guid_entries = 49;
    doc.checkpoints.movement_rows_dropped = 1234;
    doc.checkpoints.absorb_registry(&registry);
    let (text, value) = encode(&doc);
    let q = &value["quality"];
    assert_eq!(value["stats"]["packet_count"], net.packets);
    assert_eq!(value["counts"]["fields"], net.fields);
    assert_eq!(q["content_blocks_lost"], net.lost_content_blocks());
    assert_eq!(q.as_object().unwrap().len(), 26);
    assert_eq!(q["movement_rows"], 12);
    assert_eq!(q["net_guid_rows"], 34);
    assert_eq!(q["event_rows"], 5);
    assert_eq!(q["event_first_layout_mismatch"], "unknown\nlayout");
    assert_eq!(q["partial_rows"], 10);
    assert_eq!(q["partial_bits"], 56);
    assert_eq!(q["frame_external_data_blobs"], 11);
    assert_eq!(q["frame_external_data_bytes"], 22);
    assert_eq!(q["frame_game_specific_bytes"], 33);
    assert_eq!(q["frame_non_finite_times"], 44);
    assert_eq!(q["overlay_errors_reported"], 12);
    assert_eq!(q["net"].as_object().unwrap().len(), 47);
    for (key, count) in net.counters() {
        assert_eq!(q["net"][key], count, "{key}");
    }
    assert_eq!(q["sink"].as_object().unwrap().len(), 80);
    let mut remaining = text.as_str();
    for (key, count) in SINK_COUNTERS.into_iter().zip(1..) {
        let prefix = if matches!(
            key,
            "rpcs_emitted" | "actor_opens" | "actor_closes" | "content_blocks"
        ) {
            "sink_"
        } else {
            ""
        };
        let spelled = format!("      \"{prefix}{key}\": {count},\n");
        remaining = remaining
            .split_once(&spelled)
            .unwrap_or_else(|| panic!("{key}"))
            .1;
    }
    assert!(!text.contains("unpublished"));
    assert_eq!(q["sink"]["struct_blob_first_error"], "bad\tblob");
    assert_eq!(q["checkpoints_enabled"], true);
    let cp = &q["checkpoints"];
    assert_eq!(cp.as_object().unwrap().len(), 31);
    assert_eq!(
        cp["checkpoint_path_resolution_mode"],
        "preceding_literal_zero_based"
    );
    assert_eq!(cp["checkpoint_chunks"], 2);
    assert_eq!(cp["checkpoint_guid_entries"], 49);
    for (key, count) in [
        "field_rows",
        "actor_rows_written",
        "net_guid_rows_written",
        "block_rows_written",
        "guid_entry_rows_written",
        "export_group_rows_written",
        "export_field_rows_written",
    ]
    .into_iter()
    .zip(41..)
    {
        assert_eq!(cp[format!("checkpoint_{key}")], count);
    }
    assert_eq!(cp["checkpoint_partial_rows"], 5);
    assert_eq!(cp["checkpoint_partial_bits"], 123);
    assert_eq!(cp["checkpoint_movement_rows_dropped"], 1234);
    assert_eq!(cp["checkpoint_dropped_field_exports"], 1);
    assert_eq!(cp["checkpoint_renamed_field_exports"], 1);
    assert_eq!(cp["net"]["packets"], 0);
    assert_eq!(cp["sink"]["fields_emitted"], 0);
    assert!(cp["sink"]["struct_blob_first_error"].is_null());
}

#[test]
fn counters_accumulate_per_snapshot_and_keep_first_error() {
    let mut stats = CheckpointStats::default();
    for emitted in [1, 7] {
        let mut net = NetStats::default();
        net.actor_opens = 3;
        net.actor_closes = 1;
        stats.absorb_network(&mut net, emitted);
        let sink = SinkStats {
            counters: [("fields_emitted", emitted), ("actor_closes", u64::MAX)].into(),
            movement_first_error: Some(format!("error {emitted}")),
            struct_blob_first_error: (emitted == 7).then(|| "second".into()),
        };
        stats.sink.absorb(&sink);
    }
    assert_eq!(stats.actor_rows_dropped, 3);
    assert_eq!(stats.net.actor_opens, 6);
    assert_eq!(stats.sink.counters["fields_emitted"], 8);
    assert_eq!(stats.sink.counters["actor_closes"], u64::MAX);
    assert_eq!(stats.sink.movement_first_error.as_deref(), Some("error 1"));
    assert_eq!(
        stats.sink.struct_blob_first_error.as_deref(),
        Some("second")
    );
}

#[test]
fn prior_manifest_recognition_requires_named_fields_and_a_regular_bounded_file() {
    let directory = TestDir::temp();
    let path = directory.join(MANIFEST);
    let valid = r#"{"source_file":"sample","source_size_bytes":7,"replay_build":"build","quality":{"movement_rows":4},"net_field_export_groups":[{}],"unknown":[null]}"#;
    fs::write(&path, valid).unwrap();
    check_prior(&path).unwrap();
    assert!(check_prior(&directory).is_err());
    #[cfg(unix)]
    {
        let link = directory.join("link");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        assert!(check_prior(&link).is_err());
    }
    for malformed in [
        r#"["sample",7,"build",{"movement_rows":4},[]]"#.to_owned(),
        valid.replace(r#"{"movement_rows":4}"#, "[4]"),
        valid.replace(r#""movement_rows":4"#, r#""movement_rows":-1"#),
        valid.replace("source_size_bytes", "other"),
        valid.replace(
            r#""source_file":"sample""#,
            r#""source_file":"a","source_file":"b""#,
        ),
        valid.replace("[{}]", "{}"),
        format!("{valid}{{}}"),
    ] {
        fs::write(&path, malformed).unwrap();
        assert_eq!(
            check_prior(&path).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }
    File::create(&path)
        .unwrap()
        .set_len((128 << 20) + 1)
        .unwrap();
    assert!(
        check_prior(&path)
            .unwrap_err()
            .to_string()
            .contains("128 MiB")
    );
}

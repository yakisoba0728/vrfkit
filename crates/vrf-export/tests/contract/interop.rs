#![forbid(unsafe_code)]

//! Exercise the files consumed by the optional PyArrow compatibility job.

use std::fs;
use std::path::PathBuf;

use vrf_export::*;
use vrf_testkit::TestDir;
use vrf_testkit::event::{event_body, event_payload};

use super::fixtures::{field, movement};

#[test]
fn write_interop_files() {
    let staging = TestDir::temp();
    let mut main = MainWriters::create(&staging, false).unwrap();
    for packet in 0..1000 {
        let fields: [_; 10] = std::array::from_fn(|i| field(packet * 10 + i as u32));
        let moves: [_; 50] = std::array::from_fn(|i| movement(packet * 50 + i as u32));
        main.records(&fields, &moves, &[], &[]).unwrap();
    }
    let payload = event_payload(8, &[17, 29], "CharacterDeath", 1.5);
    for name in ["characterDeath", "unknown", "roundStarted"] {
        let bytes = event_body("synthetic", name, "metadata", 1500, 1510, &payload);
        main.event(vrf_container::parse_event_chunk(&bytes).unwrap())
            .unwrap();
    }
    let stats = main.finish(&[]).unwrap().finish(None).unwrap();
    assert_eq!(stats.fields.rows, 10_000);
    assert_eq!(stats.movement.rows, 50_000);
    assert_eq!(stats.events.rows, 3);
    assert_eq!(stats.event_stats.payloads_decoded, 1);
    assert_eq!(stats.event_stats.payload_unknown_groups, 1);
    assert_eq!(stats.event_stats.layout_mismatches, 1);

    // Only retain test fixtures when an external reader requested them.
    if let Some(root) = std::env::var_os("VRFKIT_INTEROP_DIR") {
        let directory = PathBuf::from(root).join("interop");
        fs::create_dir_all(&directory).unwrap();
        for stem in ["fields", "movement", "events"] {
            let path = staging.join(format!("{stem}.parquet"));
            let output = directory.join(format!("{stem}_interop.parquet"));
            fs::copy(path, output).unwrap();
        }
    }
}

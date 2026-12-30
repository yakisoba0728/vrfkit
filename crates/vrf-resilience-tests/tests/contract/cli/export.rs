#![forbid(unsafe_code)]

use super::{FILE, run, scratch};
use serde_json::Value;
use std::{fs, path::Path, process::ExitCode};
use vrf_export::{CHECKPOINT_TABLES, MAIN_TABLES, MANIFEST};
use vrf_testkit::{
    Build, Replay,
    actor::Actor,
    event::EventKind,
    frame::Frame,
    movement::{self, Move, Update},
    packet::Bunch,
};

/// Every table has rows. A main partial is drained at EOF, after the two
/// saved streams have already drained partials using the same channel.
fn mixed_streams() -> Vec<u8> {
    let build = Build::V1311;
    let mut replay = Replay::stored(build);
    let schema = movement::schema(7, 3);
    let actor = Actor::new(build, 2, 4);
    let mut pending = Bunch::new(3, [true; 8]);
    pending.partial = Some((true, false));
    let frame = |clock: u32| {
        let m = Move::new(clock, [1., clock as f32, -0.], 0);
        let args = movement::rpc(1, &[(0, Update::new(54, [m]))], None);
        let mut frame = Frame::new(clock as f32 / 1000.);
        frame
            .bunch(movement::opening(actor, 3, args))
            .packet(pending.packet());
        frame
    };
    replay.event(&EventKind::RoundStarted(0).at(1000)).data(
        0,
        1000,
        &frame(1000).schema(&schema).encode(),
    );
    for i in 0..2 {
        let t = 1250 + 250 * i;
        replay.checkpoint(i, t, &schema.encode(&frame(t).encode()));
    }
    replay.finish()
}

fn receipt(path: &Path) -> Value {
    let mut doc: Value = serde_json::from_slice(&fs::read(path.join(MANIFEST)).unwrap()).unwrap();
    let elapsed = doc.as_object_mut().unwrap().remove("elapsed_ms").unwrap();
    assert!(elapsed.is_u64());
    let quality = &doc["quality"];
    for key in [
        "movement_rows",
        "net_guid_rows",
        "event_rows",
        "partial_rows",
    ] {
        assert_eq!(quality[key], 1, "{key}");
    }
    assert_eq!(quality["partial_bits"], 8);
    let saved = &quality["checkpoints"];
    for key in [
        "checkpoint_chunks",
        "checkpoint_field_rows",
        "checkpoint_actor_rows_written",
        "checkpoint_net_guid_rows_written",
        "checkpoint_block_rows_written",
        "checkpoint_movement_rows_dropped",
        "checkpoint_partial_rows",
        "checkpoint_guid_entry_rows_written",
    ] {
        assert_eq!(saved[key], 2, "{key}");
    }
    assert_eq!(saved["checkpoint_partial_bits"], 16);
    assert_eq!(saved["checkpoint_export_group_rows_written"], 4);
    assert_eq!(saved["checkpoint_export_field_rows_written"], 8);
    doc
}

#[test]
fn low_resource_and_threaded_exports_have_identical_tables_and_receipts() {
    let root = scratch();
    let input = root.join(FILE);
    fs::write(&input, mixed_streams()).unwrap();
    let parallel = root.join("parallel");
    let serial = root.join("serial");
    for path in [&parallel, &serial] {
        let mut flags = vec!["--out", path.to_str().unwrap(), "--checkpoints"];
        if path == &serial {
            flags.push("--low-resource");
        }
        let result = run("export", &input, &flags);
        assert_eq!(result.status.unwrap(), ExitCode::SUCCESS);
        assert!(result.stdout.is_empty());
        assert_eq!(fs::read_dir(path).unwrap().count(), 14);
    }
    assert_eq!(receipt(&parallel), receipt(&serial));
    for name in MAIN_TABLES.into_iter().chain(CHECKPOINT_TABLES) {
        let bytes = fs::read(parallel.join(name)).unwrap();
        assert!(bytes == fs::read(serial.join(name)).unwrap(), "{name}");
        assert!(bytes.starts_with(b"PAR1") && bytes.ends_with(b"PAR1"));
        let end = bytes.len() - 8;
        let length = u32::from_le_bytes(bytes[end..end + 4].try_into().unwrap()) as usize;
        assert!(length < end - 4, "no encoded pages in {name}");
        let footer = &bytes[end - length..end];
        let key = b"ARROW:schema";
        assert_eq!(
            footer.windows(key.len()).filter(|&w| w == key).count(),
            1,
            "{name}"
        );
    }
}

//! Declarations a checkpoint's own schema cache drops, replaces or renames,
//! followed to the manifest. Each checkpoint builds a fresh cache, so the main
//! pass's three counters cannot see them.

#![forbid(unsafe_code)]
// Without the `export` feature the binary has no `export` subcommand.
#![cfg(feature = "export")]

mod common;

use common::*;

#[test]
fn checkpoint_schema_losses_reach_the_manifest() {
    let dir = scratch("checkpoint_schema", "manifest");
    // Index 7 changes hands (replaced), its handle 0 is renamed, and handle 5
    // does not fit its one slot (dropped).
    let commands = [
        declare_export_group(7, "/Script/G.Old", 1),
        declare_export_group(7, "/Script/G.New", 1),
        export_field(7, 0, "First"),
        export_field(7, 0, "Second"),
        export_field(7, 5, "Outside"),
    ];
    let snapshot = checkpoint_tables(&frame_with_exports(1.5, &commands, &[], 0, &[]));
    let main = frame(1.0, &[], 0, &[]);
    let mut data = replay_preamble();
    data.extend(chunk(1, &replay_data(&main, main.len())));
    // Two snapshots, so the counts are sums and not the last one's.
    for index in 0..2 {
        data.extend(chunk(2, &checkpoint(index, &snapshot, 0)));
    }
    let replay = dir.join("losses.vrf");
    std::fs::write(&replay, data).unwrap();
    let out = dir.join("out");

    let run = vrfkit(&[
        "export",
        path_arg(&replay),
        "--out",
        path_arg(&out),
        "--checkpoints",
    ]);
    assert_eq!(run.code, Some(0), "{}", run.stderr);
    let manifest = std::fs::read_to_string(out.join("manifest.json")).unwrap();
    for key in [
        "checkpoint_dropped_field_exports",
        "checkpoint_replaced_export_groups",
        "checkpoint_renamed_field_exports",
    ] {
        assert_eq!(json_u64(&manifest, key), 2, "{key}");
    }
    // The main pass's cache saw none of them.
    for key in [
        "dropped_field_exports",
        "replaced_export_groups",
        "renamed_field_exports",
    ] {
        assert_eq!(json_u64(&manifest, key), 0, "{key}");
    }
}

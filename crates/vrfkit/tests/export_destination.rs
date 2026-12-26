//! `export --out` as an operator meets it: the real binary, its exit code,
//! its stderr, and what is left on disk afterwards.
//!
//! `driver/publish.rs` tests the transaction on its own. These tie it to the
//! command: the refusal happens before anything is written, and the names
//! `export` creates are exactly the ones a later export to the same
//! directory accepts back -- a table added to the driver but not to its
//! output list makes the re-export below refuse the directory.
//!
//! The replay is an info section and a header and nothing else, which
//! `export` parses, writes every table empty for, and publishes.

#![forbid(unsafe_code)]
// Without the `export` feature the binary has no `export` subcommand.
#![cfg(feature = "export")]

mod common;

use std::fs;
use std::path::Path;

use common::*;

/// What a plain export leaves in its directory, sorted.
const MAIN_OUTPUTS: [&str; 7] = [
    "actors.parquet",
    "events.parquet",
    "fields.parquet",
    "manifest.json",
    "movement.parquet",
    "net_guids.parquet",
    "partials.parquet",
];

/// The tables only `--checkpoints` writes.
const CHECKPOINT_TABLES: [&str; 7] = [
    "checkpoint_fields.parquet",
    "checkpoint_actors.parquet",
    "checkpoint_net_guids.parquet",
    "checkpoint_blocks.parquet",
    "checkpoint_guid_entries.parquet",
    "checkpoint_export_groups.parquet",
    "checkpoint_export_fields.parquet",
];

/// The names in `dir`, sorted.
fn entries(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .expect("list the directory")
        .map(|entry| {
            let name = entry.expect("read a directory entry").file_name();
            name.into_string().expect("scratch names are UTF-8")
        })
        .collect();
    names.sort();
    names
}

/// `export dir/match.vrf --out dir` must exit 1 naming the replay, the user's
/// other file and the subdirectory, and leave the directory -- and its parent
/// -- exactly as they were, never publish over them.
#[test]
fn export_refuses_a_destination_holding_the_replay_and_other_files() {
    let dir = scratch("export_destination", "refused");
    let out = dir.join("userdir");
    fs::create_dir_all(out.join("sub")).expect("create the destination");
    let replay_path = out.join("match.vrf");
    let files = [
        (replay_path.clone(), replay_preamble()),
        (out.join("precious.txt"), b"precious".to_vec()),
        (out.join("sub").join("notes.txt"), b"notes".to_vec()),
    ];
    for (path, bytes) in &files {
        fs::write(path, bytes).expect("seed the destination");
    }

    let run = vrfkit(&["export", path_arg(&replay_path), "--out", path_arg(&out)]);

    for (path, bytes) in &files {
        assert!(
            fs::read(path).ok().as_ref() == Some(bytes),
            "{} must survive the export\n{}",
            path.display(),
            run.stderr
        );
    }
    assert_eq!(run.code, Some(1), "{}\n{}", run.stdout, run.stderr);
    assert!(
        run.stderr
            .contains("3 entries an export does not write (match.vrf, precious.txt, sub)"),
        "{}",
        run.stderr
    );
    assert!(
        run.stderr.contains("choose a new or empty directory"),
        "the refusal must say how to proceed: {}",
        run.stderr
    );
    assert_eq!(entries(&out), ["match.vrf", "precious.txt", "sub"]);
    assert_eq!(entries(&dir), ["userdir"], "no staging directory is left");
}

#[test]
fn export_names_the_first_eight_foreign_entries_and_counts_the_rest() {
    let dir = scratch("export_destination", "many");
    let replay_path = dir.join("match.vrf");
    fs::write(&replay_path, replay_preamble()).unwrap();
    let out = dir.join("userdir");
    fs::create_dir(&out).unwrap();
    let names = ["j", "a", "e", "d", "f", "i", "b", "c", "h", "g"];
    fs::write(out.join("manifest.json"), b"prior output").unwrap();
    for name in names {
        fs::write(out.join(name), name).unwrap();
    }

    let run = vrfkit(&["export", path_arg(&replay_path), "--out", path_arg(&out)]);
    assert_eq!(run.code, Some(1), "{}", run.stderr);
    assert!(
        run.stderr.contains(
            "holds 10 entries an export does not write (a, b, c, d, e, f, g, h, and 2 more)"
        ),
        "{}",
        run.stderr
    );
    for name in names {
        assert_eq!(fs::read_to_string(out.join(name)).unwrap(), name);
    }
    assert_eq!(entries(&out).len(), names.len() + 1);
    assert_eq!(
        fs::read(out.join("manifest.json")).unwrap(),
        b"prior output"
    );
    assert_eq!(entries(&dir), ["match.vrf", "userdir"]);
}

/// A destination that does not exist yet, or exists and is empty, is
/// published into.
#[test]
fn export_publishes_into_a_missing_or_an_empty_destination() {
    let dir = scratch("export_destination", "fresh");
    let replay_path = dir.join("match.vrf");
    fs::write(&replay_path, replay_preamble()).expect("write the replay");
    let empty = dir.join("empty");
    fs::create_dir(&empty).expect("create the empty destination");

    for out in [dir.join("missing"), empty] {
        let run = vrfkit(&["export", path_arg(&replay_path), "--out", path_arg(&out)]);
        assert_eq!(run.code, Some(0), "{}\n{}", run.stdout, run.stderr);
        assert_eq!(entries(&out), MAIN_OUTPUTS);
    }
    assert_eq!(entries(&dir), ["empty", "match.vrf", "missing"]);
}

/// A `--checkpoints` export and then a plain one into the same directory:
/// the second replaces the first -- so every name the first wrote is one a
/// re-export accepts -- and its summary names each checkpoint table it drops.
#[test]
fn a_re_export_replaces_a_prior_export_and_names_the_tables_it_drops() {
    let dir = scratch("export_destination", "reexport");
    let replay_path = dir.join("match.vrf");
    fs::write(&replay_path, replay_preamble()).expect("write the replay");
    let out = dir.join("out");

    let first = vrfkit(&[
        "export",
        path_arg(&replay_path),
        "--out",
        path_arg(&out),
        "--checkpoints",
    ]);
    assert_eq!(first.code, Some(0), "{}\n{}", first.stdout, first.stderr);
    assert_eq!(
        entries(&out).len(),
        MAIN_OUTPUTS.len() + CHECKPOINT_TABLES.len()
    );

    let second = vrfkit(&["export", path_arg(&replay_path), "--out", path_arg(&out)]);
    assert_eq!(second.code, Some(0), "{}\n{}", second.stdout, second.stderr);
    let dropped: Vec<&str> = second
        .stderr
        .lines()
        .filter(|line| line.trim_start().starts_with("DROPPED TABLE:"))
        .collect();
    assert_eq!(dropped.len(), 1, "{}", second.stderr);
    for table in CHECKPOINT_TABLES {
        assert!(
            dropped[0].contains(table),
            "{table} missing: {}",
            dropped[0]
        );
    }
    assert_eq!(entries(&out), MAIN_OUTPUTS);
    assert_eq!(
        entries(&dir),
        ["match.vrf", "out"],
        "no staging or prior-output directory is left"
    );
}

/// Whether `path` is itself a symbolic link, not what it points at.
#[cfg(unix)]
fn is_link(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_symlink())
}

/// A link to an empty directory is written through: it stays a link and its
/// target, in another directory as on another disk, holds the export.
#[cfg(unix)]
#[test]
fn export_through_a_link_keeps_the_link_and_fills_its_target() {
    let dir = scratch("export_destination", "link_empty");
    let replay_path = dir.join("match.vrf");
    fs::write(&replay_path, replay_preamble()).unwrap();
    let target = dir.join("disk").join("target");
    fs::create_dir_all(&target).unwrap();
    let out = dir.join("out");
    std::os::unix::fs::symlink("disk/target", &out).unwrap();

    let run = vrfkit(&["export", path_arg(&replay_path), "--out", path_arg(&out)]);

    assert_eq!(run.code, Some(0), "{}\n{}", run.stdout, run.stderr);
    assert!(is_link(&out), "the link was replaced\n{}", run.stderr);
    assert_eq!(fs::read_link(&out).unwrap(), Path::new("disk/target"));
    assert_eq!(entries(&target), MAIN_OUTPUTS, "{}", run.stderr);
    assert_eq!(entries(&dir.join("disk")), ["target"]);
    assert_eq!(entries(&dir), ["disk", "match.vrf", "out"]);
}

/// A link to a prior export replaces that export, and the summary names the
/// directory it really wrote, whether the link is spelled with a slash or not.
#[cfg(unix)]
#[test]
fn export_through_a_link_replaces_a_prior_export_and_names_the_target() {
    let dir = scratch("export_destination", "link_prior");
    let replay_path = dir.join("match.vrf");
    fs::write(&replay_path, replay_preamble()).unwrap();
    let target = dir.join("disk").join("target");
    fs::create_dir_all(&target).unwrap();
    let first = vrfkit(&[
        "export",
        path_arg(&replay_path),
        "--out",
        path_arg(&target),
        "--checkpoints",
    ]);
    assert_eq!(first.code, Some(0), "{}", first.stderr);
    let out = dir.join("out");
    std::os::unix::fs::symlink(&target, &out).unwrap();
    let resolved = fs::canonicalize(&target).unwrap();

    let slashed = format!("{}/", out.display());
    let run = vrfkit(&["export", path_arg(&replay_path), "--out", &slashed]);

    assert_eq!(run.code, Some(0), "{}", run.stderr);
    assert!(is_link(&out), "the link was replaced\n{}", run.stderr);
    assert_eq!(entries(&target), MAIN_OUTPUTS, "{}", run.stderr);
    assert_eq!(
        line_value(&run.stderr, "manifest.json:"),
        resolved.join("manifest.json").display().to_string()
    );
    let dropped = line_value(&run.stderr, "DROPPED TABLE:");
    for table in CHECKPOINT_TABLES {
        let expected = resolved.join(table).display().to_string();
        assert!(dropped.contains(&expected), "{expected} not in: {dropped}");
    }
    assert!(
        !line_value(&run.stderr, "fields.parquet:").starts_with("-1"),
        "{}",
        run.stderr
    );
    assert_eq!(
        entries(&dir.join("disk")),
        ["target"],
        "no leftover sibling"
    );
    assert_eq!(entries(&dir), ["disk", "match.vrf", "out"]);
}

/// A link to a directory that does not exist is refused before any frame is
/// read, and nothing is created.
#[cfg(unix)]
#[test]
fn export_refuses_a_dangling_link_before_decoding() {
    let dir = scratch("export_destination", "dangling");
    let replay_path = dir.join("match.vrf");
    fs::write(&replay_path, replay_preamble()).unwrap();
    let out = dir.join("out");
    std::os::unix::fs::symlink("nowhere", &out).unwrap();

    let run = vrfkit(&[
        "export",
        path_arg(&replay_path),
        "--out",
        path_arg(&out),
        "--progress",
    ]);

    assert_eq!(run.code, Some(1), "{}", run.stderr);
    for expected in [
        out.display().to_string(),
        "is a symbolic link".to_owned(),
        "nowhere".to_owned(),
        "does not exist".to_owned(),
    ] {
        assert!(
            run.stderr.contains(&expected),
            "missing {expected:?}: {}",
            run.stderr
        );
    }
    assert!(
        !run.stderr.contains("export: main"),
        "the replay was decoded first: {}",
        run.stderr
    );
    assert!(is_link(&out));
    assert_eq!(entries(&dir), ["match.vrf", "out"]);
}

#[test]
fn export_refuses_other_tools_tables_without_a_vrfkit_manifest() {
    let dir = scratch("export_destination", "foreign_manifest");
    let replay = dir.join("match.vrf");
    fs::write(&replay, replay_preamble()).unwrap();
    let out = dir.join("existing");
    fs::create_dir(&out).unwrap();
    let manifest = out.join("manifest.json");
    let table = out.join("events.parquet");
    for document in [
        None,
        Some(""),
        Some("{"),
        Some(r#"["x",1,"test",{"movement_rows":0},[]]"#),
        Some(
            r#"{"source_file":"x","source_size_bytes":1,"replay_build":"test","net_field_export_groups":[],"quality":[0]}"#,
        ),
        Some(r#"{"source_file":"input","replay_build":"test","quality":{}}"#),
        Some(r#"{"irrelevant":{"net_field_export_groups":[],"quality":{"movement_rows":0}}}"#),
        Some(
            r#"{"source_file":"x","source_size_bytes":1,"replay_build":"test","net_field_export_groups":{},"quality":{"movement_rows":0}}"#,
        ),
        Some(
            r#"{"source_file":"x","source_size_bytes":1,"replay_build":"test","net_field_export_groups":[],"quality":{"movement_rows":0}} trailing"#,
        ),
    ] {
        fs::write(&table, b"unrelated").unwrap();
        if let Some(text) = document {
            fs::write(&manifest, text).unwrap();
        }
        let run = vrfkit(&[
            "export",
            path_arg(&replay),
            "--out",
            path_arg(&out),
            "--progress",
        ]);
        assert_eq!(run.code, Some(1), "{document:?} {}", run.stderr);
        assert!(
            run.stderr.contains("vrfkit manifest.json"),
            "{}",
            run.stderr
        );
        assert!(!run.stderr.contains("stage: main"), "{}", run.stderr);
        assert_eq!(fs::read(&table).unwrap(), b"unrelated");
        assert_eq!(fs::read_to_string(&manifest).ok().as_deref(), document);
        assert_eq!(entries(&dir), ["existing", "match.vrf"]);
    }
}

#[cfg(unix)]
#[test]
fn a_replacement_keeps_the_directory_mode_and_a_new_export_obeys_umask() {
    use std::os::unix::fs::PermissionsExt;
    let dir = scratch("export_destination", "permissions");
    let replay = dir.join("match.vrf");
    fs::write(&replay, replay_preamble()).unwrap();
    let out = dir.join("export");
    let reference = dir.join("reference");
    fs::create_dir(&reference).unwrap();
    let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
    for requested in [None, Some(0o700), Some(0o750)] {
        if let Some(bits) = requested {
            fs::set_permissions(&out, fs::Permissions::from_mode(bits)).unwrap();
        }
        let run = vrfkit(&["export", path_arg(&replay), "--out", path_arg(&out)]);
        assert_eq!(run.code, Some(0), "{}", run.stderr);
        assert_eq!(mode(&out), requested.unwrap_or_else(|| mode(&reference)));
    }
}

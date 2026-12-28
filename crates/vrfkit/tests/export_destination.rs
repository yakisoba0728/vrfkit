//! Check directory ownership, replacement and recovery through the export CLI.

#![forbid(unsafe_code)]
#![cfg(feature = "export")]

mod common;

use std::fs;
use std::path::{Path, PathBuf};

use common::*;

const MAIN_OUTPUTS: [&str; 7] = [
    "actors.parquet",
    "events.parquet",
    "fields.parquet",
    "manifest.json",
    "movement.parquet",
    "net_guids.parquet",
    "partials.parquet",
];

const CHECKPOINT_TABLES: [&str; 7] = [
    "checkpoint_fields.parquet",
    "checkpoint_actors.parquet",
    "checkpoint_net_guids.parquet",
    "checkpoint_blocks.parquet",
    "checkpoint_guid_entries.parquet",
    "checkpoint_export_groups.parquet",
    "checkpoint_export_fields.parquet",
];

fn replay(name: &str) -> (TestDir, PathBuf) {
    let dir = scratch("export_destination", name);
    let path = dir.join("match.vrf");
    fs::write(&path, replay_preamble()).unwrap();
    (dir, path)
}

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

    let run = export(&replay_path, &out, &[]);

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
    let (dir, replay_path) = replay("many");
    let out = dir.join("userdir");
    fs::create_dir(&out).unwrap();
    let names = ["j", "a", "e", "d", "f", "i", "b", "c", "h", "g"];
    fs::write(out.join("manifest.json"), b"prior output").unwrap();
    for name in names {
        fs::write(out.join(name), name).unwrap();
    }

    let run = export(&replay_path, &out, &[]).expect_code(1);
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

#[test]
fn export_publishes_into_a_missing_or_an_empty_destination() {
    let (dir, replay_path) = replay("fresh");
    let empty = dir.join("empty");
    fs::create_dir(&empty).expect("create the empty destination");

    for out in [dir.join("missing"), empty] {
        export(&replay_path, &out, &[]).expect_code(0);
        assert_eq!(entries(&out), MAIN_OUTPUTS);
    }
    assert_eq!(entries(&dir), ["empty", "match.vrf", "missing"]);
}

#[test]
fn a_re_export_replaces_a_prior_export_and_names_the_tables_it_drops() {
    let (dir, replay_path) = replay("reexport");
    let out = dir.join("out");

    export(&replay_path, &out, &["--checkpoints"]).expect_code(0);
    let mut all = Vec::from(MAIN_OUTPUTS);
    all.extend(CHECKPOINT_TABLES);
    all.sort_unstable();
    assert_eq!(entries(&out), all);

    let second = export(&replay_path, &out, &[]).expect_code(0);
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

#[cfg(unix)]
#[test]
fn export_through_a_link_keeps_the_link_and_fills_its_target() {
    let (dir, replay_path) = replay("link_empty");
    let target = dir.join("disk").join("target");
    fs::create_dir_all(&target).unwrap();
    let out = dir.join("out");
    std::os::unix::fs::symlink("disk/target", &out).unwrap();

    let run = export(&replay_path, &out, &[]).expect_code(0);
    assert!(out.is_symlink(), "the link was replaced\n{}", run.stderr);
    assert_eq!(fs::read_link(&out).unwrap(), Path::new("disk/target"));
    assert_eq!(entries(&target), MAIN_OUTPUTS, "{}", run.stderr);
    assert_eq!(entries(&dir.join("disk")), ["target"]);
    assert_eq!(entries(&dir), ["disk", "match.vrf", "out"]);
}

#[cfg(unix)]
#[test]
fn export_through_a_link_replaces_a_prior_export_and_names_the_target() {
    let (dir, replay_path) = replay("link_prior");
    let target = dir.join("disk").join("target");
    fs::create_dir_all(&target).unwrap();
    export(&replay_path, &target, &["--checkpoints"]).expect_code(0);
    let out = dir.join("out");
    std::os::unix::fs::symlink(&target, &out).unwrap();
    let resolved = fs::canonicalize(&target).unwrap();

    let slashed = format!("{}/", out.display());
    let run = vrfkit(&["export", path_arg(&replay_path), "--out", &slashed]).expect_code(0);
    assert!(out.is_symlink(), "the link was replaced\n{}", run.stderr);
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

#[cfg(unix)]
#[test]
fn export_refuses_a_dangling_link_before_decoding() {
    let (dir, replay_path) = replay("dangling");
    let out = dir.join("out");
    std::os::unix::fs::symlink("nowhere", &out).unwrap();

    let run = export(&replay_path, &out, &["--progress"]).expect_code(1);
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
    assert!(out.is_symlink());
    assert_eq!(entries(&dir), ["match.vrf", "out"]);
}

#[test]
fn export_refuses_other_tools_tables_without_a_vrfkit_manifest() {
    let (dir, replay) = replay("foreign_manifest");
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
        let run = export(&replay, &out, &["--progress"]);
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
    let (dir, replay) = replay("permissions");
    let out = dir.join("export");
    let reference = dir.join("reference");
    fs::create_dir(&reference).unwrap();
    let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
    for requested in [None, Some(0o700), Some(0o750)] {
        if let Some(bits) = requested {
            fs::set_permissions(&out, fs::Permissions::from_mode(bits)).unwrap();
        }
        export(&replay, &out, &[]).expect_code(0);
        assert_eq!(mode(&out), requested.unwrap_or_else(|| mode(&reference)));
    }
}

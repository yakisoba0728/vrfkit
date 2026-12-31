#![forbid(unsafe_code)]
//! CLI contract over a disposable, generated IoStore tree.

mod support;

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use support::*;
use vrf_testkit::TestDir;

struct Tree(TestDir);

impl Tree {
    fn new() -> Self {
        let tree = Self(TestDir::temp());
        fs::create_dir(tree.input()).unwrap();
        tree.pair("global", 5, 0, &scripts(), &[]);
        tree
    }

    fn input(&self) -> PathBuf {
        self.0.join("Paks")
    }

    fn pair(&self, stem: &str, kind: u8, key: u64, data: &[u8], dir: &[u8]) {
        let path = self.input().join(stem);
        fs::write(
            path.with_extension("utoc"),
            toc(kind, key, data.len(), 17, dir),
        )
        .unwrap();
        fs::write(path.with_extension("ucas"), data).unwrap();
    }

    fn widget(&self, stem: &str) {
        self.pair(
            stem,
            1,
            id(ASSET),
            &package(),
            &directory(&[("Widget.uasset", 0)]),
        );
    }

    fn cmd(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_extract-component-classes"));
        cmd.arg(self.input());
        cmd
    }

    fn run(&self, args: &[&str], expected: i32) -> Output {
        let output = self.cmd().args(args).output().unwrap();
        assert_eq!(
            output.status.code(),
            Some(expected),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        output
    }
}

#[test]
fn exact_tsv_and_filtering_do_not_change_global_counts() {
    let tree = Tree::new();
    tree.widget("one");
    fs::write(tree.input().join("legacy.pak"), b"ignored").unwrap();
    let all = tree.run(&[], 0);
    let expected = format!(
        concat!(
            "instance\tkind\tclass\tclass_kind\tnative_class\tasset\texport\touter\tclass_ref\tcontainer\n",
            "Attached\tcdo_subobject\t{0}.Widget_C\texport\t{1}\t{0}\tAttached\tDefault__Widget_C\texport:Widget_C\tone\n",
            "Current_2\tgen_variable\t{1}\tscript_import\t{1}\t{0}\tCurrent_GEN_VARIABLE_2\tDefault__Widget_C\tscript:{2:#018x}\tone\n",
            "Remote\tgen_variable\t{0}.Widget_C\tpackage_import\t{1}\t{0}\tRemote_GEN_VARIABLE\t\tpackage:{0}#0x0000000000000071\tone\n"
        ),
        ASSET,
        NATIVE,
        native(NATIVE)
    );
    assert_eq!(String::from_utf8(all.stdout).unwrap(), expected);
    let filtered = tree.run(
        &[
            "--format",
            "json",
            "--name",
            "Current_2",
            "--name",
            "Absent",
            "--kind",
            "gen_variable",
        ],
        0,
    );
    let json = String::from_utf8(filtered.stdout).unwrap();
    for literal in [
        "\"gen_variable\": 2,",
        "\"cdo_subobject\": 1,",
        "\"gen_variable_numbered\": 1,",
        "\"class_kind.package_import\": 1,",
        "\"class_kind.bad_index\": 0",
        "\"legacy_paks_not_read\": 1,",
        "\"script_hash_matches\": 3,",
        "\"name\": \"global\"",
        "\"name\": \"one\"",
    ] {
        assert!(json.contains(literal), "{literal}");
    }
    assert_eq!(json.matches("\"instance\":").count(), 1);
    assert!(json.contains("\"instance\": \"Current_2\""));
    assert!(json.ends_with("\n}\n"));
    let log = String::from_utf8(filtered.stderr).unwrap();
    assert!(log.contains("not found: Absent"));
    assert!(log.contains("not read (legacy .pak): legacy.pak"));
    assert!(log.ends_with("OK: every package read, every self-check held\n"));
}

#[test]
fn worker_count_does_not_affect_duplicate_definitions_rows_or_diagnostics() {
    let tree = Tree::new();
    for name in ["c", "a", "b", "d"] {
        tree.widget(name);
    }
    let single = tree.run(&["--jobs", "1", "--format", "json"], 0);
    let many = tree.run(&["--jobs", "12", "--format", "json"], 0);
    assert_eq!(single.stdout, many.stdout);
    assert_eq!(single.stderr, many.stderr);
    let data = String::from_utf8(single.stdout).unwrap();
    assert!(data.contains("\"duplicate_class_keys\": 3,"));
    assert!(data.contains("\"conflicting_class_keys\": 0,"));
    assert_eq!(data.matches("\"instance\":").count(), 12);
}

#[test]
fn mixed_case_files_are_paired_and_legacy_directories_are_not_files() {
    let tree = Tree::new();
    tree.widget("one");
    let dir = tree.input();
    for (old, new) in [
        ("global.utoc", "Global.UTOC"),
        ("global.ucas", "GLOBAL.UcAs"),
        ("one.utoc", "one.uTOc"),
        ("one.ucas", "one.UCAS"),
    ] {
        // Use an intermediate name on case-insensitive filesystems.
        fs::rename(dir.join(old), dir.join("renaming")).unwrap();
        fs::rename(dir.join("renaming"), dir.join(new)).unwrap();
    }
    fs::create_dir(dir.join("nested.utoc")).unwrap();
    fs::create_dir(dir.join("other.pak")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;

        symlink(dir.join("nested.utoc"), dir.join("alias.utoc")).unwrap();
        symlink(dir.join("other.pak"), dir.join("alias.pak")).unwrap();
    }
    fs::write(dir.join("nested.utoc/ignore.utoc"), b"ignored").unwrap();
    fs::write(dir.join("legacy.PAK"), b"ignored").unwrap();
    let result = tree.run(&["--format", "json"], 0);
    let json = String::from_utf8(result.stdout).unwrap();
    assert!(json.contains("\"legacy_paks_not_read\": 1,"));
    assert!(json.contains("\"containers\": 1,"));
    assert!(json.contains("\"packages_read\": 1,"));
    assert_eq!(json.matches("\"instance\":").count(), 3);
    assert!(
        String::from_utf8(result.stderr)
            .unwrap()
            .contains("legacy.PAK")
    );
}

#[test]
fn a_directory_has_no_data_file_size_or_modification_time() {
    let tree = Tree::new();
    tree.widget("one");
    let data = tree.input().join("one.ucas");
    fs::remove_file(&data).unwrap();
    fs::create_dir(data).unwrap();
    let result = tree.run(&["--format", "json"], 1);
    let json = String::from_utf8(result.stdout).unwrap();
    assert!(json.contains("\"ucas_bytes\": null, \"ucas_modified_unix\": null"));
    assert!(json.contains("\"packages_failed\": 1,"));
    assert!(json.contains("\"packages_read\": 0,"));
    assert!(
        String::from_utf8(result.stderr)
            .unwrap()
            .contains("expected a regular file")
    );
}

#[test]
fn absent_data_does_not_reuse_a_neighboring_container_handle() {
    let tree = Tree::new();
    for name in ["a", "b", "c"] {
        tree.widget(name);
    }
    fs::remove_file(tree.input().join("b.ucas")).unwrap();
    let serial = tree.run(&["--jobs", "1", "--format", "json"], 1);
    let parallel = tree.run(&["--jobs", "3", "--format", "json"], 1);
    assert_eq!(serial.stdout, parallel.stdout);
    assert_eq!(serial.stderr, parallel.stderr);
    let json = String::from_utf8(serial.stdout).unwrap();
    assert!(json.contains("\"ucas_bytes\": null, \"ucas_modified_unix\": null"));
    assert!(json.contains("\"packages_read\": 2,"));
    assert!(json.contains("\"packages_failed\": 1,"));
    assert_eq!(json.matches("\"instance\":").count(), 6);
    assert!(
        String::from_utf8(serial.stderr)
            .unwrap()
            .contains("b entry 0")
    );
}

#[test]
fn empty_script_map_and_no_readable_packages_each_fail_self_checks() {
    let tree = Tree::new();
    tree.widget("one");
    tree.pair("global", 5, 0, &[0; 8], &[]);
    let result = tree.run(&["--format", "json"], 1);
    let json = String::from_utf8(result.stdout).unwrap();
    assert!(json.contains("\"script_objects\": 0,"));
    assert!(json.contains("\"class_kind.script_import_unresolved\": 1,"));
    assert_eq!(json.matches("\"instance\":").count(), 3);
    tree.pair("global", 5, 0, &scripts(), &[]);
    fs::write(tree.input().join("one.utoc"), b"bad").unwrap();
    let result = tree.run(&["--format", "json"], 1);
    let json = String::from_utf8(result.stdout).unwrap();
    assert!(json.contains("\"containers_failed\": 1,"));
    assert!(json.contains("\"packages_read\": 0,"));
    assert_eq!(json.matches("\"instance\":").count(), 0);
}

#[test]
fn setup_and_usage_failures_produce_no_listing() {
    let tree = Tree::new();
    assert!(tree.run(&[], 2).stdout.is_empty());
    tree.widget("good");
    for args in [
        &["--help"][..],
        &["--format", "yaml"],
        &["--name"],
        &["--jobs", "0"],
        &["--bad\nOK: forged\u{1b}"],
    ] {
        let r = tree.run(args, 2);
        let err = String::from_utf8(r.stderr).unwrap();
        assert!(err.contains("usage:"));
        assert!(!err.contains("\nOK:") && !err.contains('\u{1b}'));
        assert!(r.stdout.is_empty());
    }
    fs::write(tree.input().join("global.utoc"), b"bad").unwrap();
    let r = tree.run(&[], 2);
    assert!(r.stdout.is_empty());
    assert!(String::from_utf8(r.stderr).unwrap().contains("global.utoc"));
}

#[test]
fn unreadable_inputs_keep_readable_rows_and_fail_the_self_check() {
    let tree = Tree::new();
    tree.widget("ok");
    fs::write(tree.input().join("broken.utoc"), b"bad").unwrap();
    tree.pair("invalid", 1, 1, &[0; 20], &[]);
    let result = tree.run(&["--format", "json"], 1);
    let text = String::from_utf8(result.stdout).unwrap();
    assert!(text.contains("\"containers_failed\": 1,"));
    assert!(text.contains("\"packages_failed\": 1,"));
    assert!(text.contains("\"packages_read\": 1,"));
    assert_eq!(text.matches("\"instance\":").count(), 3);
    let log = String::from_utf8(result.stderr).unwrap();
    assert!(log.contains("FAILED: the listing above is incomplete"));
    assert!(log.contains("invalid entry 0 (unindexed)"));
}

#[test]
fn duplicate_links_do_not_hide_missing_package_files() {
    let tree = Tree::new();
    tree.widget("ok");
    let links = directory(&[("Lost.uasset", 0), ("Missing.umap", 4), ("bulk.ubulk", 0)]);
    tree.pair("bulk", 2, 0, &[4], &links);
    let result = tree.run(&["--format", "json"], 1);
    let text = String::from_utf8(result.stdout).unwrap();
    assert!(text.contains("\"package_files_not_package_chunks\": 2,"));
    assert!(text.contains("\"indexed_files_dropped\": 2,"));
    assert!(text.contains("\"indexed_files\": 4,"));
}

#[test]
fn mismatched_package_id_refuses_local_class_but_preserves_imports() {
    let tree = Tree::new();
    tree.widget("good");
    tree.pair("bad", 1, 0, &package(), &directory(&[("wrong.uasset", 0)]));
    let listing = String::from_utf8(tree.run(&["--format", "json"], 1).stdout).unwrap();
    assert!(listing.contains("\"package_id_mismatches\": 1,"));
    assert!(listing.contains("\"file_stem_mismatches\": 1,"));
    assert!(listing.contains("\"class_kind.export_unresolved\": 1,"));
    assert!(listing.contains("\"class_kind.package_import\": 2,"));
}

#[test]
fn destination_inside_tree_rejected_and_external_hard_link_replaced() {
    let tree = Tree::new();
    tree.widget("one");
    let source = tree.input().join("global.ucas");
    let original = fs::read(&source).unwrap();
    for target in [
        source.clone(),
        tree.input().join("new.tsv"),
        tree.input().join("../Paks/out.tsv"),
    ] {
        let r = tree.cmd().arg("--out").arg(target).output().unwrap();
        assert_eq!(r.status.code(), Some(2));
        assert!(
            String::from_utf8(r.stderr)
                .unwrap()
                .contains("outside PAKS_DIR")
        );
    }
    let external = tree.0.join("out.tsv");
    fs::hard_link(&source, &external).unwrap();
    let r = tree.cmd().arg("--out").arg(&external).output().unwrap();
    assert_eq!(r.status.code(), Some(0));
    assert!(r.stdout.is_empty());
    assert!(
        fs::read_to_string(&external)
            .unwrap()
            .starts_with("instance\tkind\t")
    );
    assert_eq!(fs::read(&source).unwrap(), original);
    assert_eq!(fs::read_dir(&tree.0).unwrap().count(), 2);
}

#[cfg(unix)]
#[test]
fn symlink_outputs_and_non_unicode_option_text_are_rejected() {
    use std::os::unix::{ffi::OsStrExt, fs::symlink};
    let tree = Tree::new();
    tree.widget("one");
    let alias = tree.0.join("alias");
    let file = tree.0.join("file");
    symlink(tree.input(), &alias).unwrap();
    symlink(tree.input().join("global.utoc"), &file).unwrap();
    for target in [alias.join("out"), file] {
        let r = tree.cmd().arg("--out").arg(target).output().unwrap();
        assert_eq!(r.status.code(), Some(2));
    }
    let r = tree
        .cmd()
        .arg("--name")
        .arg(std::ffi::OsStr::from_bytes(b"\xff"))
        .output()
        .unwrap();
    assert_eq!(r.status.code(), Some(2));
    assert!(String::from_utf8(r.stderr).unwrap().contains("UTF-8"));
    let out = tree.0.join(std::ffi::OsStr::from_bytes(b"listing-\xff"));
    let r = tree.cmd().arg("--out").arg(&out).output().unwrap();
    assert_eq!(r.status.code(), Some(0));
    assert!(out.is_file());
}

#[cfg(target_os = "linux")]
#[test]
fn usage_error_status_survives_failed_diagnostics() {
    let full = fs::OpenOptions::new()
        .write(true)
        .open("/dev/full")
        .unwrap();
    let status = Command::new(env!("CARGO_BIN_EXE_extract-component-classes"))
        .stderr(full)
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(2));
}

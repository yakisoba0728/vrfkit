#![forbid(unsafe_code)]

//! No game files are required. Derive valid and invalid cases from small
//! encoders independent of the parser.

use super::binary::{Name, Reader, names};
use super::objects::{Scripts, package_id, path, script_id};
use super::package::Package;
use super::scan::{Classes, Definition, KINDS, Reference, inspect};
use super::storage::{Container, DataFiles, guard_codec};
use super::support::*;
use super::toc::Toc;
use super::{cli, index, output, report};
use std::io::Cursor;
use std::path::Path;
use vrf_testkit::TestDir;

fn container(bytes: &[u8]) -> Container {
    Container {
        name: "synthetic".into(),
        path: Default::default(),
        toc: Toc::parse(bytes).unwrap(),
    }
}

#[test]
fn bounded_reads_preserve_position_and_text_encoding() {
    let mut r = Reader::new(
        &[
            2, 0, 0, 0, 0xe9, 0, 0xfe, 0xff, 0xff, 0xff, 0xac, 0x20, 0, 0,
        ],
        "strings",
    );
    assert_eq!(r.string().unwrap(), "\u{e9}");
    assert_eq!(r.string().unwrap(), "\u{20ac}");
    let old = r.offset();
    assert!(r.take(usize::MAX).is_err());
    assert_eq!(old, r.offset());
    assert!(
        Reader::new(&[1, 0, 0, 0, b'x'], "missing nul")
            .string()
            .is_err()
    );
    assert!(
        Reader::new(&i32::MIN.to_le_bytes(), "overflow")
            .string()
            .is_err()
    );
    assert!(Reader::new(&[255; 4], "negative").count(4).is_err());
    assert!(Reader::new(&[1, 0, 0, 0], "empty").count(0).is_err());
    assert_eq!(Reader::new(&[1, 0, 0, 0, 1], "one").count(0).unwrap(), 1);
    for malformed in [
        [0xfe, 0xff, 0xff, 0xff, 0, 0xd8, 0, 0],
        [0xfe, 0xff, 0xff, 0xff, 0, 0, 1, 0],
    ] {
        assert!(Reader::new(&malformed, "wide").string().is_err());
    }
    assert!(
        Reader::new(&[0; 4], "overflow")
            .table(usize::MAX, 8)
            .is_err()
    );
}

#[test]
fn name_batches_require_exact_byte_totals_and_unaligned_wide_text() {
    let words = ["a", "\u{10400}", "q"];
    let mut data = batch(&words);
    let table = names(&mut Reader::new(&data, "names")).unwrap();
    assert_eq!(table, words);
    let n = Name::read(&mut Reader::new(&[1, 0, 0, 0xc0, 3, 0, 0, 0], "name")).unwrap();
    assert_eq!(n.render(&table).unwrap(), "\u{10400}_2");
    let code = 16 + 3 * 8 + 2;
    data[code + 1] = 1;
    assert!(names(&mut Reader::new(&data, "short pair")).is_err());
    data[code + 1] = 3;
    assert!(names(&mut Reader::new(&data, "long pair")).is_err());
    data[8] ^= 1;
    assert!(names(&mut Reader::new(&data, "version")).is_err());
    let mut one = batch(&["abc"]);
    one[25] = 2;
    assert!(names(&mut Reader::new(&one, "unused")).is_err());
}

#[test]
fn city_hash_matches_package_and_script_indices() {
    assert_eq!(
        package_id("/Game/Labels/Premier/Rewards/V25A5PremierRewards_Label"),
        0x8b5e0d5090f3bdb6
    );
    assert_eq!(
        script_id("/Script/ShooterGame.EquippableStateMachineComponent"),
        0x61029df251936cb5
    );
    assert_eq!(script_id("/Script/A.B:C"), script_id("/script/a/b/c"));
    assert_ne!(package_id("A.B"), package_id("a/b"));
    let unicode = "/Script/\u{dc}.\u{130}:\u{10400}";
    let folded: Vec<u8> = "/script/\u{fc}/\u{130}/\u{10428}"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    let expected = (cityhasher::hash::<u64>(folded) & ((1 << 62) - 1)) | (1 << 62);
    assert_eq!(script_id(unicode), expected);
    for n in [1, 95, 96, 97, 4097] {
        assert_eq!(package_id(&"Ab".repeat(n)), id(&"ab".repeat(n)));
    }
}

#[test]
fn paths_keep_package_and_subobject_separators_and_bound_cycles() {
    let nodes = [(NULL, "A"), (0, "B"), (1, "C"), (2, "D")];
    let by_id = |i: u64| nodes.get(i as usize).copied();
    assert_eq!(path(None, 3, by_id).as_deref(), Some("A.B:C.D"));
    assert_eq!(path(Some("P"), 2, by_id).as_deref(), Some("P.A:B.C"));
    assert_eq!(path(None, NULL, by_id), None);
    assert_eq!(path(None, 5, by_id), None);
    assert_eq!(path(None, 0, |i| Some((i, "loop"))), None);
    let parent = |i: u64| Some((i.wrapping_sub(1), "a"));
    assert!(path(None, 64, parent).is_some());
    assert!(path(None, 65, parent).is_none());
    assert!(path(Some("P"), 64, parent).is_none());
}

#[test]
fn incorrect_script_indices_are_counted_and_never_used() {
    let mut bytes = scripts();
    let original = Scripts::parse(&bytes).unwrap();
    assert_eq!(
        (original.total, original.resolved, original.verified()),
        (3, 3, 3)
    );
    assert_eq!(original.get(native(NATIVE)), Some(NATIVE));
    let last = bytes.len() - 32;
    bytes[last + 8] ^= 1;
    let mismatch = Scripts::parse(&bytes).unwrap();
    assert_eq!((mismatch.resolved, mismatch.verified()), (3, 2));
    assert_eq!(mismatch.get(native(NATIVE) ^ 1), None);
    bytes[last + 8..last + 16].copy_from_slice(&native("/Script/Widgets").to_le_bytes());
    assert!(Scripts::parse(&bytes).is_err());
    bytes[last + 8..last + 16].fill(0);
    assert!(Scripts::parse(&bytes).is_err());
    let mut tail = scripts();
    tail.push(0);
    assert!(Scripts::parse(&tail).is_err());
}

#[test]
fn every_truncated_structure_fails_without_panicking() {
    let package = package();
    let scripts = scripts();
    let directory = directory(&[("Widget.uasset", 0)]);
    let toc = toc(1, id(ASSET), package.len(), 13, &directory);
    for n in 0..package.len() {
        assert!(Package::parse(&package[..n]).is_err(), "{n}");
    }
    for n in 0..scripts.len() {
        assert!(Scripts::parse(&scripts[..n]).is_err(), "{n}");
    }
    for n in 1..directory.len() {
        assert!(index::listing(&directory[..n]).is_err(), "{n}");
    }
    for n in 0..toc.len() {
        assert!(Toc::parse(&toc[..n]).is_err(), "{n}");
    }
}

#[test]
fn zen_regions_are_ordered_aligned_and_exhaustive() {
    let bytes = package();
    let parsed = Package::parse(&bytes).unwrap();
    assert_eq!(
        (
            &*parsed.path,
            parsed.exports.len(),
            parsed.hashes.as_slice()
        ),
        (ASSET, 5, &[0x71][..])
    );
    assert_eq!(parsed.imports, [ASSET]);
    let first = u32::from_le_bytes(bytes[24..28].try_into().unwrap());
    let exported = first as usize + 8;
    for (at, v) in [
        (0, 1),
        (4, 50),
        (8, 300),
        (24, 51),
        (28, first + 1),
        (32, first + 7),
        (36, first + 8 + 71),
        (40, u32::MAX),
        (48, first),
        (first as usize - 8, 10),
        (exported + 16, 100),
    ] {
        let mut bad = bytes.clone();
        put(&mut bad, at, v);
        assert!(Package::parse(&bad).is_err(), "offset {at}");
    }
    let mut longer = bytes.clone();
    longer.push(0);
    assert!(Package::parse(&longer).is_ok());
    put(&mut longer, 4, bytes.len() as u32 + 1);
    assert!(Package::parse(&longer).is_err());
}

#[test]
fn extracted_templates_keep_numbers_native_ancestors_and_ref_kinds() {
    let scripts = Scripts::parse(&scripts()).unwrap();
    let scan = inspect(
        Package::parse(&package()).unwrap(),
        id(ASSET),
        Some("root/wIDGet.UASSET"),
        &scripts,
    )
    .unwrap();
    assert!(scan.matching_id);
    assert_eq!(scan.matching_stem, Some(true));
    assert_eq!(scan.classes.len(), 1);
    let mut classes = Classes::default();
    for (key, def) in scan.classes {
        classes.add(key, def);
    }
    let [generated, attached, remote] = &scan.templates[..] else {
        panic!("three component exports")
    };
    assert_eq!(generated.kind, "gen_variable");
    assert!(generated.numbered);
    assert_eq!(generated.export, "Current_GEN_VARIABLE_2");
    assert_eq!(generated.instance, "Current_2");
    assert_eq!(generated.outer, "Default__Widget_C");
    assert_eq!(attached.kind, "cdo_subobject");
    for (candidate, kind) in [
        (generated, "script_import"),
        (attached, "export"),
        (remote, "package_import"),
    ] {
        let resolved = classes.resolve(&scripts, &candidate.reference, true);
        assert_eq!(resolved.native, NATIVE);
        assert_eq!(KINDS[resolved.kind], kind);
    }
    assert_eq!(
        classes.resolve(&scripts, &attached.reference, false).class,
        "?"
    );
    assert_eq!(
        classes.resolve(&scripts, &remote.reference, false).class,
        "/Game/Widgets/Widget.Widget_C"
    );
}

#[test]
fn conflicts_stay_unresolved_and_parent_cycles_are_bounded() {
    let scripts = Scripts::default();
    let key = (1, 2);
    let make = |name: &str| Definition {
        name: name.into(),
        parent: Reference::Local(key, "cycle".into()),
    };
    let r = Reference::Local(key, "cycle".into());
    let mut classes = Classes::default();
    classes.add(key, make("one"));
    classes.add(key, make("one"));
    let first = classes.resolve(&scripts, &r, true);
    assert_eq!((first.class, first.native), ("one", "?"));
    classes.add(key, make("two"));
    classes.add(key, make("one"));
    assert_eq!((classes.duplicates, classes.conflicts), (3, 1));
    assert_eq!(classes.resolve(&scripts, &r, true).class, "?");
    for (reference, kind) in [
        (Reference::Native(7), 1),
        (Reference::Imported(key, "x".into()), 3),
        (r, 5),
        (Reference::Null, 6),
        (Reference::Invalid("x".into()), 7),
    ] {
        let missing = classes.resolve(&scripts, &reference, true);
        assert_eq!(
            (missing.class, missing.native, missing.kind),
            ("?", "?", kind)
        );
    }
}

#[test]
fn directory_walk_detects_cycles_missing_links_and_budget_exhaustion() {
    let bytes = directory(&[("X", 0), ("Y", 7)]);
    assert_eq!(
        index::walk(&bytes, 5).unwrap(),
        [("/X".into(), 0), ("/Y".into(), 7)]
    );
    assert!(index::walk(&bytes, 4).is_err());
    for (at, v) in [
        (14, 0),
        (14, 1),
        (18, 0),
        (18, 2),
        (22, u32::MAX),
        (26, u32::MAX),
        (30, 2),
        (34, 0),
        (34, 2),
        (34, u32::MAX),
        (46, 0),
    ] {
        let mut data = bytes.clone();
        put(&mut data, at, v);
        assert!(index::listing(&data).is_err(), "offset {at}");
    }
    let mut nested = bytes;
    put(&mut nested, 6, 2);
    put(&mut nested, 14, 1);
    put(&mut nested, 22, u32::MAX);
    let child = [1u32, u32::MAX, u32::MAX, 0];
    nested.splice(26..26, child.into_iter().flat_map(u32::to_le_bytes));
    assert_eq!(
        index::listing(&nested).unwrap(),
        [("/Y/X".into(), 0), ("/Y/Y".into(), 7)]
    );
    put(&mut nested, 34, 1);
    assert!(index::listing(&nested).is_err());
    // An unlinked directory can go unnoticed even if all files are reachable.
    put(&mut nested, 14, u32::MAX);
    put(&mut nested, 22, 0);
    nested[30..42].fill(0xff);
    assert!(index::listing(&nested).unwrap_err().contains("unreachable"));
}

#[test]
fn empty_directory_tables_and_the_mount_point_have_distinct_budgets() {
    let mut empty = directory(&[]);
    assert_eq!(index::walk(&empty, 1).unwrap(), []);
    assert!(index::walk(&empty, 0).is_err());
    put(&mut empty, 6, 0);
    empty.drain(10..26);
    assert_eq!(index::walk(&empty, 0).unwrap(), []);
    let mut unmounted = directory(&[("File", 0)]);
    put(&mut unmounted, 6, 0);
    unmounted.drain(10..26);
    assert!(
        index::listing(&unmounted)
            .unwrap_err()
            .contains("directory 0")
    );
}

#[test]
fn toc_checks_encryption_version_partition_signatures_and_references() {
    let base = toc(1, 7, 9, 8, &[]);
    for (at, v) in [
        (0, 0),
        (16, 8),
        (20, 100),
        (24, u32::MAX),
        (28, u32::MAX),
        (32, 13),
        (36, 1),
        (44, 0),
        (44, (1 << 24) + 1),
        (48, 7),
        (52, 2),
        (64, 1),
        (80, 2),
        (84, u32::MAX),
        (96, u32::MAX),
    ] {
        let mut data = base.clone();
        put(&mut data, at, v);
        assert!(Toc::parse(&data).is_err(), "offset {at}");
    }
    let mut bad_method = base.clone();
    bad_method[177] = 1;
    assert!(Toc::parse(&bad_method).is_err());
    let mut past_end = base.clone();
    past_end[165] = 17;
    assert!(Toc::parse(&past_end).is_err());
    let mut signed = base;
    signed[80] = 4;
    let mut signatures = 4i32.to_le_bytes().to_vec();
    signatures.extend([0; 48]);
    signed.splice(190..190, signatures);
    assert_eq!(Toc::parse(&signed).unwrap().blocks.len(), 2);
    put(&mut signed, 190, u32::MAX);
    assert!(Toc::parse(&signed).is_err());
}

#[test]
fn toc_obeys_endianness_hash_tables_and_unflagged_directory_extent() {
    let key = 0x08_07_06_05_04_03_02_01;
    let mut bytes = toc(1, key, 0x10_0001, 0x10_0001, &[1, 2, 3]);
    bytes[80] = 0;
    put(&mut bytes, 84, 2);
    put(&mut bytes, 96, 1);
    bytes[166..171].copy_from_slice(&[1, 2, 3, 4, 5]);
    bytes.splice(166..166, [0xa5; 12]);
    let toc = Toc::parse(&bytes).unwrap();
    assert!(toc.directory.is_empty());
    assert_eq!(toc.chunks[0].id, key);
    assert_eq!(toc.chunks[0].size, 0x10_0001);
    assert_eq!(toc.blocks[0].offset, 0x05_04_03_02_01);
    assert_eq!(toc.blocks[0].decoded, 0x10_0001);
    put(&mut bytes, 96, 0);
    assert!(Toc::parse(&bytes).is_err());
}

#[test]
fn exact_data_name_wins_over_ambiguous_case_folded_matches() {
    let dir = TestDir::temp();
    let table = dir.join("Sample.utoc");
    std::fs::write(&table, toc(1, 0, 1, 1, &[])).unwrap();
    let mut files = DataFiles::new();
    files.insert(
        "sample.ucas".into(),
        vec![dir.join("Sample.UCAS"), dir.join("sAMPLE.ucas")],
    );
    assert!(matches!(Container::open(&table, &files), Err(e) if e.contains("ambiguous")));
    let exact = table.with_extension("ucas");
    files
        .get_mut(std::ffi::OsStr::new("sample.ucas"))
        .unwrap()
        .push(exact.clone());
    assert_eq!(Container::open(&table, &files).unwrap().path, exact);
}

#[test]
fn virtual_offsets_require_intact_intermediate_blocks() {
    let bytes: Vec<_> = (0..24).collect();
    let mut c = container(&toc(1, 7, 24, 8, &[]));
    c.toc.chunks[0].start = 3;
    c.toc.chunks[0].size = 17;
    let mut file = Cursor::new(&bytes);
    assert_eq!(c.read(&mut file, 0, Some(99)).unwrap(), bytes[3..20]);
    assert_eq!(c.read(&mut file, 0, Some(0)).unwrap(), []);
    assert!(c.read(&mut file, 1, Some(1)).is_err());
    for len in [0, 4, 10] {
        c.toc.blocks[0].stored = len;
        c.toc.blocks[0].decoded = len;
        assert!(c.read(&mut file, 0, Some(99)).is_err());
        if len == 4 {
            assert_eq!(c.read(&mut file, 0, Some(1)).unwrap(), [3]);
        }
    }
    c.toc.blocks[0].decoded = 7;
    assert!(c.read(&mut file, 0, Some(2)).is_err());
}

#[test]
fn spanning_summary_stops_before_the_package_body_and_obeys_cap() {
    let mut bytes = package();
    let header = bytes.clone();
    let c = container(&toc(1, 7, bytes.len() + 300, 3, &[]));
    bytes.resize(bytes.len().next_multiple_of(3), 0);
    let mut data = Cursor::new(&bytes);
    assert_eq!(c.read(&mut data, 0, None).unwrap(), header);
    assert!(c.read(&mut data, 0, Some(u64::MAX)).is_err());
    let mut c = container(&toc(1, 7, 8, 8, &[]));
    c.toc.chunks[0].size = 65 << 20;
    let mut huge = vec![0; 8];
    put(&mut huge, 4, 65 << 20);
    let mut file = Cursor::new(huge);
    for limit in [None, Some(u64::MAX)] {
        assert!(
            c.read(&mut file, 0, limit)
                .unwrap_err()
                .contains("67108864-byte limit")
        );
    }
}

#[test]
fn oodle_requires_exact_consumption_and_a_known_method() {
    let mut bytes = toc(1, 7, 8, 8, &[]);
    put(&mut bytes, 36, 1);
    let mut method = [0; 32];
    method[..5].copy_from_slice(b"Oodle");
    bytes.splice(178..178, method);
    bytes[177] = 1;
    bytes[171] = 10;
    let mut c = container(&bytes);
    let mut file = Cursor::new([0x4c, 6, 1, 2, 3, 4, 5, 6, 7, 8, 9]);
    assert_eq!(
        c.read(&mut file, 0, Some(8)).unwrap(),
        [1, 2, 3, 4, 5, 6, 7, 8]
    );
    c.toc.blocks[0].stored = 11;
    assert!(
        c.read(&mut file, 0, Some(8))
            .unwrap_err()
            .contains("unread")
    );
    c.toc.blocks[0].stored = 4;
    assert!(c.read(&mut file, 0, Some(8)).is_err());
    c.toc.codecs[0] = "Unknown".into();
    assert!(
        c.read(&mut file, 0, Some(8))
            .unwrap_err()
            .contains("Unknown")
    );
}

#[test]
fn mermaid_truncation_and_codec_unwinds_are_package_errors() {
    let mut c = container(&toc(1, 7, 64, 64, &[]));
    let short = [0x0c, 10, 0, 0, 7, 0x88, 0, 5, 0, 0, 0, 0, 0];
    c.toc.codecs.push("Oodle".into());
    c.toc.blocks[0].method = 1;
    c.toc.blocks[0].stored = short.len();
    let result = c.read(&mut Cursor::new(short), 0, Some(64));
    assert!(result.unwrap_err().contains("Oodle"));
    assert_eq!(
        guard_codec::<()>(|| panic!("inner")).unwrap_err(),
        "decoder panicked: inner"
    );
    assert_eq!(
        guard_codec::<()>(|| std::panic::panic_any(0u32)).unwrap_err(),
        "decoder panicked: non-string panic payload"
    );
    assert_eq!(guard_codec(|| Ok(3)), Ok(3));
}

#[test]
fn arguments_and_terminal_output_have_separate_escaping() {
    let parse = |words: &[&str]| cli::parse(words.iter().copied().map(Into::into));
    for args in [
        &["--jobs", "0"][..],
        &["--kind", "none"],
        &["--format", "bad"],
        &["a", "b"],
        &["--out"],
        &["--other"],
    ] {
        assert!(parse(args).is_err());
    }
    let opts = parse(&[
        "--name",
        "A",
        "folder",
        "--jobs",
        "12",
        "--name",
        "A",
        "--kind",
        "gen_variable",
        "--kind",
        "all",
    ])
    .unwrap();
    assert_eq!(opts.names.len(), 1);
    assert_eq!((opts.jobs, opts.kind), (12, None));
    let message = report::diagnostic("a\nb\u{1b}\u{202e}");
    assert!(!message.contains(['\n', '\u{1b}', '\u{202e}']));
    let mut r = report::Report::default();
    r.rows.push(report::Row {
        instance: "a\t\\\n\u{1f4a1}".into(),
        kind: "gen_variable",
        asset: String::new(),
        export: String::new(),
        class: String::new(),
        category: KINDS[0],
        native: String::new(),
        outer: String::new(),
        reference: String::new(),
        container: String::new(),
    });
    assert!(r.tsv().contains("a\\t\\\\\\n\u{1f4a1}"));
    assert!(r.json(Path::new(".")).contains("a\\t\\\\\\n\\ud83d\\udca1"));
}

#[test]
fn failed_publish_retains_old_data_and_removes_sibling() {
    let dir = TestDir::temp();
    let target = dir.join("report.tsv");
    std::fs::write(&target, b"keep").unwrap();
    assert!(output::replace(&target, |_| Err(std::io::Error::other("stop"))).is_err());
    assert_eq!(std::fs::read(&target).unwrap(), b"keep");
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
    std::fs::remove_file(&target).unwrap();
    assert!(output::replace(&target, |_| std::fs::create_dir(&target)).is_err());
    assert!(target.is_dir());
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
}

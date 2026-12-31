//! Exercise the build script in the contract test binary with in-memory inputs.
//! Malformed test cases are never written back to the empirical tables.

use super::*;
use std::panic::catch_unwind;

#[test]
fn compiler_is_reproducible_and_only_reads_the_runtime_manifest() {
    assert_eq!(INPUTS.len(), 20);
    let artifacts = compile();
    for (name, generated) in artifacts {
        let original =
            std::fs::read_to_string(std::path::Path::new(env!("OUT_DIR")).join(name)).unwrap();
        assert_eq!(generated.len(), original.len(), "{name}");
        assert!(generated == original, "compiler drift in {name}");
    }
}

#[test]
fn pools_reuse_exact_ranges_and_reject_truncation() {
    let mut strings = Strings::default();
    let first = strings.intern(" Character ");
    assert_ne!(strings.intern("Character"), first);
    assert_eq!(strings.intern(" Character "), first);
    assert_eq!(strings.bytes, " Character Character");
    let limit = 1 << Strings::LENGTH_BITS;
    strings.intern(&"x".repeat(limit - 1));
    assert!(catch_unwind(|| Strings::default().intern(&"x".repeat(limit))).is_err());
    assert!(catch_unwind(|| Strings::default().intern("\u{e9}")).is_err());
    assert!(
        catch_unwind(|| {
            let mut full = Strings {
                bytes: "x".repeat(1 << (32 - Strings::LENGTH_BITS)),
                ..Strings::default()
            };
            full.intern("y");
        })
        .is_err()
    );

    let mut pool = Vec::new();
    let list = intern_slice(&mut pool, vec![7, 1, 7]);
    assert_eq!(intern_slice(&mut pool, vec![7, 1, 7]), list);
    assert_eq!(intern_slice(&mut pool, vec![1, 7]), "SliceRef(1,3)");
    assert_eq!(intern_slice(&mut pool, vec![]), "SliceRef(0,0)");
    assert_eq!(pool, [7, 1, 7]);
    assert!(catch_unwind(|| intern_slice(&mut vec![0; usize::from(u16::MAX)], vec![1])).is_err());
}

fn rejected(input: &Input, text: &str) {
    assert!(
        catch_unwind(|| parse(input, text)).is_err(),
        "accepted malformed {}",
        input.path
    );
}

#[test]
fn column_counts_and_logical_keys_are_checked_on_every_table() {
    for input in INPUTS {
        let row = input.source.lines().find(|s| !s.starts_with('#')).unwrap();
        let mut extra = input.source.to_string();
        extra.push_str(row);
        extra.push('\n');
        rejected(input, &extra);
        rejected(
            input,
            &input.source.replacen(row, &format!("{row}\textra"), 1),
        );
        rejected(
            input,
            &input
                .source
                .replacen(row, row.rsplit_once('\t').unwrap().0, 1),
        );
        rejected(input, &input.source.replacen(row, "", 1));
        rejected(
            input,
            &input
                .source
                .replacen(&input.columns.replace(' ', "\t"), "header", 1),
        );
        if input.source.contains("11.06 11.07") {
            rejected(
                input,
                &input.source.replacen("11.06 11.07", "11.07 11.06", 1),
            );
        }
    }
}

fn tables() -> Tables<'static> {
    INPUTS
        .iter()
        .map(|input| {
            let name = input
                .path
                .rsplit('/')
                .next()
                .unwrap()
                .strip_suffix(".tsv")
                .unwrap();
            (name, parse(input, input.source))
        })
        .collect()
}

#[test]
fn masks_counts_and_scalar_types_have_closed_domains() {
    let case = &INPUTS[4];
    let row = &parse(case, case.source)[0];
    for invalid in ["", "0-1", "+2", "03", "-7", "4294967296"] {
        assert!(catch_unwind(|| row.number(invalid)).is_err());
    }
    for bad in [
        "-",
        "-----------------------------",
        "BBBBBBBBBBBBBBBBBBBBBBBBBBBBX",
    ] {
        assert!(catch_unwind(|| row.streams(bad, false)).is_err());
    }
    for bad in ["thing", "code", "code0", "code9", "code03", "quant42"] {
        assert!(catch_unwind(|| reflection::scalar(row, bad)).is_err());
    }
}

#[test]
fn client_and_wire_cross_checks_fail_before_emitting_bad_descriptors() {
    let mut data = tables();
    data.get_mut("classes").unwrap()[0].cells[8] = "12@BBBBBBBBBBBBBBBBBBBBBBBBBBBBB";
    assert!(catch_unwind(|| client::emit(&data, &mut Strings::default())).is_err());
    data.get_mut("members").unwrap()[0].cells[0] = "1";
    assert!(catch_unwind(|| reflection::emit(&data, &mut Strings::default())).is_err());
    data.get_mut("methods").unwrap()[0].cells[8] = "0,0";
    assert!(
        catch_unwind(|| calls::emit(&data, &mut String::new(), &mut Strings::default())).is_err()
    );
}

#[test]
fn asset_names_and_quantities_must_be_well_formed() {
    let mut data = tables();
    let original = data["measurements"][0].cells[3];
    for bad in ["NaN", "inf", "-0", "+2", "01", "1.", ".25", "1e20", "1.0.0"] {
        data.get_mut("measurements").unwrap()[0].cells[3] = bad;
        assert!(
            catch_unwind(|| client::emit(&data, &mut Strings::default())).is_err(),
            "{bad}"
        );
    }
    data.get_mut("measurements").unwrap()[0].cells[3] = original;
    for bad in [
        "/Game/",
        "/Game//Name",
        "/Game/A.",
        "/Game/A.B.C",
        "/Game/../A",
    ] {
        data.get_mut("measurements").unwrap()[0].cells[4] = bad;
        assert!(
            catch_unwind(|| client::emit(&data, &mut Strings::default())).is_err(),
            "{bad}"
        );
    }
    let row = &mut data.get_mut("arguments").unwrap()[0];
    for bad in [
        "/Game/A.B:",
        "/Script/A.B:  ",
        "/Game/A.B:C:D",
        "/A.B:C",
        "/Game/A:C",
    ] {
        row.cells[0] = bad;
        assert!(catch_unwind(|| row.group(0, true)).is_err(), "{bad}");
    }
    row.cells[0] = "/Game/A.B: Test";
    assert_eq!(row.group(0, true), "/Game/A.B: Test");
}

#[test]
fn digests_cover_empty_input_and_padding_across_a_block() {
    assert_eq!(
        digest::hex(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        digest::hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        digest::hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
        "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
    );
}

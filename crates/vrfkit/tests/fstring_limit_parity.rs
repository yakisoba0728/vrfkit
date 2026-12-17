//! The three crates that read FStrings each declare their own cap, because the
//! constant is private to each: a cap that drifts in one would accept (or
//! refuse) a string the others refuse (or accept). The definitions are compared
//! as source text since no crate exports its constant.

use std::path::Path;

/// The definitions of `MAX_FSTRING_BYTES` in `relative` (under `crates/`), as
/// whitespace-free right-hand sides.
fn definitions(relative: &str) -> Vec<String> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join(relative);
    let source = std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("cannot read {}: {error}", path.display()));
    source
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            let (_, rest) = line.split_once("const MAX_FSTRING_BYTES: i64 =")?;
            let value = rest.trim().strip_suffix(';')?;
            Some(value.split_whitespace().collect::<String>())
        })
        .collect()
}

#[test]
fn every_crate_caps_fstrings_at_the_same_size() {
    let files = [
        "vrf-container/src/limits.rs",
        "vrf-frame/src/sections.rs",
        "vrf-schema/src/reader.rs",
    ];
    let found: Vec<(&str, Vec<String>)> = files
        .iter()
        .map(|file| (*file, definitions(file)))
        .collect();
    for (file, values) in &found {
        assert_eq!(
            values.len(),
            1,
            "{file}: expected exactly one MAX_FSTRING_BYTES definition, found {values:?}"
        );
    }
    let first = &found[0].1[0];
    assert_eq!(first, "1024*1024", "the measured cap is 1 MiB");
    for (file, values) in &found {
        assert_eq!(&values[0], first, "{file} disagrees with {}", found[0].0);
    }
}

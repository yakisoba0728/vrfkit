//! Build-time schema and common checks. Each table has its own logical key.
//! Keep ordinals separate from rows so that equal lookup keys preserve source order.

mod calls;
mod client;
pub(super) mod digest;
mod overlay;
mod reflection;
mod routes;
#[cfg(test)]
mod tests;

use crate::versions::{BuildMask, VERSIONS};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

pub struct Input {
    pub path: &'static str,
    columns: &'static str,
    key: &'static [usize],
    source: &'static str,
}

macro_rules! input {
    ($path:literal, $columns:expr, $key:expr) => {
        Input {
            path: concat!("data/", $path, ".tsv"),
            columns: $columns,
            key: &$key,
            source: include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/data/", $path, ".tsv")),
        }
    };
}

const BINDING: &str = "checksum name kind receiver owner handle slots function_crc argument_group argument_handle argument_slots coverage";
const FIELD: [usize; 9] = [0, 1, 3, 5, 6, 7, 8, 9, 10];

#[rustfmt::skip]
pub const INPUTS: &[Input] = &[
    input!("client/bodies", "path opens slots", [0]),
    input!("client/classes", "path agent ui_slot category ui_ability blueprint opens references slots", [0]),
    input!("client/measurements", "path metric unit value source_asset field", [0, 1, 4, 5]),
    input!("client/tuning", "table key unit value", [0, 1]),
    input!("reflection/analytics", BINDING, FIELD),
    input!("reflection/arguments", "parameters slots handle name checksum kind coverage", [0, 1, 2, 3, 4]),
    input!("reflection/arrays", BINDING, FIELD),
    input!("reflection/ground", "slots handle name checksum kind coverage", [0, 1]),
    input!("reflection/ground_sources", "receiver handle slots coverage", [0, 1, 2]),
    input!("reflection/instance_methods", "instance mode context receiver slots handle name checksum parameters parameter_slots shape coverage", [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10]),
    input!("reflection/instance_parameters", "parameters slots handle name checksum kind parent spelling coverage", [0, 1, 2, 6]),
    input!("reflection/instance_properties", "instance mode context support slots handle_checksum coverage", [0, 1, 2, 3, 4, 5]),
    input!("reflection/instance_values", "checksum name spelling_crc kind child_crc child_type widths", [0]),
    input!("reflection/labels", "checksum raw observed_behavior coverage", [0, 1]),
    input!("reflection/members", "root parent relative_handle checksum member spelling_crc kind repeated_type enum_width coverage", [0, 1, 2, 3]),
    input!("reflection/methods", "function receiver handle function_crc slots owner parameters parameter_slots shape coverage", [0, 1, 2, 3, 4, 6, 7, 8]),
    input!("reflection/properties", BINDING, FIELD),
    input!("reflection/resizes", "checksum coverage", [0]),
    input!("reflection/reward_shapes", "RewardName Source RewardGrantStrategy Rewards[1] Rewards[4] Rewards[5] coverage", [0, 1, 2, 3, 4, 5]),
    input!("reflection/spellings", "checksum spelling_crc", [0]),
];

struct Row<'a> {
    path: &'static str,
    line: usize,
    cells: Vec<&'a str>,
    mask: u64,
}

fn component_name(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

fn package(s: &str) -> bool {
    s.strip_prefix("/Game/")
        .or_else(|| s.strip_prefix("/Script/"))
        .is_some_and(|path| path.split('/').all(component_name))
}

fn export(s: &str) -> bool {
    s.split_once('.')
        .is_some_and(|(path, name)| package(path) && component_name(name))
}

impl<'a> Row<'a> {
    #[track_caller]
    fn require(&self, ok: bool, reason: &str) {
        assert!(ok, "{}:{}: {reason}", self.path, self.line);
    }

    fn text(&self, i: usize) -> &'a str {
        self.cells[i]
    }

    fn required(&self, i: usize) -> &'a str {
        let s = self.text(i);
        self.require(s != "-" && !s.trim().is_empty(), "missing required value");
        s
    }

    fn group(&self, i: usize, parameter: bool) -> &'a str {
        let group = self.required(i);
        // Some measured function names have a leading space. Keep the exact suffix.
        let path = if parameter {
            let (owner, name) = group.split_once(':').unwrap_or(("", ""));
            self.require(
                !name.trim().is_empty() && !name.contains(':'),
                "invalid parameter group",
            );
            owner
        } else {
            group
        };
        self.require(export(path), "invalid class path");
        group
    }

    fn number(&self, s: &str) -> u32 {
        self.require(
            (s.len() == 1 || !s.starts_with('0')) && s.bytes().all(|b| b.is_ascii_digit()),
            "expected canonical unsigned decimal",
        );
        s.parse()
            .unwrap_or_else(|_| panic!("{}:{}: invalid u32", self.path, self.line))
    }

    fn num(&self, i: usize) -> u32 {
        self.number(self.text(i))
    }

    fn nonzero(&self, i: usize) -> u32 {
        let value = self.num(i);
        self.require(value != 0, "zero checksum or size");
        value
    }

    fn optional(&self, i: usize) -> Option<u32> {
        (self.text(i) != "-").then(|| self.nonzero(i))
    }

    fn slot(&self, handle: usize, slots: usize) -> (u32, u32) {
        let (h, n) = (self.num(handle), self.nonzero(slots));
        self.require(h < n, "handle outside group");
        (h, n)
    }

    fn streams(&self, s: &str, allow_empty: bool) -> u64 {
        let bits = BuildMask::parse(s)
            .unwrap_or_else(|| panic!("{}:{}: invalid stream columns", self.path, self.line))
            .bits();
        self.require(allow_empty || bits != 0, "empty coverage");
        bits
    }

    fn coverage(&self) -> String {
        mask(self.mask)
    }

    fn component(&self, i: usize) -> bool {
        match self.text(i) {
            "actor" => false,
            "component" => true,
            _ => panic!("{}:{}: invalid owner", self.path, self.line),
        }
    }

    fn sequence(&self, s: &str) -> Vec<u32> {
        let values: Vec<_> = s.split(',').map(|v| self.number(v)).collect();
        self.require(
            values.windows(2).all(|w| w[0] < w[1]),
            "unordered or repeated number",
        );
        values
    }
}

fn mask(bits: u64) -> String {
    format!("BuildMask::from_bits({bits}).unwrap()")
}

fn parse<'a>(input: &Input, text: &'a str) -> Vec<Row<'a>> {
    let path = input.path;
    assert!(
        text.is_ascii() && !text.contains('\r'),
        "{path}: expected ASCII and LF"
    );
    let columns = input.columns.replace(' ', "\t");
    let build_header = VERSIONS.join(" ");
    let mut need_builds = !matches!(
        path,
        "data/client/measurements.tsv" | "data/client/tuning.tsv"
    );
    let mut need_header = true;
    let width = input.columns.split(' ').count();
    let mut rows = Vec::new();
    let mut keys = BTreeSet::new();

    for (i, line) in text.lines().enumerate() {
        let n = i + 1;
        if let Some(comment) = line.strip_prefix('#') {
            if comment.contains('\t') {
                assert!(
                    need_header && !need_builds && comment.strip_prefix(' ') == Some(&columns),
                    "{path}:{n}: wrong column header"
                );
                need_header = false;
            } else if comment
                .strip_prefix(' ')
                .is_some_and(|s| s.starts_with("11."))
            {
                assert!(
                    need_builds && comment.strip_prefix(' ') == Some(&build_header),
                    "{path}:{n}: wrong release order"
                );
                need_builds = false;
            }
            continue;
        }
        assert!(!need_header && !need_builds, "{path}:{n}: missing header");
        let mut row = Row {
            path,
            line: n,
            cells: line.split('\t').collect(),
            mask: 0,
        };
        row.require(row.cells.len() == width, "wrong column count");
        row.require(
            row.cells
                .iter()
                .all(|s| !s.is_empty() && !s.bytes().any(|b| b.is_ascii_control())),
            "empty or invalid column",
        );
        if input.columns.ends_with(" coverage") {
            row.mask = row.streams(row.cells.last().unwrap(), false);
        }
        let key: Vec<_> = input.key.iter().map(|&j| row.text(j)).collect();
        row.require(keys.insert(key), "duplicate declaration key");
        rows.push(row);
    }
    assert!(
        !rows.is_empty() && rows.len() <= u16::MAX as usize,
        "{path}: invalid row count"
    );
    rows
}

type Tables<'a> = BTreeMap<&'static str, Vec<Row<'a>>>;

/// Assign byte ranges in first-use order, preserving significant whitespace.
#[derive(Default)]
struct Strings {
    bytes: String,
    ranges: BTreeMap<String, u32>,
}

impl Strings {
    // One word per spelling, allowing a 4 MiB pool and 1023-byte strings.
    const LENGTH_BITS: u32 = 10;

    fn intern(&mut self, text: &str) -> String {
        let range = if let Some(&range) = self.ranges.get(text) {
            range
        } else {
            assert!(text.is_ascii(), "non-ASCII catalog string");
            let start = u32::try_from(self.bytes.len()).expect("catalog pool length");
            let len = u32::try_from(text.len()).expect("catalog string length");
            assert!(
                start <= u32::MAX >> Self::LENGTH_BITS,
                "catalog pool too large"
            );
            assert!(len < 1 << Self::LENGTH_BITS, "catalog string too long");
            let range = (start << Self::LENGTH_BITS) | len;
            self.ranges.insert(text.to_owned(), range);
            self.bytes.push_str(text);
            range
        };
        format!("StrRef({range})")
    }

    fn optional(&mut self, text: Option<&str>) -> String {
        text.map_or_else(|| "None".into(), |s| format!("Some({})", self.intern(s)))
    }
}

/// Reuse identical runs, including a prefix or suffix of an earlier list.
/// A list is never reordered. An out-of-range offset fails at build time.
fn intern_slice<T: PartialEq>(pool: &mut Vec<T>, values: Vec<T>) -> String {
    let len = values.len();
    let start = if len == 0 {
        0
    } else if let Some(i) = pool.windows(len).position(|s| s == values) {
        i
    } else {
        let i = pool.len();
        pool.extend(values);
        i
    };
    let end = u16::try_from(start + len).expect("catalog slice range");
    format!("SliceRef({start},{end})")
}

fn signatures(strings: &mut Strings) -> String {
    let mut rows = crate::enum_facts::SIGNATURES.to_vec();
    rows.sort_unstable_by_key(|s| s.compatible_checksum);
    assert!(
        rows.windows(2)
            .all(|w| w[0].compatible_checksum != w[1].compatible_checksum)
    );
    let mut out = format!("static BY_CHECKSUM: [PackedSignature;{}] = [\n", rows.len());
    let mut codes = Vec::new();
    for row in rows {
        let name = strings.intern(row.property);
        let ty = strings.intern(row.cpp_type);
        let observed = intern_slice(&mut codes, row.codes.to_vec());
        writeln!(out, "PackedSignature {{compatible_checksum:{},property:{name},cpp_type:{ty},parent:{},width:{},generated:{},nested:{},codes:{observed}}},",
            row.compatible_checksum, row.parent, row.width, row.generated, row.nested).unwrap();
    }
    writeln!(out, "];\nstatic CODES: [u8;{}] = {codes:?};", codes.len()).unwrap();
    out
}

pub fn compile() -> [(&'static str, String); 7] {
    let mut metadata = String::from("pub static TABLES: &[Table] = &[\n");
    let mut tables = Tables::new();
    for input in INPUTS {
        let rows = parse(input, input.source);
        let path = input.path;
        let header: Vec<_> = input.columns.split(' ').collect();
        let sha256 = digest::hex(input.source.as_bytes());
        let stem = path
            .rsplit('/')
            .next()
            .unwrap()
            .strip_suffix(".tsv")
            .unwrap();
        writeln!(metadata, "Table {{path:{path:?},sha256:{sha256:?},header:&{header:?},row_count:{},source:include_str!(concat!(env!(\"CARGO_MANIFEST_DIR\"),\"/\",{path:?}))}},",rows.len()).unwrap();
        assert!(tables.insert(stem, rows).is_none());
    }
    metadata.push_str("];\n");
    let mut strings = Strings::default();
    let mut wire = reflection::emit(&tables, &mut strings);
    calls::emit(&tables, &mut wire, &mut strings);
    [
        ("metadata.rs", metadata),
        ("client.rs", client::emit(&tables, &mut strings)),
        ("reflection.rs", wire),
        ("overlay.rs", overlay::emit(&mut strings)),
        ("routes.rs", routes::emit(&mut strings)),
        ("signatures.rs", signatures(&mut strings)),
        (
            "strings.rs",
            format!(
                "const LENGTH_BITS: u32 = {};\nstatic BYTES: [u8; {}] = *b{:?};\n",
                Strings::LENGTH_BITS,
                strings.bytes.len(),
                strings.bytes
            ),
        ),
    ]
}

/// The public slice and cached lookup rows share a single packed definition.
fn emit_packed<'a>(
    out: &mut String,
    name: &str,
    ty: &str,
    rows: &[Row<'a>],
    mut fields: impl FnMut(&Row<'a>) -> String,
) {
    writeln!(out, "static {name}_DATA: [Packed{ty};{}] = [", rows.len()).unwrap();
    for row in rows {
        writeln!(out, "Packed{ty} {{ {} }},", fields(row)).unwrap();
    }
    // A named backing allocation lets references into this array (e.g.
    // instance bindings) reuse one symbol in compiler metadata.
    writeln!(
        out,
        "];\nstatic {name}_PUBLIC: [{ty};{}] = crate::pool::expanded!({name}_DATA);\npub static {name}: &[{ty}] = &{name}_PUBLIC;", rows.len()
    )
    .unwrap();
}

/// Only indices are sorted. A row with multiple lookup paths is stored once.
fn index<K: Ord>(out: &mut String, name: &str, keys: impl Iterator<Item = K>) {
    let mut keys: Vec<_> = keys.enumerate().collect();
    keys.sort_by(|a, b| a.1.cmp(&b.1));
    let ordinals: Vec<_> = keys
        .into_iter()
        .map(|(i, _)| u16::try_from(i).unwrap())
        .collect();
    writeln!(out, "static {name}: &[u16] = &{ordinals:?};").unwrap();
}

fn emit_rows<'a>(
    out: &mut String,
    name: &str,
    ty: &str,
    rows: &[Row<'a>],
    mut fields: impl FnMut(&Row<'a>) -> String,
) {
    writeln!(out, "pub static {name}: &[{ty}] = &[").unwrap();
    for row in rows {
        writeln!(out, "{ty} {{ {} }},", fields(row)).unwrap();
    }
    out.push_str("];\n");
}

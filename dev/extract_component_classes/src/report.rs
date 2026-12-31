#![forbid(unsafe_code)]

//! Stable output order is independent of scan order and command-line filters.

use crate::{cli::Options, scan::KINDS, storage::Container};
use std::borrow::Cow;
use std::fmt::Write;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

macro_rules! counts {
    ($($key:ident),+ $(,)?) => {
        #[derive(Default)]
        pub struct Counts {
            $(pub $key: usize,)+
            pub class: [usize; KINDS.len()],
        }

        impl Counts {
            fn pairs(&self) -> impl Iterator<Item=(&'static str,usize)> {
                [$( (stringify!($key),self.$key), )+].into_iter()
            }
        }
    };
}

counts! {
    containers, containers_failed, legacy_paks_not_read, toc_entries,
    indexed_files, indexed_files_dropped, package_chunks, package_chunks_unindexed,
    package_files_not_package_chunks, packages_read, packages_failed,
    package_id_matches, package_id_mismatches, file_stem_matches, file_stem_mismatches,
    exports, class_objects, duplicate_class_keys, conflicting_class_keys,
    script_objects, script_paths_resolved, script_hash_matches, script_hash_mismatches,
    gen_variable, gen_variable_numbered, cdo_subobject,
}

impl Counts {
    fn all(&self) -> impl Iterator<Item = (String, usize)> {
        let fixed = self.pairs().map(|(k, n)| (k.to_owned(), n));
        fixed.chain(
            KINDS
                .into_iter()
                .zip(self.class)
                .map(|(k, n)| (format!("class_kind.{k}"), n)),
        )
    }

    pub fn failed(&self) -> bool {
        self.packages_read == 0
            || self.script_objects == 0
            || self.script_paths_resolved != self.script_objects
            || [
                self.containers_failed,
                self.packages_failed,
                self.indexed_files_dropped,
                self.package_files_not_package_chunks,
                self.package_id_mismatches,
                self.conflicting_class_keys,
                self.file_stem_mismatches,
                self.script_hash_mismatches,
            ]
            .into_iter()
            .any(|n| n != 0)
    }
}

pub struct Source {
    name: String,
    id: u64,
    chunks: usize,
    packages: usize,
    utoc: Option<u64>,
    ucas: Option<u64>,
    modified: Option<u64>,
}

impl Source {
    pub fn new(c: &Container, path: &Path, packages: usize) -> Self {
        let info = fs::metadata(&c.path).ok().filter(|m| m.is_file());
        Self {
            name: c.name.clone(),
            id: c.toc.id,
            chunks: c.toc.chunks.len(),
            packages,
            utoc: fs::metadata(path).ok().map(|m| m.len()),
            ucas: info.as_ref().map(|m| m.len()),
            modified: info
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs()),
        }
    }
}

// Field order is the sort key. The two formats share a different column order.
#[derive(Eq, Ord, PartialEq, PartialOrd)]
pub struct Row {
    pub instance: String,
    pub kind: &'static str,
    pub asset: String,
    pub export: String,
    pub class: String,
    pub category: &'static str,
    pub native: String,
    pub outer: String,
    pub reference: String,
    pub container: String,
}

const COLUMNS: [&str; 10] = [
    "instance",
    "kind",
    "class",
    "class_kind",
    "native_class",
    "asset",
    "export",
    "outer",
    "class_ref",
    "container",
];

impl Row {
    fn cells(&self) -> [&str; 10] {
        [
            &self.instance,
            self.kind,
            &self.class,
            self.category,
            &self.native,
            &self.asset,
            &self.export,
            &self.outer,
            &self.reference,
            &self.container,
        ]
    }
}

pub fn diagnostic(s: &str) -> Cow<'_, str> {
    if s.chars().any(|c| c.is_control() || matches!(c,'\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')) {
        Cow::Owned(s.escape_debug().to_string())
    } else { Cow::Borrowed(s) }
}

fn cell(out: &mut String, text: &str, json: bool) {
    if json {
        out.push('"');
    }
    for ch in text.chars() {
        match ch {
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\\' => out.push_str("\\\\"),
            '"' if json => out.push_str("\\\""),
            _ if json && !(' '..='~').contains(&ch) => {
                for unit in ch.encode_utf16(&mut [0; 2]) {
                    write!(out, "\\u{unit:04x}").unwrap();
                }
            }
            _ => out.push(ch),
        }
    }
    if json {
        out.push('"');
    }
}

fn optional(n: Option<u64>, missing: &str) -> String {
    n.map_or_else(|| missing.to_string(), |v| v.to_string())
}

#[derive(Default)]
pub struct Report {
    pub counts: Counts,
    pub rows: Vec<Row>,
    pub sources: Vec<Source>,
    pub failures: Vec<String>,
    pub legacy: Vec<PathBuf>,
}

impl Report {
    pub fn tsv(&self) -> String {
        let mut text = COLUMNS.join("\t");
        text.push('\n');
        for row in &self.rows {
            for (i, s) in row.cells().into_iter().enumerate() {
                if i > 0 {
                    text.push('\t');
                }
                cell(&mut text, s, false);
            }
            text.push('\n');
        }
        text
    }

    pub fn json(&self, paks: &Path) -> String {
        let mut text = String::from("{\n  \"paks_dir\": ");
        cell(&mut text, &paks.to_string_lossy(), true);
        text.push_str(",\n  \"containers\": [");
        let newline = |text: &mut String, i| {
            if i > 0 {
                text.push(',');
            }
            text.push_str("\n    ");
        };
        for (i, s) in self.sources.iter().enumerate() {
            newline(&mut text, i);
            text.push_str("{\"name\": ");
            cell(&mut text, &s.name, true);
            write!(
                text,
                ", \"container_id\": \"{:#018x}\", \"toc_entries\": {}, \"package_chunks\": {}",
                s.id, s.chunks, s.packages
            )
            .unwrap();
            for (column, value) in [
                ("utoc_bytes", s.utoc),
                ("ucas_bytes", s.ucas),
                ("ucas_modified_unix", s.modified),
            ] {
                write!(text, ", \"{column}\": {}", optional(value, "null")).unwrap();
            }
            text.push('}');
        }
        text.push_str("\n  ],\n  \"counts\": {");
        for (i, (name, n)) in self.counts.all().enumerate() {
            newline(&mut text, i);
            write!(text, "\"{name}\": {n}").unwrap();
        }
        text.push_str("\n  },\n  \"rows\": [");
        for (i, row) in self.rows.iter().enumerate() {
            newline(&mut text, i);
            text.push('{');
            for (j, (name, s)) in COLUMNS.into_iter().zip(row.cells()).enumerate() {
                if j > 0 {
                    text.push_str(", ");
                }
                write!(text, "\"{name}\": ").unwrap();
                cell(&mut text, s, true);
            }
            text.push('}');
        }
        text.push_str("\n  ]\n}\n");
        text
    }

    pub fn summary(&self, options: &Options) -> String {
        let mut s = format!("paks: {}\n", diagnostic(&options.paks.to_string_lossy()));
        for source in &self.sources {
            writeln!(s,"  {:<32} id {:#018x}  {:>7} chunks  {:>6} packages  ucas {:>12} bytes  modified {}",
                diagnostic(&source.name),source.id,source.chunks,source.packages,
                optional(source.ucas,"?"),optional(source.modified,"?")).unwrap();
        }
        for path in &self.legacy {
            writeln!(
                s,
                "  not read (legacy .pak): {}",
                diagnostic(&path.file_name().unwrap_or_default().to_string_lossy())
            )
            .unwrap();
        }
        for (name, n) in self.counts.all() {
            writeln!(s, "  {name:<36} {n}").unwrap();
        }
        writeln!(
            s,
            "  rows written                         {}",
            self.rows.len()
        )
        .unwrap();
        for error in self.failures.iter().take(20) {
            writeln!(s, "  failed: {}", diagnostic(error)).unwrap();
        }
        if self.failures.len() > 20 {
            writeln!(s, "  ... and {} more failures", self.failures.len() - 20).unwrap();
        }
        for name in &options.names {
            if self
                .rows
                .binary_search_by(|r| r.instance.cmp(name))
                .is_err()
            {
                writeln!(
                    s,
                    "  not found: {} (no {} export that was read has this instance name)",
                    diagnostic(name),
                    options
                        .kind
                        .as_deref()
                        .unwrap_or("gen_variable or cdo_subobject")
                )
                .unwrap();
            }
        }
        s.push_str(if self.counts.failed() {
            "FAILED: the listing above is incomplete or a self-check did not hold; see the counters. Rows that could be read were still written.\n"
        } else { "OK: every package read, every self-check held\n" });
        s
    }
}

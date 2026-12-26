//! List every component template's instance name, owning package and class
//! from an installed game's IoStore containers: a replay names a Blueprint
//! component only by its instance name (`ZoomStateMachine`), and only the cooked
//! game says its class. The source of `KNOWN_SUBOBJECT_CLASS_PATHS` in
//! `crates/vrfkit/src/sink/paths.rs` (procedure: docs/DATA.md, "Reading
//! component classes out of the game").
//!
//! Exit status: 0 when every package was read and every self-check held; 1 when
//! anything could not be read or a check failed (readable rows are still
//! written, and the summary says what is missing); 2 for a usage or setup error.

#![forbid(unsafe_code)]

mod cityhash;
mod container;
mod dirindex;
mod names;
mod output;
mod reader;
mod scan;
mod script;
mod toc;
mod zen;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::UNIX_EPOCH;

use container::Container;
use scan::{CLASS_KINDS, ClassTable, Job, PackageScan, Resolved, resolve, scan_package};
use script::{ScriptObjects, parse_script_objects};
use toc::{CHUNK_EXPORT_BUNDLE_DATA, CHUNK_SCRIPT_OBJECTS};

const USAGE: &str = "usage: extract-component-classes <PAKS_DIR> [--format tsv|json] \
[--kind all|gen_variable|cdo_subobject] [--name NAME]... [--jobs N] [--out FILE]\n\
--out must be outside PAKS_DIR";

#[derive(Debug, Clone, Copy)]
enum Format {
    Tsv,
    Json,
}

#[derive(Debug)]
struct Args {
    paks: PathBuf,
    format: Format,
    kind: Option<String>,
    names: BTreeSet<String>,
    jobs: usize,
    out: Option<PathBuf>,
}

fn parse_args() -> Result<Args, String> {
    let mut it = std::env::args_os().skip(1);
    let text = |value: std::ffi::OsString| {
        value
            .into_string()
            .map_err(|bad| format!("argument is not valid UTF-8: {bad:?}"))
    };
    let mut paks = None;
    let mut format = Format::Tsv;
    let mut kind = None;
    let mut names = BTreeSet::new();
    let mut jobs = std::thread::available_parallelism()
        .map_or(4, |n| n.get())
        .min(16);
    let mut out = None;
    while let Some(arg) = it.next() {
        let mut value = |flag: &str| it.next().ok_or_else(|| format!("{flag} needs a value"));
        // Keep OS path arguments intact. Only option values interpreted as
        // text need a Unicode representation.
        let flag = arg.to_str().unwrap_or("");
        match flag {
            "--format" => {
                format = match text(value("--format")?)?.as_str() {
                    "tsv" => Format::Tsv,
                    "json" => Format::Json,
                    other => return Err(format!("unknown --format {other}")),
                }
            }
            "--kind" => {
                let k = text(value("--kind")?)?;
                match k.as_str() {
                    "all" => kind = None,
                    "gen_variable" | "cdo_subobject" => kind = Some(k),
                    other => return Err(format!("unknown --kind {other}")),
                }
            }
            "--name" => {
                names.insert(text(value("--name")?)?);
            }
            "--jobs" => {
                jobs = text(value("--jobs")?)?
                    .parse()
                    .map_err(|_| "--jobs needs a positive number".to_owned())?;
                if jobs == 0 {
                    return Err("--jobs needs a positive number".to_owned());
                }
            }
            "--out" => out = Some(PathBuf::from(value("--out")?)),
            "-h" | "--help" => return Err(String::new()),
            flag if flag.starts_with("--") => return Err(format!("unknown option {flag}")),
            _ => {
                if paks.replace(PathBuf::from(arg)).is_some() {
                    return Err("more than one PAKS_DIR given".to_owned());
                }
            }
        }
    }
    let paks = paks.ok_or_else(|| "PAKS_DIR is required".to_owned())?;
    Ok(Args {
        paks,
        format,
        kind,
        names,
        jobs,
        out,
    })
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Row {
    instance: String,
    kind: &'static str,
    asset: String,
    export: String,
    class: String,
    class_kind: &'static str,
    native_class: String,
    outer: String,
    class_ref: String,
    container: String,
}

/// `Counts` with one `usize` per name, and `Counts::pairs`, every counter in
/// this order and then each `class_kind.*`: all printed, zeros included.
macro_rules! counters {
    ($($name:ident),* $(,)?) => {
        #[derive(Debug, Default)]
        struct Counts {
            $($name: usize,)*
            class_kinds: BTreeMap<&'static str, usize>,
        }

        impl Counts {
            fn pairs(&self) -> Vec<(String, usize)> {
                let mut v = vec![$((stringify!($name).to_owned(), self.$name)),*];
                // A kind missing from `CLASS_KINDS` still prints, after the rest.
                let stray = self.class_kinds.keys().filter(|k| !CLASS_KINDS.contains(*k));
                for kind in CLASS_KINDS.iter().chain(stray) {
                    let n = self.class_kinds.get(kind).copied().unwrap_or(0);
                    v.push((format!("class_kind.{kind}"), n));
                }
                v
            }
        }
    };
}

counters! {
    containers,
    containers_failed,
    legacy_paks_not_read,
    toc_entries,
    indexed_files,
    // Directory-index files naming a TOC entry past the end of the TOC, or one
    // a later file also names: neither can be attached to a chunk.
    indexed_files_dropped,
    package_chunks,
    package_chunks_unindexed,
    package_files_not_package_chunks,
    packages_read,
    packages_failed,
    package_id_matches,
    package_id_mismatches,
    file_stem_matches,
    file_stem_mismatches,
    exports,
    class_objects,
    duplicate_class_keys,
    conflicting_class_keys,
    script_objects,
    script_paths_resolved,
    script_hash_matches,
    script_hash_mismatches,
    gen_variable,
    gen_variable_numbered,
    cdo_subobject,
}

struct Provenance {
    name: String,
    container_id: u64,
    toc_entries: usize,
    package_chunks: usize,
    utoc_bytes: Option<u64>,
    ucas_bytes: Option<u64>,
    ucas_modified_unix: Option<u64>,
}

/// The data output has its own escaping. Keep control characters in names
/// and errors from creating extra terminal lines.
fn one_line(text: &str) -> std::borrow::Cow<'_, str> {
    if text.chars().any(|ch| {
        ch.is_control() || matches!(ch, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    }) {
        text.escape_debug().to_string().into()
    } else {
        text.into()
    }
}

fn main() {
    let args = match parse_args() {
        Ok(a) => a,
        Err(msg) => {
            if !msg.is_empty() {
                let _ = writeln!(std::io::stderr(), "error: {}", one_line(&msg));
            }
            let _ = writeln!(std::io::stderr(), "{USAGE}");
            std::process::exit(2);
        }
    };
    match run(&args, &mut std::io::stderr()) {
        Ok(code) => std::process::exit(code),
        Err(msg) => {
            let _ = writeln!(std::io::stderr(), "error: {}", one_line(&msg));
            std::process::exit(2);
        }
    }
}

fn run(args: &Args, diagnostics: &mut impl std::io::Write) -> Result<i32, String> {
    let out = args
        .out
        .as_deref()
        .map(|path| output::destination(&args.paks, path))
        .transpose()?;
    let mut counts = Counts::default();
    let (utocs, legacy) = discover(&args.paks)?;
    counts.legacy_paks_not_read = legacy.len();

    let global_path = args.paks.join("global.utoc");
    if !global_path.is_file() {
        return Err(format!("{}: not found", global_path.display()));
    }
    let (script, global) = load_script_objects(&global_path)?;
    let check = script.verify();
    counts.script_objects = check.objects;
    counts.script_paths_resolved = check.paths_resolved;
    counts.script_hash_matches = check.hash_matches;
    counts.script_hash_mismatches = check.hash_mismatches;

    // Listed although it holds no package this tool reads: every `/Script`
    // path in the output comes from it.
    let mut provenance = vec![provenance_of(&global, &global_path, 0)];
    let mut failure_lines = Vec::new();
    let (containers, jobs) =
        open_containers(&utocs, &mut counts, &mut provenance, &mut failure_lines);
    if containers.is_empty() && counts.containers_failed == 0 {
        return Err(format!(
            "{}: no .utoc containers besides global",
            args.paks.display()
        ));
    }

    let (scans, failures) = scan_all(&containers, &jobs, &script, args.jobs);
    counts.packages_failed = failures.len();
    let classes = tally_scans(&scans, &containers, &mut counts);
    let rows = build_rows(&scans, &containers, &script, &classes, args, &mut counts);

    let text = match args.format {
        Format::Tsv => render_tsv(&rows),
        Format::Json => render_json(&rows, &counts, &provenance, &args.paks),
    };
    // A scan can take minutes. Resolve the parent again before creating
    // anything, in case a directory was replaced by a link in the meantime.
    let checked = out
        .as_deref()
        .map(|path| output::destination(&args.paks, path))
        .transpose()?;
    write_output(checked.as_deref(), &text)?;

    failure_lines.extend(failures.iter().map(|(job, e)| {
        format!(
            "{} entry {} ({}): {e}",
            containers[job.container].name,
            job.entry,
            job.file.as_deref().unwrap_or("unindexed")
        )
    }));
    let mut summary = report(&counts, &provenance, &legacy, &failure_lines, &rows, args);
    let failed = run_failed(&counts);
    summary.push_str(if failed {
        "FAILED: the listing above is incomplete or a self-check did not hold; \
         see the counters. Rows that could be read were still written.\n"
    } else {
        "OK: every package read, every self-check held\n"
    });
    let _ = diagnostics.write_all(summary.as_bytes());
    Ok(i32::from(failed))
}

/// A container and its directory index's files: both readable, or an error.
fn open_listed(utoc: &Path) -> Result<(Container, Vec<(String, u32)>), String> {
    let container = Container::open(utoc).map_err(|e| e.to_string())?;
    let mut files = Vec::new();
    if !container.toc.directory_index.is_empty() {
        files = dirindex::parse_directory_index(&container.toc.directory_index)
            .and_then(|d| d.files())
            .map_err(|e| format!("{}: {e}", container.name))?;
    }
    Ok((container, files))
}

/// Every container besides `global`, and one job per package chunk. One that
/// cannot be opened and listed is counted and left out, so a job's container
/// index names only a returned one.
fn open_containers(
    utocs: &[PathBuf],
    counts: &mut Counts,
    provenance: &mut Vec<Provenance>,
    failures: &mut Vec<String>,
) -> (Vec<Container>, Vec<Job>) {
    let mut containers = Vec::new();
    let mut jobs = Vec::new();
    for utoc in utocs {
        if utoc
            .file_name()
            .is_some_and(|n| n.eq_ignore_ascii_case("global.utoc"))
        {
            continue;
        }
        let (container, files) = match open_listed(utoc) {
            Ok(opened) => opened,
            Err(e) => {
                counts.containers_failed += 1;
                failures.push(e);
                continue;
            }
        };
        counts.containers += 1;
        counts.toc_entries += container.toc.chunk_ids.len();
        counts.indexed_files += files.len();
        let mut by_entry: HashMap<u32, String> = HashMap::new();
        for (path, entry) in files {
            let chunk = container.toc.chunk_ids.get(entry as usize);
            // Check every package name before resolving duplicate file links.
            // A later bulk-data name must not hide a missing package.
            if chunk.is_none_or(|id| id.chunk_type != CHUNK_EXPORT_BUNDLE_DATA)
                && is_package_file(&path)
            {
                counts.package_files_not_package_chunks += 1;
            }
            if chunk.is_none() || by_entry.insert(entry, path).is_some() {
                counts.indexed_files_dropped += 1;
            }
        }
        let mut packages_here = 0usize;
        for (entry, id) in container.toc.chunk_ids.iter().enumerate() {
            let file = by_entry.remove(&(entry as u32));
            if id.chunk_type != CHUNK_EXPORT_BUNDLE_DATA {
                continue;
            }
            packages_here += 1;
            if file.is_none() {
                counts.package_chunks_unindexed += 1;
            }
            jobs.push(Job {
                container: containers.len(),
                entry,
                file,
            });
        }
        counts.package_chunks += packages_here;
        provenance.push(provenance_of(&container, utoc, packages_here));
        containers.push(container);
    }
    (containers, jobs)
}

/// Count what was read and collect every class object from every package, so a
/// component whose class is a Blueprint in another package can be followed there.
fn tally_scans(scans: &Scanned, containers: &[Container], counts: &mut Counts) -> ClassTable {
    let mut classes = ClassTable::new();
    let mut conflicts = BTreeSet::new();
    for (job, scan) in scans {
        counts.packages_read += 1;
        counts.exports += scan.exports;
        counts.class_objects += scan.classes.len();
        match scan.file_stem_matches {
            Some(true) => counts.file_stem_matches += 1,
            Some(false) => counts.file_stem_mismatches += 1,
            None => {}
        }
        if !scan.package_id_matches {
            counts.package_id_mismatches += 1;
            continue;
        }
        counts.package_id_matches += 1;
        let id = containers[job.container].toc.chunk_ids[job.entry].id;
        for (hash, class) in &scan.classes {
            let key = (id, *hash);
            if let Some(prior) = classes.insert(key, class.clone()) {
                counts.duplicate_class_keys += 1;
                if prior != *class {
                    conflicts.insert(key);
                }
            }
        }
    }
    // Keep counting duplicates through the last package. A third occurrence
    // cannot restore a definition once the path or parent disagreed.
    counts.conflicting_class_keys = conflicts.len();
    for key in conflicts {
        classes.remove(&key);
    }
    classes
}

/// Resolve every candidate and return the rows `--kind` and `--name` keep,
/// sorted. The counters cover all of them, filtered out or not.
fn build_rows(
    scans: &Scanned,
    containers: &[Container],
    script: &ScriptObjects,
    classes: &ClassTable,
    args: &Args,
    counts: &mut Counts,
) -> Vec<Row> {
    let mut rows = Vec::new();
    let no_classes = ClassTable::new();
    for (job, scan) in scans {
        for cand in &scan.candidates {
            match cand.kind {
                "gen_variable" => counts.gen_variable += 1,
                _ => counts.cdo_subobject += 1,
            }
            if cand.numbered {
                counts.gen_variable_numbered += 1;
            }
            // A misidentified package can still import a checked class.
            // Its local references must not borrow the real package's id.
            let available =
                if !scan.package_id_matches && matches!(cand.class, scan::ClassRef::Local(..)) {
                    &no_classes
                } else {
                    classes
                };
            let Resolved {
                class,
                class_kind,
                native_class,
                class_ref,
            } = resolve(&cand.class, script, available);
            *counts.class_kinds.entry(class_kind).or_insert(0) += 1;
            if args.kind.as_deref().is_some_and(|k| k != cand.kind) {
                continue;
            }
            if !args.names.is_empty() && !args.names.contains(&cand.instance) {
                continue;
            }
            rows.push(Row {
                instance: cand.instance.clone(),
                kind: cand.kind,
                asset: scan.name.clone(),
                export: cand.export.clone(),
                class,
                class_kind,
                native_class,
                outer: cand.outer.clone(),
                class_ref,
                container: containers[job.container].name.clone(),
            });
        }
    }
    rows.sort();
    rows
}

/// To `--out`, or to stdout.
fn write_output(out: Option<&Path>, text: &str) -> Result<(), String> {
    match out {
        Some(path) => output::replace(path, |file| file.write_all(text.as_bytes()))
            .map_err(|e| format!("--out {}: {e}", path.display())),
        None => {
            let mut lock = std::io::stdout().lock();
            lock.write_all(text.as_bytes())
                .and_then(|_| lock.flush())
                .map_err(|e| format!("stdout: {e}"))
        }
    }
}

/// Anything unread, a failed self-check, or a check that had nothing to check.
fn run_failed(counts: &Counts) -> bool {
    counts.containers_failed > 0
        || counts.packages_failed > 0
        || counts.indexed_files_dropped > 0
        || counts.package_files_not_package_chunks > 0
        || counts.package_id_mismatches > 0
        || counts.conflicting_class_keys > 0
        || counts.file_stem_mismatches > 0
        || counts.script_hash_mismatches > 0
        || counts.script_paths_resolved != counts.script_objects
        || counts.script_objects == 0
        || counts.packages_read == 0
}

fn is_package_file(path: &str) -> bool {
    path.rsplit_once('.').is_some_and(|(_, extension)| {
        extension.eq_ignore_ascii_case("uasset") || extension.eq_ignore_ascii_case("umap")
    })
}

/// The `.utoc` files and the legacy `.pak` files in `dir`, each sorted by name.
/// Legacy paks are listed, not read, so the summary can say what was skipped.
fn discover(dir: &Path) -> Result<(Vec<PathBuf>, Vec<PathBuf>), String> {
    let entries = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut utocs = Vec::new();
    let mut paks = Vec::new();
    for entry in entries {
        let path = entry.map_err(|e| format!("{}: {e}", dir.display()))?.path();
        let ext = path
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        match ext.as_str() {
            "utoc" => utocs.push(path),
            "pak" => paks.push(path),
            _ => {}
        }
    }
    utocs.sort();
    paks.sort();
    if utocs.is_empty() {
        return Err(format!("{}: no .utoc files", dir.display()));
    }
    Ok((utocs, paks))
}

/// Which files a run read, so its output can be matched to them.
fn provenance_of(container: &Container, utoc: &Path, package_chunks: usize) -> Provenance {
    Provenance {
        name: container.name.clone(),
        container_id: container.toc.container_id,
        toc_entries: container.toc.chunk_ids.len(),
        package_chunks,
        utoc_bytes: file_len(utoc),
        ucas_bytes: file_len(&container.ucas_path),
        ucas_modified_unix: modified(&container.ucas_path),
    }
}

fn load_script_objects(global: &Path) -> Result<(ScriptObjects, Container), String> {
    let container = Container::open(global).map_err(|e| e.to_string())?;
    let entries: Vec<usize> = container
        .toc
        .chunk_ids
        .iter()
        .enumerate()
        .filter(|(_, id)| id.chunk_type == CHUNK_SCRIPT_OBJECTS)
        .map(|(i, _)| i)
        .collect();
    if entries.len() != 1 {
        return Err(format!(
            "{}: {} script object chunks, expected exactly 1",
            global.display(),
            entries.len()
        ));
    }
    let mut ucas = container.open_ucas().map_err(|e| e.to_string())?;
    let bytes = container
        .read_chunk(&mut ucas, entries[0], u64::MAX)
        .map_err(|e| e.to_string())?;
    let script = parse_script_objects(&bytes).map_err(|e| format!("{}: {e}", global.display()))?;
    Ok((script, container))
}

type Scanned = Vec<(Job, PackageScan)>;
type Failed = Vec<(Job, String)>;

/// Read every package on up to `workers` threads. Results come back in job
/// order, so the output does not depend on scheduling.
fn scan_all(
    containers: &[Container],
    jobs: &[Job],
    script: &ScriptObjects,
    workers: usize,
) -> (Scanned, Failed) {
    let next = AtomicUsize::new(0);
    let results: Mutex<Vec<(usize, Result<PackageScan, String>)>> =
        Mutex::new(Vec::with_capacity(jobs.len()));
    std::thread::scope(|s| {
        let scan = || {
            let mut handles: Vec<Option<std::fs::File>> =
                (0..containers.len()).map(|_| None).collect();
            let mut local = Vec::new();
            loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(job) = jobs.get(i) else { break };
                let container = &containers[job.container];
                let outcome = match &mut handles[job.container] {
                    Some(file) => Ok(file),
                    slot => container.open_ucas().map(|file| slot.insert(file)),
                }
                .and_then(|file| scan_package(container, file, job, script))
                .map_err(|e| e.to_string());
                local.push((i, outcome));
            }
            results
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .extend(local);
        };
        // The calling thread always works. If the OS refuses another
        // worker, the remaining threads still drain every job exactly once.
        for _ in 1..workers.min(jobs.len()) {
            if std::thread::Builder::new().spawn_scoped(s, scan).is_err() {
                break;
            }
        }
        scan();
    });
    let mut all = results.into_inner().unwrap_or_else(|p| p.into_inner());
    all.sort_by_key(|(i, _)| *i);
    let mut ok = Vec::new();
    let mut failed = Vec::new();
    for (i, outcome) in all {
        match outcome {
            Ok(scan) => ok.push((jobs[i].clone(), scan)),
            Err(e) => failed.push((jobs[i].clone(), e)),
        }
    }
    (ok, failed)
}

/// A file's size, `None` when its metadata cannot be read: printed as `?` and
/// as JSON `null`, never as a plausible 0. So is `modified`.
fn file_len(path: &Path) -> Option<u64> {
    std::fs::metadata(path).map(|m| m.len()).ok()
}

/// Modification time in seconds since the Unix epoch.
fn modified(path: &Path) -> Option<u64> {
    let time = std::fs::metadata(path).and_then(|m| m.modified()).ok()?;
    time.duration_since(UNIX_EPOCH).ok().map(|d| d.as_secs())
}

fn text_or_absent(n: Option<u64>) -> String {
    n.map_or_else(|| "?".to_owned(), |n| n.to_string())
}

fn json_or_null(n: Option<u64>) -> String {
    n.map_or_else(|| "null".to_owned(), |n| n.to_string())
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

fn row_fields(r: &Row) -> [&str; 10] {
    [
        &r.instance,
        r.kind,
        &r.class,
        r.class_kind,
        &r.native_class,
        &r.asset,
        &r.export,
        &r.outer,
        &r.class_ref,
        &r.container,
    ]
}

fn render_tsv(rows: &[Row]) -> String {
    let mut out = COLUMNS.join("\t");
    out.push('\n');
    for r in rows {
        let fields: Vec<String> = row_fields(r).iter().map(|f| tsv_escape(f)).collect();
        out.push_str(&fields.join("\t"));
        out.push('\n');
    }
    out
}

/// Tabs, newlines and backslashes cannot appear raw in a TSV cell.
fn tsv_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c => out.push(c),
        }
    }
    out
}

fn json_string(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || (c as u32) > 0x7e => {
                let mut units = [0u16; 2];
                for u in c.encode_utf16(&mut units) {
                    let _ = write!(out, "\\u{u:04x}");
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn render_json(rows: &[Row], counts: &Counts, provenance: &[Provenance], paks: &Path) -> String {
    let mut out = String::from("{\n  \"paks_dir\": ");
    json_string(&mut out, &paks.display().to_string());
    out.push_str(",\n  \"containers\": [");
    for (i, p) in provenance.iter().enumerate() {
        out.push_str(if i == 0 { "\n    {" } else { ",\n    {" });
        out.push_str("\"name\": ");
        json_string(&mut out, &p.name);
        let _ = write!(
            out,
            ", \"container_id\": \"{:#018x}\", \"toc_entries\": {}, \"package_chunks\": {}, \
             \"utoc_bytes\": {}, \"ucas_bytes\": {}, \"ucas_modified_unix\": {}}}",
            p.container_id,
            p.toc_entries,
            p.package_chunks,
            json_or_null(p.utoc_bytes),
            json_or_null(p.ucas_bytes),
            json_or_null(p.ucas_modified_unix)
        );
    }
    out.push_str("\n  ],\n  \"counts\": {");
    for (i, (k, v)) in counts.pairs().iter().enumerate() {
        out.push_str(if i == 0 { "\n    " } else { ",\n    " });
        json_string(&mut out, k);
        let _ = write!(out, ": {v}");
    }
    out.push_str("\n  },\n  \"rows\": [");
    for (i, r) in rows.iter().enumerate() {
        out.push_str(if i == 0 { "\n    {" } else { ",\n    {" });
        for (j, (col, val)) in COLUMNS.iter().zip(row_fields(r)).enumerate() {
            if j > 0 {
                out.push_str(", ");
            }
            json_string(&mut out, col);
            out.push_str(": ");
            json_string(&mut out, val);
        }
        out.push('}');
    }
    out.push_str("\n  ]\n}\n");
    out
}

fn report(
    counts: &Counts,
    provenance: &[Provenance],
    legacy: &[PathBuf],
    failures: &[String],
    rows: &[Row],
    args: &Args,
) -> String {
    let mut err = String::new();
    let _ = writeln!(err, "paks: {}", one_line(&args.paks.to_string_lossy()));
    for p in provenance {
        let _ = writeln!(
            err,
            "  {:<32} id {:#018x}  {:>7} chunks  {:>6} packages  ucas {:>12} bytes  modified {}",
            one_line(&p.name),
            p.container_id,
            p.toc_entries,
            p.package_chunks,
            text_or_absent(p.ucas_bytes),
            text_or_absent(p.ucas_modified_unix)
        );
    }
    for pak in legacy {
        let _ = writeln!(
            err,
            "  not read (legacy .pak): {}",
            one_line(&pak.file_name().unwrap_or_default().to_string_lossy())
        );
    }
    for (k, v) in counts.pairs() {
        let _ = writeln!(err, "  {k:<36} {v}");
    }
    let _ = writeln!(err, "  rows written                         {}", rows.len());
    for line in failures.iter().take(20) {
        let _ = writeln!(err, "  failed: {}", one_line(line));
    }
    if failures.len() > 20 {
        let _ = writeln!(err, "  ... and {} more failures", failures.len() - 20);
    }
    if !args.names.is_empty() {
        let found: BTreeSet<&str> = rows.iter().map(|r| r.instance.as_str()).collect();
        for name in &args.names {
            if !found.contains(name.as_str()) {
                let _ = writeln!(
                    err,
                    "  not found: {} (no {} export that was read has this instance name)",
                    one_line(name),
                    args.kind
                        .as_deref()
                        .unwrap_or("gen_variable or cdo_subobject")
                );
            }
        }
    }
    err
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A one-chunk TOC over stored (uncompressed) bytes.
    fn stored_toc(len: usize, chunk_type: u8, directory_index: Vec<u8>) -> Vec<u8> {
        use crate::toc::tests::{TocSpec, build_toc, one_chunk_toc};
        let (l, n) = (len as u64, len as u32);
        build_toc(&TocSpec {
            directory_index,
            ..one_chunk_toc(chunk_type, (0, l), 0x10000, vec![], &[(0, n, n, 0)])
        })
    }

    fn script_a() -> Vec<u8> {
        crate::script::tests::script_from_paths(&["/Script/A"])
    }

    /// Run the tool with `--format json` over a synthetic Paks directory: a
    /// global container holding `script`, then `files`, which may replace it.
    /// Returns the exit code and the JSON, if any was written.
    fn run_synthetic(
        test: &str,
        script: &[u8],
        files: &[(&str, Vec<u8>)],
    ) -> (Result<i32, String>, Option<String>) {
        let root = vrf_testkit::TestDir::under(&std::env::temp_dir(), &format!("ecc-{test}"));
        let dir = root.join("Paks");
        std::fs::create_dir(&dir).unwrap();
        let global = stored_toc(script.len(), CHUNK_SCRIPT_OBJECTS, Vec::new());
        std::fs::write(dir.join("global.utoc"), global).unwrap();
        std::fs::write(dir.join("global.ucas"), script).unwrap();
        for (name, bytes) in files {
            std::fs::write(dir.join(name), bytes).unwrap();
        }
        let out = root.join("out.json");
        let args = Args {
            paks: dir.clone(),
            format: Format::Json,
            kind: None,
            names: BTreeSet::new(),
            jobs: 1,
            out: Some(out.clone()),
        };
        let code = run(&args, &mut std::io::sink());
        let json = std::fs::read_to_string(&out).ok();
        (code, json)
    }

    /// A container whose single chunk is not a package, so a run over it alone
    /// fails but still reports.
    fn other(directory_index: Vec<u8>) -> [(&'static str, Vec<u8>); 2] {
        [
            ("other.utoc", stored_toc(4, 2, directory_index)),
            ("other.ucas", vec![0; 4]),
        ]
    }

    /// A directory index with one root file per name, for TOC entries 0, 1, ...
    fn listing(files: &[&str]) -> Vec<u8> {
        const NONE: u32 = u32::MAX;
        let entries: Vec<_> = (0..files.len() as u32)
            .map(|i| {
                (
                    i,
                    if i + 1 == files.len() as u32 {
                        NONE
                    } else {
                        i + 1
                    },
                    i,
                )
            })
            .collect();
        crate::dirindex::tests::build_index("../", &[(NONE, NONE, NONE, 0)], &entries, files)
    }

    /// A container holding the one package `/Game/P`, with one component.
    fn package(utoc: &'static str, ucas: &'static str) -> [(&'static str, Vec<u8>); 2] {
        package_listed(utoc, ucas, Vec::new())
    }

    fn package_listed(
        utoc: &'static str,
        ucas: &'static str,
        directory_index: Vec<u8>,
    ) -> [(&'static str, Vec<u8>); 2] {
        use crate::toc::tests::{build_toc, one_chunk_toc};
        use crate::zen::tests::{PackageSpec, build_package};
        let pkg = build_package(&PackageSpec {
            names: vec!["/Game/P", "X_GEN_VARIABLE"],
            exports: vec![(1, 0, u64::MAX, 1 << 62, u64::MAX, 0)],
            ..PackageSpec::default()
        });
        let (l, n) = (pkg.len() as u64, pkg.len() as u32);
        let mut spec = one_chunk_toc(1, (0, l), 0x10000, vec![], &[(0, n, n, 0)]);
        spec.directory_index = directory_index;
        spec.chunks[0].0.id = crate::cityhash::hash_package_name("/Game/P");
        [(utoc, build_toc(&spec)), (ucas, pkg)]
    }

    #[test]
    fn input_tree_outputs_are_refused_before_scanning_or_writing() {
        let root = vrf_testkit::TestDir::temp();
        let paks = root.join("Paks");
        let sub = paks.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        let global = paks.join("global.utoc");
        std::fs::write(&global, b"unchanged").unwrap();
        let mut outputs = vec![global.clone(), sub.join("report"), sub.join("../report")];
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&sub, root.join("alias")).unwrap();
            outputs.push(root.join("alias/report"));
            std::os::unix::fs::symlink(&global, root.join("file")).unwrap();
            outputs.push(root.join("file"));
        }
        #[cfg(windows)]
        outputs.push(root.join("PAKS/new.json"));
        for out in outputs {
            let args = Args {
                paks: paks.clone(),
                format: Format::Json,
                kind: None,
                names: BTreeSet::new(),
                jobs: 1,
                out: Some(out),
            };
            let error = run(&args, &mut std::io::sink()).unwrap_err();
            assert!(error.contains("--out"), "{error}");
            assert_eq!(std::fs::read(&global).unwrap(), b"unchanged");
            assert_eq!(std::fs::read_dir(&paks).unwrap().count(), 2);
            assert_eq!(std::fs::read_dir(&sub).unwrap().count(), 0);
        }
    }

    #[test]
    fn an_external_hard_link_is_replaced_without_truncating_the_source() {
        let root = vrf_testkit::TestDir::temp();
        let paks = root.join("Paks");
        std::fs::create_dir(&paks).unwrap();
        let input = paks.join("global.utoc");
        let out = root.join("classes.tsv");
        std::fs::write(&input, b"original").unwrap();
        std::fs::hard_link(&input, &out).unwrap();
        write_output(Some(&out), "report").unwrap();
        assert_eq!(std::fs::read(&out).unwrap(), b"report");
        assert_eq!(std::fs::read(&input).unwrap(), b"original");
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 2);
    }

    #[test]
    fn provenance_lists_the_global_container() {
        let (code, json) = run_synthetic("provenance", &script_a(), &other(Vec::new()));
        assert_eq!(code, Ok(1));
        let json = json.unwrap();
        let names: Vec<&str> = json
            .match_indices("\"name\": \"")
            .map(|(at, key)| {
                let rest = &json[at + key.len()..];
                &rest[..rest.find('"').unwrap()]
            })
            .collect();
        assert_eq!(names, ["global", "other"]);
    }

    #[test]
    fn directory_index_files_that_name_no_entry_of_their_own_are_counted() {
        use crate::dirindex::tests::build_index;
        const NONE: u32 = u32::MAX;
        // One directory holding three files, for TOC entries 0, 0 and 9; the
        // TOC has one entry.
        let index = build_index(
            "../../../",
            &[(NONE, NONE, NONE, 0)],
            &[(0, 1, 0), (1, 2, 0), (2, NONE, 9)],
            &["a.ubulk", "b.ubulk", "c.ubulk"],
        );
        let (code, json) = run_synthetic("dropped", &script_a(), &other(index));
        assert_eq!(code, Ok(1));
        let json = json.unwrap();
        assert!(json.contains("\"indexed_files\": 3,"), "{json}");
        assert!(json.contains("\"indexed_files_dropped\": 2,"), "{json}");
        let (_, json) = run_synthetic("none-dropped", &script_a(), &other(Vec::new()));
        let json = json.unwrap();
        assert!(json.contains("\"indexed_files_dropped\": 0,"), "{json}");
        assert!(json.contains("\"containers_failed\": 0,"), "{json}");
    }

    #[test]
    fn a_dropped_package_name_cannot_turn_an_incomplete_scan_into_a_pass() {
        // Two .uassets disappear from the old map: one was overwritten by
        // a later name, the other has no TOC entry at all.
        const END: u32 = u32::MAX;
        let index = dirindex::tests::build_index(
            "/",
            &[(END, END, END, 0)],
            &[(0, 1, 0), (1, 2, 0), (2, END, 9)],
            &["Q.uasset", "x.ubulk", "R.UMAP"],
        );
        let mut files = package("a.utoc", "a.ucas").to_vec();
        files.extend(other(index));
        let (code, json) = run_synthetic("lost-packages", &script_a(), &files);
        let json = json.unwrap();
        assert_eq!(code, Ok(1), "{json}");
        assert!(json.contains("\"indexed_files_dropped\": 2,"), "{json}");
        assert!(
            json.contains("\"package_files_not_package_chunks\": 2,"),
            "{json}"
        );
        assert!(json.contains("\"packages_read\": 1,"), "{json}");
    }

    #[test]
    fn a_late_matching_stem_does_not_clear_a_dropped_package() {
        const END: u32 = u32::MAX;
        let index = dirindex::tests::build_index(
            "/",
            &[(END, END, END, 0)],
            &[(0, 1, 0), (1, END, 0)],
            &["Q.uasset", "P.uasset"],
        );
        let files = package_listed("a.utoc", "a.ucas", index);
        let (code, json) = run_synthetic("duplicate-packages", &script_a(), &files);
        let json = json.unwrap();
        assert_eq!(code, Ok(1), "{json}");
        assert!(json.contains("\"indexed_files_dropped\": 1,"), "{json}");
        assert!(json.contains("\"file_stem_matches\": 1,"), "{json}");
    }

    /// The bad containers sort first, so the good one is reached only by going
    /// on past them.
    #[test]
    fn an_unreadable_container_is_counted_and_the_rest_are_read() {
        let mut files = vec![
            ("a.utoc", b"not a toc".to_vec()),
            ("b.utoc", stored_toc(4, 2, vec![1])),
            ("b.ucas", vec![0; 4]),
        ];
        files.extend(package("c.utoc", "c.ucas"));
        let (code, json) = run_synthetic("unreadable", &script_a(), &files);
        assert_eq!(code, Ok(1));
        let json = json.unwrap();
        for part in [
            "\"containers\": 1,",
            "\"containers_failed\": 2,",
            "\"packages_read\": 1,",
            "\"instance\": \"X\"",
        ] {
            assert!(json.contains(part), "{part}: {json}");
        }
    }

    #[test]
    fn a_run_whose_every_container_fails_is_not_a_pass() {
        let files = [("a.utoc", b"not a toc".to_vec())];
        let (code, json) = run_synthetic("all-failed", &script_a(), &files);
        assert_eq!(code, Ok(1));
        let json = json.unwrap();
        assert!(json.contains("\"containers\": 0,"), "{json}");
        assert!(json.contains("\"containers_failed\": 1,"), "{json}");
    }

    #[test]
    fn an_unreadable_global_container_is_a_setup_error() {
        let mut files = vec![("global.utoc", b"not a toc".to_vec())];
        files.extend(package("a.utoc", "a.ucas"));
        let (code, json) = run_synthetic("bad-global", &script_a(), &files);
        assert!(code.unwrap_err().contains("global.utoc"));
        assert_eq!(json, None);
    }

    /// The same package over a nonempty map passes, so only the empty map can
    /// fail the second run.
    #[test]
    fn an_empty_script_map_is_not_a_passing_self_check() {
        let files = package("a.utoc", "a.ucas");
        let (code, json) = run_synthetic("script", &script_a(), &files);
        assert_eq!(code, Ok(0));
        assert!(json.is_some());
        // An empty name batch and a zero object count.
        let (code, json) = run_synthetic("no-script", &[0; 8], &files);
        assert_eq!(code, Ok(1));
        let json = json.unwrap();
        assert!(json.contains("\"script_objects\": 0,"), "{json}");
        assert!(json.contains("\"packages_read\": 1,"), "{json}");
    }

    /// A package file whose chunk is no package was not read, and a package
    /// under another file's name fails the name self-check: neither is an OK.
    #[test]
    fn a_misnamed_or_missing_package_is_not_a_pass() {
        let run = |test: &str, name: &str, stray: &str| {
            let mut files = package_listed("a.utoc", "a.ucas", listing(&[name])).to_vec();
            files.extend(other(listing(&[stray])));
            let (code, json) = run_synthetic(test, &script_a(), &files);
            (code, json.unwrap())
        };
        assert_eq!(run("listed", "P.uasset", "x.ubulk").0, Ok(0));
        let (code, json) = run("misnamed", "Q.uasset", "x.ubulk");
        assert!(json.contains("\"file_stem_mismatches\": 1,"), "{json}");
        assert_eq!(code, Ok(1));
        let (code, json) = run("missing", "P.uasset", "B.uasset");
        let missing = "\"package_files_not_package_chunks\": 1,";
        assert!(json.contains(missing), "{json}");
        assert_eq!(code, Ok(1));
    }

    #[test]
    fn a_class_key_requires_an_uncontested_definition_from_a_checked_package() {
        use scan::{ClassExport, ClassRef};
        let container = Container {
            name: "test".into(),
            ucas_path: PathBuf::new(),
            toc: toc::parse_toc(&stored_toc(1, CHUNK_EXPORT_BUNDLE_DATA, Vec::new())).unwrap(),
        };
        let job = Job {
            container: 0,
            entry: 0,
            file: None,
        };
        let make = |name: &str, parent: u64, valid: bool| {
            let class = ClassExport {
                path: name.into(),
                super_ref: ClassRef::Script(parent),
            };
            (
                job.clone(),
                PackageScan {
                    name: "/Game/P".into(),
                    package_id_matches: valid,
                    file_stem_matches: None,
                    exports: 1,
                    candidates: vec![],
                    classes: vec![(7, class)],
                },
            )
        };
        let tally = |scans| {
            let mut counts = Counts {
                script_objects: 1,
                script_paths_resolved: 1,
                ..Counts::default()
            };
            let table = tally_scans(&scans, std::slice::from_ref(&container), &mut counts);
            (table, counts)
        };
        let valid = make("/Game/P.A", 4, true);
        let (table, counts) = tally(vec![valid.clone(), valid.clone()]);
        assert_eq!(counts.duplicate_class_keys, 1);
        assert!(!run_failed(&counts));
        assert!(table.contains_key(&(1, 7)));
        for different in [make("/Game/P.B", 4, true), make("/Game/P.A", 5, true)] {
            // A later matching definition cannot undo a conflict.
            for scans in [
                vec![valid.clone(), different.clone(), valid.clone()],
                vec![different, valid.clone(), valid.clone()],
            ] {
                let (table, counts) = tally(scans);
                assert_eq!(counts.duplicate_class_keys, 2);
                assert_eq!(counts.conflicting_class_keys, 1);
                assert!(table.is_empty(), "{table:?}");
                assert!(run_failed(&counts));
            }
        }
        let mut wrong = make("/Game/Wrong.A", 4, false);
        wrong.1.candidates.push(scan::Candidate {
            kind: "gen_variable",
            instance: "X".into(),
            export: "X_GEN_VARIABLE".into(),
            outer: String::new(),
            class: ClassRef::Local(1, 7, "A".into()),
            numbered: false,
        });
        let (table, counts) = tally(vec![wrong.clone()]);
        assert_eq!(counts.package_id_mismatches, 1);
        assert!(table.is_empty(), "{table:?}");
        let mut counts = Counts::default();
        let args = Args {
            paks: PathBuf::new(),
            format: Format::Json,
            kind: None,
            names: BTreeSet::new(),
            jobs: 1,
            out: None,
        };
        let scans = vec![valid, wrong];
        let containers = [container];
        let table = tally_scans(&scans, &containers, &mut counts);
        let script = parse_script_objects(&script_a()).unwrap();
        let rows = build_rows(&scans, &containers, &script, &table, &args, &mut counts);
        assert_eq!(rows[0].class, "?");
        assert_eq!(rows[0].class_kind, "export_unresolved");
    }

    #[test]
    fn a_size_or_time_that_cannot_be_read_is_absent_not_zero() {
        let missing = Path::new("no such dir/no such file.ucas");
        assert_eq!((file_len(missing), modified(missing)), (None, None));
        assert_eq!(text_or_absent(file_len(missing)), "?");
        assert_eq!(json_or_null(modified(missing)), "null");
        // Tests run from the package root.
        let here = Path::new("Cargo.toml");
        let len = std::fs::metadata(here).unwrap().len();
        assert_eq!(text_or_absent(file_len(here)), len.to_string());
        assert!(modified(here).is_some_and(|t| t > 1_700_000_000));
    }

    #[test]
    fn every_class_kind_prints_zeros_and_strays_included() {
        let mut counts = Counts::default();
        counts.class_kinds.insert("cycle", 2);
        let pairs = counts.pairs();
        let kinds: Vec<(&str, usize)> = pairs
            .iter()
            .filter_map(|(k, n)| Some((k.strip_prefix("class_kind.")?, *n)))
            .collect();
        let known: Vec<(&str, usize)> = CLASS_KINDS.iter().map(|k| (*k, 0)).collect();
        assert_eq!(kinds[..8], known);
        assert_eq!(kinds[8..], [("cycle", 2)]);
    }

    #[test]
    fn json_and_tsv_escape_what_they_must() {
        let mut s = String::new();
        json_string(&mut s, "a\"b\\c\td\u{e9}");
        assert_eq!(s, "\"a\\\"b\\\\c\\td\\u00e9\"");
        assert_eq!(tsv_escape("a\tb\\c\n"), "a\\tb\\\\c\\n");
    }
}

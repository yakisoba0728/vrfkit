#![forbid(unsafe_code)]
//! Extract Blueprint component templates from unencrypted, cooked IoStore v5
//! containers. Status 1 retains readable rows. Status 2 means setup failed.

mod binary;
mod cli;
mod index;
mod objects;
mod output;
mod package;
mod report;
mod scan;
mod storage;
mod toc;

#[cfg(test)]
#[path = "../tests/support/mod.rs"]
mod support;
#[cfg(test)]
mod tests;

use cli::Options;
use objects::Scripts;
use report::{Report, Row, Source, diagnostic};
use scan::{Classes, Job, KINDS, Scan};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use storage::Container;

type Result<T> = std::result::Result<T, String>;

fn discover(folder: &Path) -> Result<(Vec<PathBuf>, Vec<PathBuf>)> {
    let mut tables = Vec::new();
    let mut legacy = Vec::new();
    let failure = |e| format!("{}: {e}", folder.display());
    for item in std::fs::read_dir(folder).map_err(failure)? {
        let path = item.map_err(failure)?.path();
        match path.extension() {
            Some(ext) if ext.eq_ignore_ascii_case("utoc") => tables.push(path),
            Some(ext) if ext.eq_ignore_ascii_case("pak") => legacy.push(path),
            _ => {}
        }
    }
    if tables.is_empty() {
        return Err(format!("{}: no .utoc files", folder.display()));
    }
    tables.sort();
    legacy.sort();
    Ok((tables, legacy))
}

fn scripts(folder: &Path, report: &mut Report) -> Result<Scripts> {
    let global = folder.join("global.utoc");
    if !global.is_file() {
        return Err(format!("{}: not found", global.display()));
    }
    let c = Container::open(&global)?;
    let mut ids = c
        .toc
        .chunks
        .iter()
        .enumerate()
        .filter(|(_, ch)| ch.kind == toc::SCRIPTS);
    let first = ids.next().map(|(i, _)| i);
    let count = usize::from(first.is_some()) + ids.count();
    let entry = first.filter(|_| count == 1).ok_or_else(|| {
        format!(
            "{}: {count} script object chunks, expected exactly 1",
            global.display()
        )
    })?;
    let bytes = c.read(&mut c.data()?, entry, Some(u64::MAX))?;
    let scripts = Scripts::parse(&bytes).map_err(|e| format!("{}: {e}", global.display()))?;
    let counts = &mut report.counts;
    counts.script_objects = scripts.total;
    counts.script_paths_resolved = scripts.resolved;
    counts.script_hash_matches = scripts.verified();
    counts.script_hash_mismatches = scripts.resolved - scripts.verified();
    report.sources.push(Source::new(&c, &global, 0));
    Ok(scripts)
}

fn add_container(
    path: &Path,
    id: usize,
    report: &mut Report,
    jobs: &mut Vec<Job>,
) -> Result<Container> {
    let mut c = Container::open(path)?;
    let files = index::listing(&c.toc.directory).map_err(|e| format!("{}: {e}", c.name))?;
    // The directory has served its purpose. Do not keep it in every worker's input.
    c.toc.directory = Vec::new();
    let chunks = &c.toc.chunks;
    let counts = &mut report.counts;
    counts.containers += 1;
    counts.toc_entries += chunks.len();
    counts.indexed_files += files.len();
    let mut listed = vec![None; chunks.len()];
    for (name, raw) in files {
        let entry = raw as usize;
        let package = name.rsplit_once('.').is_some_and(|(_, ext)| {
            ext.eq_ignore_ascii_case("uasset") || ext.eq_ignore_ascii_case("umap")
        });
        if package
            && chunks
                .get(entry)
                .is_none_or(|chunk| chunk.kind != toc::PACKAGE)
        {
            counts.package_files_not_package_chunks += 1;
        }
        match listed.get_mut(entry) {
            Some(slot) => counts.indexed_files_dropped += usize::from(slot.replace(name).is_some()),
            None => counts.indexed_files_dropped += 1,
        }
    }
    let start = jobs.len();
    for (entry, (chunk, file)) in chunks.iter().zip(listed).enumerate() {
        if chunk.kind == toc::PACKAGE {
            counts.package_chunks_unindexed += usize::from(file.is_none());
            jobs.push(Job {
                container: id,
                entry,
                file,
            });
        }
    }
    let count = jobs.len() - start;
    counts.package_chunks += count;
    report.sources.push(Source::new(&c, path, count));
    Ok(c)
}

fn collect(
    scans: Vec<Result<Scan>>,
    jobs: &[Job],
    containers: &[Container],
    scripts: &Scripts,
    options: &Options,
    report: &mut Report,
) {
    let counts = &mut report.counts;
    let mut classes = Classes::default();
    let mut readable = Vec::new();
    for (job, outcome) in jobs.iter().zip(scans) {
        let container = &containers[job.container].name;
        let mut scan = match outcome {
            Err(error) => {
                counts.packages_failed += 1;
                report.failures.push(format!(
                    "{container} entry {} ({}): {error}",
                    job.entry,
                    job.file.as_deref().unwrap_or("unindexed")
                ));
                continue;
            }
            Ok(scan) => scan,
        };
        counts.packages_read += 1;
        counts.exports += scan.exports;
        counts.class_objects += scan.classes.len();
        match scan.matching_stem {
            Some(true) => counts.file_stem_matches += 1,
            Some(false) => counts.file_stem_mismatches += 1,
            None => {}
        }
        if scan.matching_id {
            counts.package_id_matches += 1;
            for (key, class) in scan.classes.drain(..) {
                classes.add(key, class);
            }
        } else {
            counts.package_id_mismatches += 1;
        }
        if !scan.templates.is_empty() {
            readable.push((container, scan));
        }
    }
    counts.duplicate_class_keys = classes.duplicates;
    counts.conflicting_class_keys = classes.conflicts;
    for (container, scan) in readable {
        for item in scan.templates {
            if item.kind == "gen_variable" {
                counts.gen_variable += 1;
                counts.gen_variable_numbered += usize::from(item.numbered);
            } else {
                counts.cdo_subobject += 1;
            }
            let result = classes.resolve(scripts, &item.reference, scan.matching_id);
            counts.class[result.kind] += 1;
            if options.kind.as_deref().is_some_and(|k| k != item.kind)
                || !options.names.is_empty() && !options.names.contains(&item.instance)
            {
                continue;
            }
            report.rows.push(Row {
                instance: item.instance,
                kind: item.kind,
                asset: scan.asset.clone(),
                export: item.export,
                class: result.class.to_owned(),
                category: KINDS[result.kind],
                native: result.native.to_owned(),
                outer: item.outer,
                reference: result.display,
                container: container.clone(),
            });
        }
    }
    report.rows.sort_unstable();
}

fn run(options: Options, diagnostics: &mut impl Write) -> Result<u8> {
    let out = options
        .out
        .as_ref()
        .map(|p| output::destination(&options.paks, p))
        .transpose()?;
    let (tables, legacy) = discover(&options.paks)?;
    let mut report = Report {
        legacy,
        ..Report::default()
    };
    report.counts.legacy_paks_not_read = report.legacy.len();
    let scripts = scripts(&options.paks, &mut report)?;
    let mut containers = Vec::new();
    let mut jobs = Vec::new();
    for path in tables {
        if path
            .file_name()
            .is_some_and(|s| s.eq_ignore_ascii_case("global.utoc"))
        {
            continue;
        }
        match add_container(&path, containers.len(), &mut report, &mut jobs) {
            Ok(container) => containers.push(container),
            Err(error) => {
                report.counts.containers_failed += 1;
                report.failures.push(error);
            }
        }
    }
    if containers.is_empty() && report.counts.containers_failed == 0 {
        return Err(format!(
            "{}: no .utoc containers besides global",
            options.paks.display()
        ));
    }
    let scans = scan::scan(&jobs, &containers, &scripts, options.jobs);
    collect(scans, &jobs, &containers, &scripts, &options, &mut report);
    let listing = if options.json {
        report.json(&options.paks)
    } else {
        report.tsv()
    };
    output::publish(&options.paks, out.as_deref(), &listing)?;
    let _ = diagnostics.write_all(report.summary(&options).as_bytes());
    Ok(u8::from(report.counts.failed()))
}

fn main() -> ExitCode {
    let mut err = std::io::stderr();
    let outcome = match cli::parse(std::env::args_os().skip(1)) {
        Ok(options) => run(options, &mut err),
        Err(message) => {
            if !message.is_empty() {
                let _ = writeln!(err, "error: {}", diagnostic(&message));
            }
            let _ = writeln!(err, "{}", cli::USAGE);
            return ExitCode::from(2);
        }
    };
    match outcome {
        Ok(code) => ExitCode::from(code),
        Err(message) => {
            let _ = writeln!(err, "error: {}", diagnostic(&message));
            ExitCode::from(2)
        }
    }
}

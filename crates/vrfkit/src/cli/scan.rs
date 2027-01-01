#![forbid(unsafe_code)]

//! Scan physical chunk extents only. No packet decoder or build gate is needed.

use super::json::{Document, quoted, signed};
use crate::command::{at, safe};
use crate::{BuildId, ChunkType, CommandError, ContainerError, Fault, ReplayFile};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::sync_channel;
use std::thread;

fn directory(dir: Option<&str>) -> io::Result<PathBuf> {
    if let Some(dir) = dir {
        return Ok(dir.into());
    }
    if cfg!(windows) {
        let local = std::env::var_os("LOCALAPPDATA")
            .filter(|s| !s.is_empty())
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "LOCALAPPDATA is unset"))?;
        Ok(PathBuf::from(local).join("VALORANT/Saved/Demos"))
    } else {
        Ok(".".into())
    }
}

fn files(root: &Path, recursive: bool) -> io::Result<Vec<PathBuf>> {
    let mut dirs = vec![PathBuf::new()];
    let mut paths = Vec::new();
    while let Some(dir) = dirs.pop() {
        let folder = root.join(&dir);
        for entry in fs::read_dir(&folder).map_err(|e| at(&folder, e))? {
            let entry = entry?;
            let path = dir.join(entry.file_name());
            let kind = entry.file_type()?;
            if recursive && kind.is_dir() {
                dirs.push(path);
            } else if kind.is_file()
                && path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("vrf"))
            {
                paths.push(path);
            }
        }
    }
    paths.sort_unstable_by(|a, b| a.as_os_str().cmp(b.as_os_str()));
    Ok(paths)
}

#[derive(Default)]
struct Row {
    size: Option<u64>,
    error: Option<&'static str>,
    branch: Option<String>,
    map: Option<String>,
    duration: i32,
    compressed: bool,
    encrypted: bool,
    // Header (including the required first header), data, checkpoint, event, unknown.
    chunks: [u64; 5],
}

impl Row {
    fn read(path: &Path, redact: bool) -> Self {
        let mut row = Self::default();
        if let Err(error) = row.populate(path, redact) {
            row.size = row
                .size
                .or_else(|| fs::metadata(path).ok().map(|m| m.len()));
            row.error = Some(match error {
                Fault::Io(_) => "io",
                Fault::Container(e)
                    if matches!(
                        e.downcast_ref::<ContainerError>(),
                        Some(ContainerError::Truncated { .. })
                    ) =>
                {
                    "truncated"
                }
                _ => "container",
            });
        }
        row
    }

    fn populate(&mut self, path: &Path, redact: bool) -> Result<(), Fault> {
        let input = ReplayFile::open(path)?;
        self.size = Some(input.len());
        let pre = input.metadata();
        let branch = &pre.header.replay_version.branch;
        if !redact || public_branch(branch) {
            self.branch = Some(branch.clone());
        }
        self.map = pre
            .header
            .level_names_and_times
            .iter()
            .find_map(|(level, _)| {
                vrf_data::LEVEL_PACKAGES.iter().find_map(|&package| {
                    let name = package.rsplit('/').next()?;
                    (level == package || level == name).then(|| name.to_owned())
                })
            });
        if !redact && self.map.is_none() {
            self.map = pre
                .header
                .level_names_and_times
                .iter()
                .find_map(|(level, _)| {
                    let name = level.split('?').next()?.rsplit('/').next()?;
                    (!name.is_empty()).then(|| name.to_owned())
                });
        }
        self.duration = pre.info.length_in_ms;
        self.compressed = pre.info.compressed;
        self.encrypted = pre.info.encrypted;
        self.chunks[0] = 1;
        input.for_each_header(|kind, _| {
            let index = match kind {
                ChunkType::Header => 0,
                ChunkType::ReplayData => 1,
                ChunkType::Checkpoint => 2,
                ChunkType::Event => 3,
                ChunkType::Unknown(_) => 4,
            };
            self.chunks[index] += 1;
        })
    }

    fn build(&self) -> Option<&str> {
        self.branch
            .as_deref()?
            .split_once("release-")
            .map(|(_, build)| build)
            .filter(|s| !s.is_empty())
    }

    fn compatibility(&self) -> &'static str {
        if self.error.is_some() {
            "invalid_container"
        } else if self
            .branch
            .as_deref()
            .and_then(BuildId::for_branch)
            .is_some()
        {
            "supported"
        } else {
            "unsupported_build"
        }
    }

    fn status(&self) -> &'static str {
        if self.error.is_some() {
            "invalid"
        } else {
            "ok"
        }
    }

    fn json(&self, path: &str) -> String {
        let mut doc = Document::new(512);
        quoted(doc.key("path"), path);
        doc.optional("file_size", self.size, super::json::unsigned);
        quoted(doc.key("status"), self.status());
        doc.optional("error", self.error, quoted);
        doc.optional("branch", self.branch.as_deref(), quoted);
        doc.optional("build", self.build(), quoted);
        let compatibility = self.compatibility();
        doc.boolean("supported", compatibility == "supported");
        quoted(doc.key("compatibility"), compatibility);
        doc.optional("map", self.map.as_deref(), quoted);
        if self.chunks[0] == 0 {
            for field in ["duration_ms", "compressed", "encrypted"] {
                doc.add(field, "null");
            }
        } else {
            signed(doc.key("duration_ms"), self.duration.into());
            doc.boolean("compressed", self.compressed);
            doc.boolean("encrypted", self.encrypted);
        }
        if self.error.is_some() {
            doc.add("chunks", "null");
        } else {
            doc.object("chunks", |d| {
                for (name, count) in ["header", "replay_data", "checkpoint", "event", "unknown"]
                    .into_iter()
                    .zip(self.chunks)
                {
                    d.uint(name, count);
                }
            });
        }
        doc.finish()
    }

    fn table(&self, path: &str, out: &mut dyn Write) -> io::Result<()> {
        let size = self.size.map_or_else(|| "-".into(), |n| n.to_string());
        let mut duration = "-".to_owned();
        let mut flags = "--";
        let mut counts = "-".to_owned();
        if self.chunks[0] != 0 {
            duration = self.duration.to_string();
            flags = match (self.compressed, self.encrypted) {
                (true, true) => "CE",
                (true, false) => "C-",
                (false, true) => "-E",
                _ => "--",
            };
        }
        if self.error.is_none() {
            let [h, d, c, e, u] = self.chunks;
            counts = format!("{h}/{d}/{c}/{e}/{u}");
        }
        writeln!(
            out,
            "{:<7} {:<17} {size:>12} {duration:>11} {flags:2} {counts:<19} {:<10} {:<16} {:<36} {:<9} {}",
            self.status(),
            self.compatibility(),
            safe(self.map.as_deref().unwrap_or("-")),
            safe(self.build().unwrap_or("-")),
            safe(self.branch.as_deref().unwrap_or("-")),
            self.error.unwrap_or("-"),
            safe(path)
        )
    }
}

// Branches are untrusted metadata. Only publish release-shaped labels.
fn public_branch(branch: &str) -> bool {
    let Some(version) = branch.strip_prefix("++Ares-Core+release-") else {
        return false;
    };
    let version = ["console-", "pbe-", "china-"]
        .into_iter()
        .find_map(|p| version.strip_prefix(p))
        .unwrap_or(version);
    let digits = |s: &str| (1..=3).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit());
    version
        .split_once('.')
        .is_some_and(|(major, minor)| digits(major) && digits(minor))
}

// Interleave files across a small, fixed number of readers. One bounded
// queue per reader lets the writer drain in path order with backpressure.
// Dropping the receivers also stops outstanding work on an output error.
fn scan(
    root: &Path,
    paths: &[PathBuf],
    redact: bool,
    mut emit: impl FnMut(usize, Row) -> io::Result<()>,
) -> io::Result<()> {
    const READERS: usize = 8;
    if paths.len() < READERS {
        for (i, path) in paths.iter().enumerate() {
            emit(i, Row::read(&root.join(path), redact))?;
        }
        return Ok(());
    }
    thread::scope(|scope| {
        let mut queues = Vec::with_capacity(READERS);
        for lane in 0..READERS {
            let (tx, rx) = sync_channel(1);
            queues.push(rx);
            thread::Builder::new().spawn_scoped(scope, move || {
                for path in paths[lane..].iter().step_by(READERS) {
                    if tx.send(Row::read(&root.join(path), redact)).is_err() {
                        break;
                    }
                }
            })?;
        }
        for i in 0..paths.len() {
            let row = queues[i % READERS].recv().map_err(io::Error::other)?;
            emit(i, row)?;
        }
        Ok(())
    })
}

pub(super) fn run(
    dir: Option<&str>,
    recursive: bool,
    json: bool,
    redact: bool,
    out: &mut dyn Write,
) -> Result<(), CommandError> {
    let root = directory(dir)?;
    let paths = files(&root, recursive)?;
    let mut out = io::BufWriter::new(out);
    if json {
        write!(out, "{{\"schema_version\":1,\"files\":[")?;
    } else {
        writeln!(
            out,
            "{:<7} {:<17} {:>12} {:>11} CE {:<19} {:<10} {:<16} {:<36} {:<9} PATH",
            "STATUS",
            "COMPATIBILITY",
            "BYTES",
            "DURATION_MS",
            "H/D/C/E/U",
            "MAP",
            "BUILD",
            "BRANCH",
            "ERROR"
        )?;
    }
    scan(&root, &paths, redact, |i, row| {
        let path = if redact {
            format!("#{}", i + 1)
        } else {
            paths[i].to_string_lossy().into_owned()
        };
        if json {
            if i != 0 {
                write!(out, ",")?;
            }
            out.write_all(row.json(&path).as_bytes())?;
        } else {
            row.table(&path, &mut out)?;
        }
        Ok(())
    })?;
    if json {
        writeln!(out, "]}}")?;
    }
    out.flush()?;
    Ok(())
}

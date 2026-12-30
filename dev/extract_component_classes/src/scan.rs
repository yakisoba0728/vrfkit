#![forbid(unsafe_code)]

//! Two passes. First collect templates and public class definitions. Resolve
//! imports only after conflicting definitions have been removed globally.

use crate::Result;
use crate::binary::numbered;
use crate::objects::{INDEX, Scripts, package_id, path};
use crate::package::Package;
use crate::storage::Container;
use crate::toc::PACKAGE;
use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::fs::File;
use std::sync::{
    OnceLock,
    atomic::{AtomicUsize, Ordering},
};

pub struct Job {
    pub container: usize,
    pub entry: usize,
    pub file: Option<String>,
}

type Key = (u64, u64);

#[derive(Debug, Eq, PartialEq)]
pub enum Reference {
    Native(u64),
    Imported(Key, String),
    Local(Key, String),
    Null,
    Invalid(String),
}

impl Reference {
    fn read(pkg: &Package, id: u64, raw: u64) -> Result<Self> {
        let reference = match raw >> 62 {
            0 => match pkg.local(raw) {
                Some(export) => {
                    Self::Local((id, export.public_hash), export.name.render(&pkg.strings)?)
                }
                None => Self::Invalid(format!(
                    "local export {raw} outside {} exports",
                    pkg.exports.len()
                )),
            },
            1 => Self::Native(raw),
            2 => {
                let i = ((raw & INDEX) >> 32) as usize;
                let j = raw as u32 as usize;
                match (pkg.imports.get(i), pkg.hashes.get(j)) {
                    (Some(name), Some(&hash)) => {
                        Self::Imported((package_id(name), hash), name.clone())
                    }
                    _ => Self::Invalid(format!(
                        "package import {i}/{j} outside {} packages / {} hashes",
                        pkg.imports.len(),
                        pkg.hashes.len()
                    )),
                }
            }
            _ => Self::Null,
        };
        Ok(reference)
    }
}

pub struct Template {
    pub instance: String,
    pub kind: &'static str,
    pub numbered: bool,
    pub export: String,
    pub outer: String,
    pub reference: Reference,
}

#[derive(Debug, Eq, PartialEq)]
pub struct Definition {
    pub name: String,
    pub parent: Reference,
}

pub struct Scan {
    pub asset: String,
    pub matching_id: bool,
    pub matching_stem: Option<bool>,
    pub exports: usize,
    pub classes: Vec<(Key, Definition)>,
    pub templates: Vec<Template>,
}

pub fn inspect(pkg: Package, id: u64, filename: Option<&str>, scripts: &Scripts) -> Result<Scan> {
    let mut classes = Vec::new();
    let mut templates = Vec::new();
    for (index, entry) in pkg.exports.iter().enumerate() {
        if entry.public_hash != 0
            && entry.parent >> 62 != 3
            && scripts
                .get(entry.class)
                .is_some_and(|s| s.ends_with("Class"))
        {
            let local_path = path(Some(&pkg.path), index as u64, |n| {
                let obj = pkg.local(n)?;
                Some((obj.outer, obj.name.render(&pkg.strings).ok()?))
            });
            if let Some(name) = local_path {
                let parent = Reference::read(&pkg, id, entry.parent)?;
                classes.push(((id, entry.public_hash), Definition { name, parent }));
            }
        }
        let outer = pkg.local(entry.outer);
        let base = entry.name.base(&pkg.strings)?;
        let (kind, instance, has_number) = if let Some(stem) = base.strip_suffix("_GEN_VARIABLE") {
            (
                "gen_variable",
                numbered(stem, entry.name.number),
                entry.name.number != 0,
            )
        } else if outer.is_some_and(|parent| {
            parent
                .name
                .base(&pkg.strings)
                .is_ok_and(|n| n.starts_with("Default__"))
        }) {
            ("cdo_subobject", entry.name.render(&pkg.strings)?, false)
        } else {
            continue;
        };
        templates.push(Template {
            instance,
            kind,
            numbered: has_number,
            export: entry.name.render(&pkg.strings)?,
            outer: outer
                .map(|e| e.name.render(&pkg.strings))
                .transpose()?
                .unwrap_or_default(),
            reference: Reference::read(&pkg, id, entry.class)?,
        });
    }
    let matching_stem = filename.map(|file| {
        let basename = file.rsplit('/').next().unwrap_or_default();
        let stem = basename.rsplit_once('.').map_or(basename, |pair| pair.0);
        stem.eq_ignore_ascii_case(pkg.path.rsplit('/').next().unwrap_or_default())
    });
    Ok(Scan {
        matching_id: package_id(&pkg.path) == id,
        matching_stem,
        asset: pkg.path,
        exports: pkg.exports.len(),
        templates,
        classes,
    })
}

fn scan_one(job: &Job, c: &Container, file: &mut Option<File>, scripts: &Scripts) -> Result<Scan> {
    let chunk = c
        .toc
        .chunks
        .get(job.entry)
        .ok_or_else(|| format!("chunk {} out of range", job.entry))?;
    if chunk.kind != PACKAGE {
        return Err(format!(
            "chunk {} is type {}, not a package",
            job.entry, chunk.kind
        ));
    }
    let data = match file {
        Some(open) => open,
        None => file.insert(c.data()?),
    };
    let header = c.read(data, job.entry, None)?;
    inspect(
        Package::parse(&header)?,
        chunk.id,
        job.file.as_deref(),
        scripts,
    )
}

/// Workers share the immutable index. Each owns its file offsets and publishes
/// the result directly in the corresponding job slot, independent of scheduling.
pub fn scan(
    jobs: &[Job],
    containers: &[Container],
    scripts: &Scripts,
    workers: usize,
) -> Vec<Result<Scan>> {
    let next = AtomicUsize::new(0);
    let slots: Vec<_> = (0..jobs.len()).map(|_| OnceLock::new()).collect();
    std::thread::scope(|scope| {
        let drain = || {
            // Jobs are grouped by container and claimed in increasing order.
            // Release the previous handle before opening the next one.
            let mut current = None;
            let mut file = None;
            loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(job) = jobs.get(i) else {
                    break;
                };
                let c = job.container;
                if current != Some(c) {
                    file = None;
                    current = Some(c);
                }
                let result = scan_one(job, &containers[c], &mut file, scripts);
                assert!(slots[i].set(result).is_ok());
            }
        };
        for _ in 1..workers.min(jobs.len()) {
            if next.load(Ordering::Relaxed) >= jobs.len()
                || std::thread::Builder::new()
                    .spawn_scoped(scope, drain)
                    .is_err()
            {
                break;
            }
        }
        drain();
    });
    slots
        .into_iter()
        .map(|s| s.into_inner().expect("job drained"))
        .collect()
}

/// A tombstone prevents a third definition from undoing a previous conflict.
#[derive(Default)]
pub struct Classes {
    rows: HashMap<Key, Option<Definition>>,
    pub duplicates: usize,
    pub conflicts: usize,
}

pub const KINDS: [&str; 8] = [
    "script_import",
    "script_import_unresolved",
    "package_import",
    "package_import_unresolved",
    "export",
    "export_unresolved",
    "null",
    "bad_index",
];

pub struct Resolution<'a> {
    pub class: &'a str,
    pub native: &'a str,
    pub kind: usize,
    pub display: String,
}

impl Classes {
    pub fn add(&mut self, key: Key, definition: Definition) {
        match self.rows.entry(key) {
            Entry::Vacant(slot) => {
                slot.insert(Some(definition));
            }
            Entry::Occupied(mut slot) => {
                self.duplicates += 1;
                if slot
                    .get()
                    .as_ref()
                    .is_some_and(|prior| prior != &definition)
                {
                    self.conflicts += 1;
                    slot.insert(None);
                }
            }
        }
    }

    fn native<'a>(&'a self, scripts: &'a Scripts, mut at: &'a Reference) -> Option<&'a str> {
        for _ in 0..64 {
            match at {
                Reference::Native(index) => return scripts.get(*index),
                Reference::Imported(key, _) | Reference::Local(key, _) => {
                    at = &self.rows.get(key)?.as_ref()?.parent
                }
                _ => return None,
            }
        }
        None
    }

    pub fn resolve<'a>(
        &'a self,
        scripts: &'a Scripts,
        r: &Reference,
        trusted: bool,
    ) -> Resolution<'a> {
        let defined = |key: &Key, kind, display, valid: bool| {
            if let Some(Some(item)) = self.rows.get(key).filter(|_| valid) {
                Resolution {
                    class: &item.name,
                    native: self.native(scripts, &item.parent).unwrap_or("?"),
                    kind,
                    display,
                }
            } else {
                Resolution {
                    class: "?",
                    native: "?",
                    kind: kind + 1,
                    display,
                }
            }
        };
        match r {
            Reference::Native(i) => {
                let name = scripts.get(*i);
                Resolution {
                    class: name.unwrap_or("?"),
                    native: name.unwrap_or("?"),
                    kind: usize::from(name.is_none()),
                    display: format!("script:{i:#018x}"),
                }
            }
            Reference::Imported(key, name) => {
                defined(key, 2, format!("package:{name}#{:#018x}", key.1), true)
            }
            Reference::Local(key, name) => defined(key, 4, format!("export:{name}"), trusted),
            Reference::Null => Resolution {
                class: "?",
                native: "?",
                kind: 6,
                display: "null".into(),
            },
            Reference::Invalid(s) => Resolution {
                class: "?",
                native: "?",
                kind: 7,
                display: s.clone(),
            },
        }
    }
}

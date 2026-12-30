#![forbid(unsafe_code)]

//! Export siblings are also recognized by the recovery scanner. Match the
//! entire name, including both decimal runs. Older siblings are report-only.

use super::inventory::{Inventory, exists};
use crate::command::{at, is_link, parent, safe};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use vrf_export::MANIFEST;

const LIMIT: usize = 206;
static NEXT: AtomicU64 = AtomicU64::new(0);

// An accepted parent such as out/.. must still resolve while out is
// temporarily renamed. Anchor every sibling under the same verified path.
#[cfg(unix)]
pub(super) fn anchor(dir: &Path, id: super::Identity) -> io::Result<PathBuf> {
    let resolved = fs::canonicalize(dir).map_err(|e| at(dir, e))?;
    super::direct(&resolved)?;
    id.verify(&resolved)?;
    Ok(resolved)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    Stage,
    Prior,
}

struct Pattern {
    prefix: OsString,
    tag: Option<String>,
}

impl Pattern {
    fn for_name(name: &OsStr) -> Self {
        let mut prefix = OsString::from(".");
        prefix.push(name);
        prefix.push(".vrfkit-");
        // A grouping hint for long names, never an ownership check.
        let tag = (name.len() > LIMIT).then(|| {
            let mut code = 0xcbf29ce484222325u64;
            for &byte in name.as_encoded_bytes() {
                code ^= u64::from(byte);
                code = code.wrapping_mul(0x100000001b3);
            }
            format!("{code:020}")
        });
        Self { prefix, tag }
    }

    fn candidate(&self, dir: &Path, kind: Kind) -> PathBuf {
        let label = match kind {
            Kind::Stage => "staging",
            Kind::Prior => "previous",
        };
        let mut name = if self.tag.is_some() {
            OsString::from("...vrfkit-")
        } else {
            self.prefix.clone()
        };
        let nonce = NEXT.fetch_add(1, Ordering::Relaxed);
        let tag = self.tag.as_deref().unwrap_or_default();
        name.push(format!("{label}-{}-{tag}{nonce}", std::process::id()));
        dir.join(name)
    }

    fn classify(&self, name: &OsStr) -> Option<Kind> {
        let bytes = name.as_encoded_bytes();
        let (suffix, tag) = if let Some(s) = bytes.strip_prefix(self.prefix.as_encoded_bytes()) {
            (s, "".as_bytes())
        } else {
            (
                bytes.strip_prefix(b"...vrfkit-")?,
                self.tag.as_ref()?.as_bytes(),
            )
        };
        let mut parts = suffix.split(|b| *b == b'-');
        let kind = match parts.next()? {
            b"staging" => Kind::Stage,
            b"previous" => Kind::Prior,
            _ => return None,
        };
        let pid = parts.next()?;
        let serial = parts.next()?.strip_prefix(tag)?;
        let digits = |s: &[u8]| !s.is_empty() && s.iter().all(u8::is_ascii_digit);
        (digits(pid) && digits(serial) && parts.next().is_none()).then_some(kind)
    }
}

pub(super) fn stage(destination: &Path, name: &OsStr, replacing: bool) -> io::Result<PathBuf> {
    let pattern = Pattern::for_name(name);
    let builder = &mut fs::DirBuilder::new();
    #[cfg(unix)]
    if replacing {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    #[cfg(not(unix))]
    let _ = replacing;
    loop {
        let candidate = pattern.candidate(parent(destination), Kind::Stage);
        match builder.create(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(at(&candidate, e)),
        }
    }
}

pub(super) fn backup(destination: &Path) -> io::Result<PathBuf> {
    let pattern = Pattern::for_name(destination.file_name().expect("validated directory name"));
    loop {
        let path = pattern.candidate(parent(destination), Kind::Prior);
        if !exists(&path)? {
            return Ok(path);
        }
    }
}

pub(super) fn warn(err: &mut dyn Write, message: String) {
    let _ = writeln!(err, "warning: {}", safe(&message));
}

pub(super) fn scan(destination: &Path, name: &OsStr, missing: bool, err: &mut dyn Write) {
    let dir = parent(destination);
    let pattern = Pattern::for_name(name);
    let entries = match fs::read_dir(dir) {
        Ok(list) => list,
        Err(e) => {
            warn(
                err,
                format!(
                    "could not list {} to look for leftovers of an interrupted export: {e}",
                    dir.display()
                ),
            );
            return;
        }
    };
    let mut found = Vec::new();
    for entry in entries {
        let entry = match entry {
            Ok(value) => value,
            Err(e) => {
                warn(
                    err,
                    format!(
                        "could not read an entry of {} while looking for leftovers of an interrupted export: {e}",
                        dir.display()
                    ),
                );
                continue;
            }
        };
        if let Some(kind) = pattern.classify(&entry.file_name()) {
            let path = entry.path();
            match fs::symlink_metadata(&path) {
                Ok(meta) if meta.is_dir() && !is_link(&meta) => found.push((path, kind)),
                Ok(_) => {}
                Err(e) => warn(
                    err,
                    format!(
                        "could not tell whether {} is a leftover of an interrupted export: {e}",
                        path.display()
                    ),
                ),
            }
        }
    }
    found.sort_unstable();
    for (path, kind) in found {
        warn(err, recovery(&path, kind, destination, missing));
    }
}

fn recovery(path: &Path, kind: Kind, dest: &Path, missing: bool) -> String {
    let target = dest.display();
    let old = path.display();
    match kind {
        Kind::Stage if path.join(MANIFEST).is_file() => format!(
            "{old} may hold a complete, unpublished export to {target}; check it for recovery \
             once no export to that destination is running"
        ),
        Kind::Stage => format!(
            "{old} is the staging directory of an export to {target} that was interrupted or \
             is still running; it is not an export and is left in place -- check the contents \
             once no export to that destination is running"
        ),
        Kind::Prior if missing => format!(
            "{old} holds output that an earlier export to {target} moved aside and did not \
             remove, and {target} does not exist, so this may be the only copy of it; it is left \
             in place -- move it elsewhere to keep it"
        ),
        Kind::Prior => {
            let (extra, action) = match Inventory::read(path) {
                Ok(inventory) => inventory.recovery(path),
                Err(e) => (
                    format!(", and could not be listed to check for anything else ({e})"),
                    "look inside it before deleting it",
                ),
            };
            format!(
                "{old} holds output that an earlier export to {target} moved aside and did not \
                 remove{extra}; it is not the current export and is left in place -- {action}"
            )
        }
    }
}

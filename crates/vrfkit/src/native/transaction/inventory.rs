#![forbid(unsafe_code)]

//! Bounded directory snapshots. A table-shaped name alone does not make a
//! file safe to replace. Never recurse into a directory during cleanup.

use crate::command::{at, is_link};
use std::collections::BTreeMap;
#[cfg(any(windows, test))]
use std::ffi::OsStr;
use std::ffi::OsString;
use std::fmt;
use std::fs::{self, File, Metadata};
use std::io::{self, ErrorKind, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::SystemTime;
use vrf_export::{MANIFEST, manifest::check_prior, output_names};

pub(super) fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(ErrorKind::InvalidInput, message.into())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Identity {
    #[cfg(unix)]
    device_inode: (u64, u64),
    created: Option<SystemTime>,
}

impl Identity {
    fn new(metadata: &Metadata) -> Self {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Self {
            #[cfg(unix)]
            device_inode: (metadata.dev(), metadata.ino()),
            created: metadata.created().ok(),
        }
    }

    pub fn directory(path: &Path) -> io::Result<Self> {
        let meta = fs::symlink_metadata(path).map_err(|e| at(path, e))?;
        if !meta.is_dir() || is_link(&meta) {
            return Err(invalid(format!(
                "publish: {} is no longer a directory",
                path.display()
            )));
        }
        Ok(Self::new(&meta))
    }

    pub fn verify(self, path: &Path) -> io::Result<()> {
        if Self::directory(path)? != self {
            return Err(changed(path));
        }
        Ok(())
    }
}

pub(super) fn changed(path: &Path) -> io::Error {
    invalid(format!(
        "export destination {} changed during export",
        path.display()
    ))
}

pub(super) fn exists(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
        Err(e) => Err(at(path, e)),
    }
}

#[cfg(any(windows, test))]
pub(super) fn check_windows_name(name: &OsStr) -> io::Result<()> {
    // A verbatim Windows path and a Win32 path must address the same file.
    let text = name.to_string_lossy().to_ascii_lowercase();
    let base = text
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ');
    let numbered = base
        .strip_prefix("com")
        .or_else(|| base.strip_prefix("lpt"));
    if text.ends_with([' ', '.'])
        || text.chars().any(|c| c < ' ' || r#"<>:"|?*"#.contains(c))
        || matches!(base, "con" | "prn" | "nul" | "aux" | "conin$" | "conout$")
        || numbered
            .is_some_and(|n| n.chars().count() == 1 && "123456789\u{b9}\u{b2}\u{b3}".contains(n))
    {
        return Err(invalid("export destination has a reserved Windows name"));
    }
    Ok(())
}

/// Check each named component before creating missing parents and again at
/// the publication boundary. A dangling link is an entry, never free space.
pub(super) fn direct(path: &Path) -> io::Result<()> {
    let mut prefix = PathBuf::new();
    for part in path.components() {
        #[cfg(windows)]
        if let Component::Prefix(p) = part {
            use std::path::Prefix;
            if matches!(p.kind(), Prefix::DeviceNS(_) | Prefix::Verbatim(_)) {
                return Err(invalid("export destination uses a Windows device path"));
            }
        }
        prefix.push(part);
        let Component::Normal(_name) = part else {
            continue;
        };
        #[cfg(windows)]
        check_windows_name(_name)?;
        match fs::symlink_metadata(&prefix) {
            Ok(metadata) if is_link(&metadata) => {
                if let Ok(to) = fs::read_link(&prefix) {
                    if matches!(prefix.try_exists(), Ok(false)) {
                        return Err(io::Error::new(
                            ErrorKind::NotFound,
                            format!(
                                "export destination {} is a symbolic link to {}, which does not exist; \
                             create that directory or choose another --out",
                                prefix.display(),
                                to.display()
                            ),
                        ));
                    }
                }
                return Err(invalid(format!(
                    "export destination {} is a symbolic link or reparse point",
                    prefix.display()
                )));
            }
            Ok(_) => {}
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(at(&prefix, e)),
        }
    }
    Ok(())
}

fn regular(meta: &Metadata) -> bool {
    if is_link(meta) || !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.nlink() != 1 {
            return false;
        }
    }
    true
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Stamp {
    id: Identity,
    bytes: u64,
    modified: Option<SystemTime>,
}

impl Stamp {
    fn new(meta: &Metadata) -> Self {
        Self {
            id: Identity::new(meta),
            bytes: meta.len(),
            modified: meta.modified().ok(),
        }
    }
}

#[derive(Default, Debug, PartialEq, Eq)]
pub(super) struct Inventory {
    files: BTreeMap<&'static str, Stamp>,
    foreign: usize,
    sample: Vec<OsString>,
}

impl Inventory {
    pub fn read(dir: &Path) -> io::Result<Self> {
        Identity::directory(dir)?;
        let mut result = Self::default();
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let name = entry.file_name();
            if let Some(key) = output_names(true).find(|&key| name == key) {
                let meta = fs::symlink_metadata(entry.path())?;
                if regular(&meta) {
                    result.files.insert(key, Stamp::new(&meta));
                    continue;
                }
            }
            result.foreign += 1;
            let index = result.sample.partition_point(|earlier| earlier < &name);
            if index < 8 {
                result.sample.insert(index, name);
                result.sample.truncate(8);
            }
        }
        Ok(result)
    }

    pub fn contains(&self, name: &str) -> bool {
        self.files.contains_key(name)
    }

    pub fn check_foreign(&self, dir: &Path) -> io::Result<()> {
        if self.foreign != 0 {
            let pronoun = if self.foreign == 1 { "it" } else { "them" };
            return Err(invalid(format!(
                "export destination {} holds {self}; publishing replaces the whole directory \
                 and would delete {pronoun} -- choose a new or empty directory, or remove \
                 {pronoun} from this one",
                dir.display()
            )));
        }
        Ok(())
    }

    pub fn check_manifest(&self, dir: &Path) -> io::Result<()> {
        if !self.files.is_empty() {
            check_prior(&dir.join(MANIFEST)).map_err(|e| {
                invalid(format!(
                    "non-empty export destination {} needs a regular vrfkit manifest.json ({e}); \
                 choose a new or empty directory",
                    dir.display()
                ))
            })?;
        }
        Ok(())
    }

    // At this point the replay is still open for reading. On Windows its
    // alias cannot be opened denying read sharing. Keep the candidate files
    // open together to catch aliases between tables as well. All guards are
    // dropped before encoding starts. Unrelated readers of different files
    // need no exclusive access check.
    #[cfg(windows)]
    pub fn check_aliases(&self, dir: &Path, input: &Path) -> io::Result<()> {
        use std::os::windows::fs::OpenOptionsExt;
        let source = Stamp::new(&fs::metadata(input).map_err(|e| at(input, e))?);
        let mut guards = Vec::new();
        for (&name, stamp) in &self.files {
            let possible_alias = *stamp == source
                || self
                    .files
                    .iter()
                    .any(|(&other, id)| name != other && id == stamp);
            if possible_alias {
                let path = dir.join(name);
                let file = File::options()
                    .read(true)
                    .share_mode(0)
                    .open(&path)
                    .map_err(|e| at(&path, e))?;
                guards.push(file);
            }
        }
        Ok(())
    }

    pub fn check_complete(&self, snapshots: bool) -> io::Result<()> {
        if self.foreign != 0 {
            return Err(invalid(format!("staging holds {self}")));
        }
        for name in output_names(snapshots) {
            if !self.contains(name) {
                return Err(invalid(format!("staging is missing {name}")));
            }
        }
        if self.files.len() != output_names(snapshots).count() {
            return Err(invalid("staging holds unexpected checkpoint output"));
        }
        Ok(())
    }

    pub fn remove(&self, path: &Path) -> io::Result<()> {
        if self.foreign != 0 {
            return Err(io::Error::other(self.to_string()));
        }
        // No removal until the complete list has passed inspection. If a
        // new name appears later, remove_dir fails and preserves that entry.
        for (&name, stamp) in &self.files {
            let file = path.join(name);
            let meta = fs::symlink_metadata(&file)?;
            if !regular(&meta) || *stamp != Stamp::new(&meta) {
                return Err(changed(&file));
            }
            fs::remove_file(file)?;
        }
        fs::remove_dir(path)
    }

    pub fn recovery(&self, path: &Path) -> (String, &'static str) {
        if self.foreign != 0 {
            return (
                format!(", and {self}"),
                "move what you need out of it, then delete it once no export to that destination is running",
            );
        }
        if self.check_manifest(path).is_err() {
            return (
                ", with no recognised vrfkit manifest.json".into(),
                "check the contents before deleting it",
            );
        }
        (
            String::new(),
            "delete it once no export to that destination is running",
        )
    }
}

/// The sink can move to an encoder thread. Record ownership from the
/// exclusively opened handle, and require that every sink was dropped
/// before renaming or removing any staged file.
pub(in crate::native) struct Sink {
    file: File,
    bytes: u64,
    closed: Arc<OnceLock<Written>>,
}

struct Written {
    bytes: u64,
    // On Windows LastWriteTime may not be final until after CloseHandle.
    #[cfg(unix)]
    modified: Option<SystemTime>,
}

impl Written {
    fn matches(&self, stamp: &Stamp) -> bool {
        #[cfg(unix)]
        if self.modified != stamp.modified {
            return false;
        }
        self.bytes == stamp.bytes
    }
}

impl Write for Sink {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let written = self.file.write(data)?;
        self.bytes += written as u64;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()?;
        self.file.sync_all()
    }
}

impl Drop for Sink {
    fn drop(&mut self) {
        #[cfg(unix)]
        let Ok(metadata) = self.file.metadata() else {
            // Without an ownership record, neither publish nor remove it.
            return;
        };
        let _ = self.closed.set(Written {
            bytes: self.bytes,
            #[cfg(unix)]
            modified: metadata.modified().ok(),
        });
    }
}

struct Writer {
    id: Identity,
    closed: Arc<OnceLock<Written>>,
}

#[derive(Default)]
pub(super) struct Writers(BTreeMap<&'static str, Writer>);

impl Writers {
    pub fn create(&mut self, dir: &Path, name: &'static str) -> io::Result<Sink> {
        let file = File::create_new(dir.join(name))?;
        let meta = file.metadata()?;
        if !regular(&meta) || self.0.contains_key(name) {
            return Err(changed(&dir.join(name)));
        }
        let closed = Arc::new(OnceLock::new());
        self.0.insert(
            name,
            Writer {
                id: Identity::new(&meta),
                closed: Arc::clone(&closed),
            },
        );
        Ok(Sink {
            file,
            bytes: 0,
            closed,
        })
    }

    pub fn verify(&self, current: &Inventory, stage: &Path) -> io::Result<()> {
        if self.0.len() != current.files.len() {
            return Err(changed(stage));
        }
        for (&name, output) in &self.0 {
            if !current.files.get(name).is_some_and(|stamp| {
                output.id == stamp.id && output.closed.get().is_some_and(|w| w.matches(stamp))
            }) {
                return Err(changed(&stage.join(name)));
            }
        }
        Ok(())
    }
}

impl fmt::Display for Inventory {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        let noun = if self.foreign == 1 {
            "entry"
        } else {
            "entries"
        };
        write!(out, "{} {noun} an export does not write (", self.foreign)?;
        for (i, name) in self.sample.iter().enumerate() {
            if i > 0 {
                out.write_str(", ")?;
            }
            out.write_str(&name.to_string_lossy())?;
        }
        if self.foreign > self.sample.len() {
            write!(out, ", and {} more", self.foreign - self.sample.len())?;
        }
        out.write_str(")")
    }
}

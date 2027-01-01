#![forbid(unsafe_code)]

//! A diagnostic report may replace an existing report through a resolved
//! link. Validate the public name and the resolved file before decoding, and
//! revalidate the file before publication. Never truncate the destination.

use super::CommandError;
use crate::command::{Identity, at, is_link, parent};
use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

#[cfg(feature = "export")]
mod view;
#[cfg(feature = "export")]
pub(super) use view::ViewFile;

pub(super) struct ReportFile(PathBuf);

impl ReportFile {
    pub fn prepare(file: &str, output: &str) -> Result<Self, CommandError> {
        let input = resolve(Path::new(file))?;
        let path = Path::new(output);
        let target = match fs::canonicalize(path) {
            Ok(abs) => abs,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                if fs::symlink_metadata(path).is_ok_and(|m| is_link(&m)) {
                    return Err(CommandError::Usage(
                        "--json points to a symbolic link to nothing".into(),
                    ));
                }
                // file_name normalizes trailing separators and ".". Do
                // not create a regular file at a requested directory path.
                let name = path
                    .file_name()
                    .and_then(OsStr::to_str)
                    .filter(|name| output.ends_with(name))
                    .ok_or_else(|| {
                        CommandError::Usage("--json requires a file path, not a directory".into())
                    })?;
                resolve(parent(path))?.join(name)
            }
            Err(e) => return Err(at(path, e).into()),
        };
        if input == target {
            return Err(CommandError::Usage(
                "--json output must differ from the input replay".into(),
            ));
        }
        check_name(path)
            .and_then(|_| check_target(&target))
            .map_err(|e| at(path, e))?;
        Ok(Self(target))
    }

    pub fn write(self, document: &[u8]) -> Result<(), CommandError> {
        let path = &self.0;
        let (mut staged, mut file) = reserve(path, "diag")?;
        let result = file.write_all(document).and_then(|_| file.sync_all());
        drop(file);
        result
            .and_then(|_| check_target(path))
            .and_then(|_| staged.verify())
            .and_then(|_| fs::rename(&staged.path, path))
            .map_err(|e| at(path, e))?;
        staged.live = false;
        Ok(())
    }
}

fn resolve(path: &Path) -> io::Result<PathBuf> {
    fs::canonicalize(path).map_err(|e| at(path, e))
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(ErrorKind::InvalidInput, message)
}

fn replay_name(path: &Path) -> bool {
    let lower = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    let name = lower.trim_end_matches([' ', '.']);
    name.ends_with(".vrf") || name.ends_with(".replay")
}

fn check_name(path: &Path) -> io::Result<()> {
    if replay_name(path) {
        return Err(invalid("--json output must not be a replay path"));
    }
    #[cfg(windows)]
    if path
        .file_name()
        .is_some_and(crate::command::reserved_windows_name)
    {
        return Err(invalid("--json output has a reserved Windows name"));
    }
    Ok(())
}

fn check_target(path: &Path) -> io::Result<()> {
    check_name(path)?;
    let meta = match fs::symlink_metadata(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        other => other?,
    };
    if is_link(&meta) || !meta.is_file() {
        return Err(invalid("--json destination is not a regular file"));
    }
    if meta.len() >= 4 {
        let mut prefix = [0; 4];
        File::open(path)?.read_exact(&mut prefix)?;
        if u32::from_le_bytes(prefix) == vrf_container::FILE_MAGIC {
            return Err(invalid("--json destination contains a replay header"));
        }
    }
    Ok(())
}

struct Staged {
    path: PathBuf,
    id: Identity,
    live: bool,
}

impl Staged {
    fn verify(&self) -> io::Result<()> {
        let metadata = fs::symlink_metadata(&self.path)?;
        if !metadata.is_file() || is_link(&metadata) || Identity::new(&metadata) != self.id {
            return Err(invalid("temporary output changed before publication"));
        }
        Ok(())
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        if self.live && self.verify().is_ok() {
            let _ = fs::remove_file(&self.path);
        }
    }
}

fn reserve(target: &Path, stem: &str) -> io::Result<(Staged, File)> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    for n in 0..64 {
        let name = format!(".vrfkit-{stem}-{}-{n}.tmp", std::process::id());
        if target
            .file_name()
            .is_some_and(|f| f.eq_ignore_ascii_case(OsStr::new(&name)))
        {
            continue;
        }
        let path = target.with_file_name(name);
        match options.open(&path) {
            Ok(file) => {
                let id = Identity::new(&file.metadata()?);
                return Ok((
                    Staged {
                        path,
                        id,
                        live: true,
                    },
                    file,
                ));
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(at(target, e)),
        }
    }
    Err(io::Error::new(
        ErrorKind::AlreadyExists,
        "could not reserve a temporary diagnostic output file",
    ))
}

#[cfg(test)]
#[test]
fn a_missing_diagnostic_directory_is_not_a_file_name() {
    let dir = vrf_testkit::TestDir::temp();
    let source = dir.join("input");
    fs::write(&source, b"synthetic").unwrap();
    for suffix in ["/", "/.", "/./"] {
        let file = dir.join("absent");
        let path = format!("{}{suffix}", file.display());
        assert!(ReportFile::prepare(source.to_str().unwrap(), &path).is_err());
        assert!(!file.exists());
    }
}

#[cfg(all(windows, test))]
#[test]
fn windows_diagnostics_refuse_ambiguous_names_before_publication() {
    let dir = vrf_testkit::TestDir::temp();
    let source = dir.join("input");
    fs::write(&source, b"synthetic").unwrap();
    for name in ["report.", "report ", "aux.txt", "report:stream"] {
        let output = dir.join(name);
        assert!(ReportFile::prepare(source.to_str().unwrap(), output.to_str().unwrap()).is_err());
    }
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
}

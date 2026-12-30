#![forbid(unsafe_code)]

//! A diagnostic report may replace an existing report through a resolved
//! link. Validate the public name and the resolved file before decoding, and
//! revalidate the file before publication. Never truncate the destination.

use super::CommandError;
use crate::command::{at, is_link, parent};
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
                let name = path.file_name().ok_or_else(|| {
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

fn check_name(path: &Path) -> io::Result<()> {
    let lower = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    let name = lower.trim_end_matches([' ', '.']);
    if name.ends_with(".vrf") || name.ends_with(".replay") {
        return Err(invalid("--json output must not be a replay path"));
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
    live: bool,
}

impl Drop for Staged {
    fn drop(&mut self) {
        if self.live {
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
            Ok(file) => return Ok((Staged { path, live: true }, file)),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(at(target, e)),
        }
    }
    Err(io::Error::new(
        ErrorKind::AlreadyExists,
        "could not reserve a temporary diagnostic output file",
    ))
}

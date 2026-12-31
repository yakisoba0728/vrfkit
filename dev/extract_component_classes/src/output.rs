#![forbid(unsafe_code)]

//! Output stays outside the input tree. Replacing a directory entry must not
//! truncate another link to an installed game file.

use crate::Result;
use std::fs::{self, File, Permissions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

fn contains(parent: &Path, root: &Path) -> io::Result<bool> {
    if parent.starts_with(root) {
        return Ok(true);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let identity = |path: &Path| fs::metadata(path).map(|m| (m.dev(), m.ino()));
        let id = identity(root)?;
        for ancestor in parent.ancestors() {
            if identity(ancestor)? == id {
                return Ok(true);
            }
        }
    }
    #[cfg(windows)]
    {
        let target = root.to_string_lossy().to_lowercase();
        if parent
            .ancestors()
            .any(|p| p.to_string_lossy().to_lowercase() == target)
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn regular(path: &Path) -> io::Result<Option<Permissions>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => Ok(Some(metadata.permissions())),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a regular file",
        )),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

pub fn destination(paks: &Path, path: &Path) -> Result<PathBuf> {
    let name = path
        .file_name()
        .filter(|name| {
            path.as_os_str()
                .as_encoded_bytes()
                .ends_with(name.as_encoded_bytes())
        })
        .ok_or("--out must name a regular file")?;
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let parent = dir
        .canonicalize()
        .map_err(|e| format!("--out {}: {e}", dir.display()))?;
    let root = paks
        .canonicalize()
        .map_err(|e| format!("{}: {e}", paks.display()))?;
    if contains(&parent, &root).map_err(|e| format!("checking --out: {e}"))? {
        return Err(format!("--out {} must be outside PAKS_DIR", path.display()));
    }
    let target = parent.join(name);
    regular(&target).map_err(|e| format!("--out {}: {e}", path.display()))?;
    Ok(target)
}

struct Pending(Option<PathBuf>);

impl Drop for Pending {
    fn drop(&mut self) {
        if let Some(path) = &self.0 {
            let _ = fs::remove_file(path);
        }
    }
}

fn reserve(path: &Path) -> io::Result<(Pending, File)> {
    for trial in 0..64 {
        let sibling = path.with_file_name(format!(
            ".vrfkit-classes-{}-{trial}.tmp",
            std::process::id()
        ));
        if sibling.as_os_str().eq_ignore_ascii_case(path.as_os_str()) {
            continue;
        }
        match File::create_new(&sibling) {
            Ok(file) => return Ok((Pending(Some(sibling)), file)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "cannot reserve a temporary output",
    ))
}

pub(crate) fn replace(
    path: &Path,
    write: impl FnOnce(&mut File) -> io::Result<()>,
) -> io::Result<()> {
    let _prior = regular(path)?;
    let (mut temp, mut file) = reserve(path)?;
    #[cfg(unix)]
    if let Some(mode) = _prior {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(Permissions::from_mode(mode.mode() & 0o777))?;
    }
    write(&mut file)?;
    file.sync_all()?;
    drop(file);
    regular(path)?;
    fs::rename(temp.0.as_ref().expect("reserved sibling"), path)?;
    temp.0 = None;
    Ok(())
}

pub fn publish(paks: &Path, out: Option<&Path>, data: &str) -> Result<()> {
    if let Some(out) = out {
        let checked = destination(paks, out)?;
        replace(&checked, |f| f.write_all(data.as_bytes()))
            .map_err(|e| format!("--out {}: {e}", checked.display()))
    } else {
        let mut stdout = io::stdout().lock();
        stdout
            .write_all(data.as_bytes())
            .and_then(|()| stdout.flush())
            .map_err(|e| format!("stdout: {e}"))
    }
}

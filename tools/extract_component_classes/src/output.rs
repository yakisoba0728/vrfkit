//! Keep generated listings separate from the installed game files.

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

/// Resolve existing parents, including aliases and "..", before any scan.
/// Keep the last component visible so a link is never treated as a report.
pub(super) fn destination(paks: &Path, path: &Path) -> Result<PathBuf, String> {
    // Path::file_name strips trailing separators and "/.". Joining the
    // resulting name to the parent would replace a different target.
    let name = path
        .file_name()
        .filter(|name| {
            path.as_os_str()
                .as_encoded_bytes()
                .ends_with(name.as_encoded_bytes())
        })
        .ok_or("--out must name a regular file")?;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let parent =
        fs::canonicalize(parent).map_err(|e| format!("--out {}: {e}", parent.display()))?;
    let paks = fs::canonicalize(paks).map_err(|e| format!("{}: {e}", paks.display()))?;
    if inside(&parent, &paks).map_err(|e| format!("checking --out: {e}"))? {
        return Err(format!("--out {} must be outside PAKS_DIR", path.display()));
    }
    let target = parent.join(name);
    permissions(&target).map_err(|e| format!("--out {}: {e}", path.display()))?;
    Ok(target)
}

fn inside(parent: &Path, paks: &Path) -> io::Result<bool> {
    if parent.starts_with(paks) {
        return Ok(true);
    }
    // On a case-insensitive volume canonical paths can retain different
    // spellings. Unix inode identity also covers alternate mount points.
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let root = fs::metadata(paks)?;
        for dir in parent.ancestors() {
            let info = fs::metadata(dir)?;
            if (info.dev(), info.ino()) == (root.dev(), root.ino()) {
                return Ok(true);
            }
        }
    }
    #[cfg(windows)]
    {
        let root = paks.to_string_lossy().to_lowercase();
        if parent
            .ancestors()
            .any(|dir| dir.to_string_lossy().to_lowercase() == root)
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn permissions(path: &Path) -> io::Result<Option<fs::Permissions>> {
    match fs::symlink_metadata(path) {
        Ok(info) if info.is_file() => Ok(Some(info.permissions())),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a regular file",
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Write only to a newly reserved sibling. In particular, replacing an
/// external hard link changes the output name without writing to the game.
pub(super) fn replace(
    path: &Path,
    write: impl FnOnce(&mut File) -> io::Result<()>,
) -> io::Result<()> {
    let _prior = permissions(path)?;
    for attempt in 0..64 {
        let temp = path.with_file_name(format!(
            ".vrfkit-classes-{}-{attempt}.tmp",
            std::process::id()
        ));
        if temp.as_os_str().eq_ignore_ascii_case(path.as_os_str()) {
            continue;
        }
        let mut file = match File::create_new(&temp) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        };
        let result = (|| {
            #[cfg(unix)]
            if let Some(mode) = _prior {
                use std::os::unix::fs::PermissionsExt;
                file.set_permissions(fs::Permissions::from_mode(mode.mode() & 0o777))?;
            }
            write(&mut file)?;
            file.sync_all()
        })();
        drop(file);
        let result = result.and_then(|()| {
            permissions(path)?;
            fs::rename(&temp, path)
        });
        if result.is_err() {
            let _ = fs::remove_file(&temp);
        }
        return result;
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "cannot reserve a temporary output",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn a_directory_spelling_never_replaces_the_file_before_it() {
        let root = vrf_testkit::TestDir::temp();
        let paks = root.join("Paks");
        fs::create_dir(&paks).unwrap();
        let out = root.join("report");
        fs::write(&out, b"prior").unwrap();
        for path in [out.join(""), out.join(".")] {
            assert!(destination(&paks, &path).is_err(), "{path:?}");
        }
        assert_eq!(fs::read(&out).unwrap(), b"prior");
    }

    #[test]
    fn a_failed_write_leaves_the_previous_listing_and_other_siblings_untouched() {
        let root = vrf_testkit::TestDir::temp();
        let out = root.join("out.tsv");
        let other = root.join(format!(".vrfkit-classes-{}-0.tmp", std::process::id()));
        fs::write(&out, b"prior").unwrap();
        fs::write(&other, b"unrelated").unwrap();
        let result = replace(&out, |file| {
            file.write_all(b"incomplete")?;
            Err(io::Error::other("write failed"))
        });
        assert_eq!(result.unwrap_err().to_string(), "write failed");
        assert_eq!(fs::read(out).unwrap(), b"prior");
        assert_eq!(fs::read(other).unwrap(), b"unrelated");
        assert_eq!(fs::read_dir(&root).unwrap().count(), 2);
    }

    #[cfg(unix)]
    #[test]
    fn a_private_report_keeps_its_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let root = vrf_testkit::TestDir::temp();
        let out = root.join("out.tsv");
        fs::write(&out, b"prior").unwrap();
        fs::set_permissions(&out, fs::Permissions::from_mode(0o600)).unwrap();
        replace(&out, |file| file.write_all(b"new")).unwrap();
        assert_eq!(
            fs::metadata(&out).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(fs::read(out).unwrap(), b"new");
    }

    #[test]
    fn a_late_directory_blocks_the_rename_and_the_stage_is_removed() {
        let root = vrf_testkit::TestDir::temp();
        let out = root.join("out.tsv");
        let result = replace(&out, |file| {
            file.write_all(b"complete")?;
            fs::create_dir(&out)
        });
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::InvalidInput);
        assert!(out.is_dir());
        assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
    }
}

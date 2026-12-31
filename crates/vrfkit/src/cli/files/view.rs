#![forbid(unsafe_code)]

//! Stage view documents next to the destination. Validate twice, close
//! before publication and avoid replacing a competing writer without force.

use super::{
    CommandError, ErrorKind, File, Path, PathBuf, Read, Write, check_name, fs, io, is_link, parent,
    reserve,
};
use CommandError::Redacted;

const ACCESS: CommandError = Redacted("cannot access --out destination");
const PRESENT: CommandError =
    Redacted("--out already exists, use --force to replace a regular file");
const INVALID: CommandError =
    Redacted("--out must name a regular file, symbolic links are refused");
const REPLAY: CommandError = Redacted("--out must not overwrite a replay");
const PUBLISH: CommandError = Redacted("cannot publish --out file");

#[cfg(windows)]
fn reserved(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    let base = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ');
    let port = base
        .strip_prefix("com")
        .or_else(|| base.strip_prefix("lpt"));
    name.ends_with([' ', '.'])
        || name.chars().any(|c| c < ' ' || r#"<>:"|?*"#.contains(c))
        || matches!(base, "con" | "prn" | "aux" | "nul" | "conin$" | "conout$")
        || port.is_some_and(|s| s.chars().count() == 1 && "123456789\u{b9}\u{b2}\u{b3}".contains(s))
}

pub(in crate::cli) struct ViewFile {
    path: PathBuf,
    force: bool,
}

impl ViewFile {
    pub fn prepare(input: &str, output: &str, force: bool) -> Result<Self, CommandError> {
        let path = Path::new(output);
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|name| output.ends_with(name))
            .ok_or(INVALID)?;
        check_name(path).map_err(|_| REPLAY)?;
        #[cfg(windows)]
        if reserved(name) {
            return Err(INVALID);
        }
        let path = fs::canonicalize(parent(path))
            .map_err(|_| ACCESS)?
            .join(name);
        let source = fs::canonicalize(input).map_err(|e| CommandError::Io(e).redacted())?;
        if path == source {
            return Err(REPLAY);
        }
        let file = Self { path, force };
        file.validate()?;
        Ok(file)
    }

    fn validate(&self) -> Result<(), CommandError> {
        let meta = match fs::symlink_metadata(&self.path) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
            Err(_) => return Err(ACCESS),
            Ok(meta) => meta,
        };
        if !meta.is_file() || is_link(&meta) {
            return Err(INVALID);
        }
        if !self.force {
            return Err(PRESENT);
        }
        if meta.len() >= 4 {
            let mut magic = [0; 4];
            File::open(&self.path)
                .and_then(|mut f| f.read_exact(&mut magic))
                .map_err(|_| ACCESS)?;
            if u32::from_le_bytes(magic) == vrf_container::FILE_MAGIC {
                return Err(REPLAY);
            }
        }
        Ok(())
    }

    pub fn publish(
        self,
        write: impl FnOnce(&mut dyn Write) -> io::Result<()>,
    ) -> Result<(), CommandError> {
        let (mut staged, mut file) = reserve(&self.path, "view").map_err(|_| ACCESS)?;
        let result = write(&mut file).and_then(|()| file.sync_all());
        drop(file);
        result.map_err(|_| Redacted("cannot write --out file"))?;
        self.validate()?;
        staged.verify().map_err(|_| PUBLISH)?;
        if self.force {
            fs::rename(&staged.path, self.path).map_err(|_| PUBLISH)?;
            staged.live = false;
        } else {
            fs::hard_link(&staged.path, self.path).map_err(|e| match e.kind() {
                ErrorKind::AlreadyExists => PRESENT,
                _ => PUBLISH,
            })?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use vrf_testkit::TestDir;

    #[test]
    fn failed_write_discards_only_the_staging_file() {
        let dir = TestDir::temp();
        let path = dir.join("destination");
        fs::write(&path, b"original").unwrap();
        let target = ViewFile {
            path: path.clone(),
            force: true,
        };
        let error = target
            .publish(|writer| {
                writer.write_all(b"partial")?;
                Err(ErrorKind::WriteZero.into())
            })
            .unwrap_err();
        assert_eq!(error.terminal_message(), "cannot write --out file");
        assert_eq!(fs::read(&path).unwrap(), b"original");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
    }

    #[test]
    fn publication_rechecks_a_file_created_while_writing() {
        let dir = TestDir::temp();
        let path = dir.join("destination");
        let header = vrf_container::FILE_MAGIC.to_le_bytes();
        for (force, bytes, expected) in [
            (false, b"other".as_slice(), PRESENT),
            (true, header.as_slice(), REPLAY),
        ] {
            let target = ViewFile {
                path: path.clone(),
                force,
            };
            target.validate().unwrap();
            let error = target
                .publish(|writer| {
                    writer.write_all(b"finished")?;
                    fs::write(&path, bytes)
                })
                .unwrap_err();
            assert_eq!(error.terminal_message(), expected.terminal_message());
            assert_eq!(fs::read(&path).unwrap(), bytes);
            assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
            fs::remove_file(&path).unwrap();
        }
    }

    #[cfg(unix)]
    #[test]
    fn replacing_a_temporary_file_does_not_publish_or_remove_the_replacement() {
        for force in [false, true] {
            let dir = TestDir::temp();
            let path = dir.join("destination");
            let temp = dir.join(format!(".vrfkit-view-{}-0.tmp", std::process::id()));
            let target = ViewFile {
                path: path.clone(),
                force,
            };
            let result = target.publish(|writer| {
                writer.write_all(b"completed")?;
                fs::rename(&temp, dir.join("moved"))?;
                fs::write(&temp, b"unrelated")
            });
            assert!(result.is_err());
            assert!(!path.exists());
            assert_eq!(fs::read(temp).unwrap(), b"unrelated");
            assert_eq!(fs::read(dir.join("moved")).unwrap(), b"completed");
        }
    }
}

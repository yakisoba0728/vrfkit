#![forbid(unsafe_code)]

use crate::{ContainerError, Fault, ReplayFile};
use std::borrow::Cow;
use std::io;
use std::path::{Path, PathBuf};

/// Check a staged file or directory against the entry originally created.
/// The portable metadata API does not expose Windows file indexes on MSRV.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Identity {
    #[cfg(unix)]
    device_inode: (u64, u64),
    created: Option<std::time::SystemTime>,
}

impl Identity {
    pub(crate) fn new(metadata: &std::fs::Metadata) -> Self {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Self {
            #[cfg(unix)]
            device_inode: (metadata.dev(), metadata.ino()),
            created: metadata.created().ok(),
        }
    }
}

/// Command failure. A validation verdict, including a failed verdict, is a
/// successful command dispatch. Redacted commands discard private causes.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum CommandError {
    #[error("{0}")]
    Usage(String),
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
    #[error(transparent)]
    Replay(#[from] Fault),
    #[cfg(feature = "export")]
    #[error("export error: {0}")]
    Export(#[from] vrf_export::ExportError),
    #[error("{0}")]
    Redacted(&'static str),
}

impl CommandError {
    // Process stdout has no file path. Keep system diagnostics, but never
    // expose arbitrary text from a caller-supplied writer.
    #[cfg(feature = "export")]
    pub(crate) fn stdout(error: io::Error) -> Self {
        let kind = error.kind();
        Self::Io(match error.raw_os_error() {
            Some(code) => io::Error::from_raw_os_error(code),
            None if kind == io::ErrorKind::BrokenPipe => io::Error::new(kind, "Broken pipe"),
            None => kind.into(),
        })
    }

    /// Preserve trusted multiline usage text. All other dynamic content is
    /// escaped for a single terminal line, including direction controls.
    pub fn terminal_message(&self) -> Cow<'_, str> {
        if let Self::Usage(text) = self {
            Cow::Borrowed(text)
        } else {
            Cow::Owned(safe(&self.to_string()).into_owned())
        }
    }

    pub(crate) fn redacted(self) -> Self {
        let unavailable = |kind| Self::Io(io::Error::new(kind, "replay or output unavailable"));
        let message = match self {
            Self::Io(e) => return unavailable(e.kind()),
            Self::Replay(Fault::Io(e)) => return unavailable(e.kind()),
            Self::Replay(Fault::Container(e)) => match e.downcast_ref::<ContainerError>() {
                Some(ContainerError::OodleDecompression(_)) => {
                    "Oodle decompression error: invalid compressed replay data"
                }
                _ => "invalid replay container",
            },
            Self::Replay(Fault::Frame(_)) => "invalid replay frame",
            Self::Replay(Fault::UnsupportedBranch(_)) => "unsupported replay build",
            Self::Replay(Fault::Checkpoint { error, .. }) => match *error {
                Fault::Schema(_) => "invalid checkpoint schema",
                _ => "invalid replay checkpoint",
            },
            Self::Usage(_) => "invalid command options",
            Self::Redacted(message) => message,
            _ => "replay processing failed",
        };
        Self::Redacted(message)
    }
}

#[derive(Debug, thiserror::Error)]
#[error("{}: {source}", path.display())]
struct AtPath {
    path: PathBuf,
    source: io::Error,
}

pub(crate) fn at(path: &Path, source: io::Error) -> io::Error {
    io::Error::new(
        source.kind(),
        AtPath {
            path: path.to_owned(),
            source,
        },
    )
}

pub(crate) fn open(path: &Path) -> Result<ReplayFile, CommandError> {
    ReplayFile::open(path).map_err(|error| match error {
        Fault::Io(e) => {
            let cause = if e.kind() == io::ErrorKind::IsADirectory {
                io::Error::new(e.kind(), "is a directory, not a replay file")
            } else {
                io::Error::new(e.kind(), e)
            };
            at(path, cause).into()
        }
        other => other.into(),
    })
}

pub(crate) fn parent(path: &Path) -> &Path {
    match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    }
}

pub(crate) fn is_link(metadata: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    metadata.is_symlink()
}

// A single output component must denote the same entry before and after
// joining it to a canonical (verbatim) Windows path.
#[cfg(any(windows, test))]
pub(crate) fn reserved_windows_name(name: &std::ffi::OsStr) -> bool {
    let text = name.to_string_lossy().to_ascii_lowercase();
    let base = text
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end_matches(' ');
    let port = base
        .strip_prefix("com")
        .or_else(|| base.strip_prefix("lpt"));
    text.ends_with([' ', '.'])
        || text.chars().any(|c| c < ' ' || r#"<>:"/\|?*"#.contains(c))
        || matches!(base, "con" | "prn" | "nul" | "aux" | "conin$" | "conout$")
        || port.is_some_and(|n| n.chars().count() == 1 && "123456789\u{b9}\u{b2}\u{b3}".contains(n))
}

#[test]
fn windows_output_names_exclude_devices_streams_and_normalized_aliases() {
    for bad in [
        "trailing.",
        "space ",
        "data:extra",
        "C:tables",
        "nested/name",
        "nested\\name",
        "CoN.txt",
        "nul",
        "LPT1",
        "com\u{b2}",
        "COM1 .txt",
        "LPT\u{b3}.log",
        "CONIN$",
        "aux",
        "conout$",
        "prn",
        "wild*",
    ] {
        assert!(reserved_windows_name(bad.as_ref()), "{bad}");
    }
    for allowed in ["output", ".data", "com10", "printer", "console"] {
        assert!(!reserved_windows_name(allowed.as_ref()), "{allowed}");
    }
}

pub(crate) fn safe(text: &str) -> Cow<'_, str> {
    fn escape(c: char) -> bool {
        c.is_control()
            || matches!(c,
            '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    }
    let Some(first) = text.find(escape) else {
        return Cow::Borrowed(text);
    };
    let mut line = text[..first].to_owned();
    for ch in text[first..].chars() {
        if escape(ch) {
            line.extend(ch.escape_debug());
        } else {
            line.push(ch);
        }
    }
    Cow::Owned(line)
}

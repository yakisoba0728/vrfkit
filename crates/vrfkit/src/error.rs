//! Unified error type for the CLI.

use std::fmt;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

use thiserror::Error;
use vrf_net::pipeline::ReplicationReader;

/// Every failure the CLI and [`crate::ReplayReader`] report. Library users
/// see it as `vrfkit::ReplayError`; new causes are added as variants.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum CliError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("container error: {0}")]
    Container(#[from] vrf_container::ContainerError),

    #[error("frame error: {0}")]
    Frame(#[from] vrf_frame::FrameError),

    /// An explicit random-access read requested a missing ordinal.
    #[error("checkpoint #{index} outside the {count} indexed snapshots")]
    CheckpointIndex { index: u32, count: usize },

    /// The caller's checkpoint index budget would have been exceeded.
    #[error("checkpoint index exceeds the {limit}-entry limit")]
    CheckpointIndexLimit { limit: usize },

    #[error("checkpoint {checkpoint}: {error}")]
    CheckpointSchema {
        checkpoint: String,
        #[source]
        error: vrf_schema::SchemaError,
    },

    /// A container or frame failure inside one checkpoint snapshot, kept
    /// apart from the same failure in the main stream. `checkpoint_id` is
    /// absent when the chunk failed before its id was read.
    #[error(
        "checkpoint {}: {error}",
        checkpoint_label(*checkpoint_index, checkpoint_id.as_deref())
    )]
    Checkpoint {
        checkpoint_index: u32,
        checkpoint_id: Option<String>,
        #[source]
        error: Box<CliError>,
    },

    /// The replay's branch has no registered payload transform; reported
    /// before any record, never decoded with a guessed transform.
    #[error("unsupported branch: {message}")]
    UnsupportedBranch { branch: String, message: String },

    #[error("gameplay evidence error: {0}")]
    Gameplay(#[from] crate::gameplay::MatchError),

    #[cfg(feature = "export")]
    #[error("vrfview error: {0}")]
    Viewer(#[from] crate::vrfview::Error),

    #[error("export error: {0}")]
    Export(#[from] vrf_export::ExportError),

    #[error("{0}")]
    Usage(String),

    /// Fixed CLI diagnostic without the input name or replay-derived text.
    #[error("{0}")]
    Redacted(&'static str),
}

/// The wire id, or the zero-based chunk index when the id never parsed.
fn checkpoint_label(index: u32, id: Option<&str>) -> String {
    id.map_or_else(|| format!("#{index}"), str::to_owned)
}

impl CliError {
    pub(crate) fn from_read<E>(error: crate::ReadError<E>) -> Self
    where
        E: Into<Self> + std::error::Error + Send + Sync + 'static,
    {
        match error {
            crate::ReadError::Replay(e) => e,
            crate::ReadError::Consumer(e) => e.into(),
            crate::ReadError::InputLimit { .. } => io::Error::other(error).into(),
        }
    }

    pub(crate) fn redacted(self) -> Self {
        let category = match self {
            Self::Io(e) => {
                return Self::Io(io::Error::new(e.kind(), "replay or output unavailable"));
            }
            Self::Container(vrf_container::ContainerError::OodleDecompression(_)) => {
                "Oodle decompression error: invalid compressed replay data"
            }
            Self::Container(_) => "invalid replay container",
            Self::Frame(_) => "invalid replay frame",
            Self::UnsupportedBranch { .. } => "unsupported replay build",
            Self::Gameplay(_) => "gameplay evidence error",
            #[cfg(feature = "export")]
            Self::Viewer(crate::vrfview::Error::Roster) => {
                "no players with verified roster identities"
            }
            #[cfg(feature = "export")]
            Self::Viewer(crate::vrfview::Error::Movement) => {
                "no movement with verified player identities"
            }
            #[cfg(feature = "export")]
            Self::Viewer(_) => "viewer evidence error",
            _ => "replay processing failed",
        };
        Self::Redacted(category)
    }

    /// Attach a snapshot's identity to a container or frame failure raised
    /// inside it. Other errors (consumer stops, export writes, schema errors
    /// that already name the checkpoint) pass through unchanged.
    pub(crate) fn in_checkpoint(
        self,
        checkpoint_index: u32,
        checkpoint_id: Option<impl Into<String>>,
    ) -> Self {
        match self {
            Self::Container(_) | Self::Frame(_) => Self::Checkpoint {
                checkpoint_index,
                checkpoint_id: checkpoint_id.map(Into::into),
                error: Box::new(self),
            },
            other => other,
        }
    }
}

/// `error`, prefixed with the path it happened on. The kind is kept, and the
/// original error stays reachable through `Error::source`.
pub(crate) fn io_at(path: &Path, error: io::Error) -> io::Error {
    io::Error::new(
        error.kind(),
        PathError {
            path: path.to_path_buf(),
            source: error,
        },
    )
}

/// Open a replay and return its length, naming the path on failure. A directory is
/// refused by name: Windows reports it only as "access denied", and elsewhere
/// the open succeeds and the first read fails.
pub(crate) fn open_input(path: &Path) -> io::Result<(File, u64)> {
    let is_directory = || {
        io::Error::new(
            io::ErrorKind::IsADirectory,
            format!("{}: is a directory, not a replay file", path.display()),
        )
    };
    match File::open(path) {
        Ok(file) => match file.metadata() {
            Ok(metadata) if metadata.is_dir() => Err(is_directory()),
            Ok(metadata) => Ok((file, metadata.len())),
            Err(error) => Err(io_at(path, error)),
        },
        Err(_) if path.is_dir() => Err(is_directory()),
        Err(error) => Err(io_at(path, error)),
    }
}

#[derive(Debug)]
struct PathError {
    path: PathBuf,
    source: io::Error,
}

impl fmt::Display for PathError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.path.display(), self.source)
    }
}

impl std::error::Error for PathError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}

/// A replication reader for `branch`, or the error every subcommand reports
/// for a branch it cannot read. A helper, not a `From` conversion, so no
/// other vrf-net error is ever labelled a branch error.
pub fn replication_reader(branch: &str) -> Result<ReplicationReader, CliError> {
    ReplicationReader::new(branch).map_err(|e| CliError::UnsupportedBranch {
        branch: branch.to_owned(),
        message: e.to_string(),
    })
}

#![forbid(unsafe_code)]

//! Stream accounting for histories with shared admission and ownership rules.

pub(crate) mod capture;
pub(crate) mod character;
pub(crate) mod saved;
pub(crate) mod world;

use vrf_engine::{CheckpointMode, ReplaySummary};

/// Standalone histories require every snapshot. A timeline requests a
/// main-only walk and must never admit a second set of packet coordinates.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Coverage {
    #[default]
    WithSnapshots,
    MainOnly,
}

impl Coverage {
    fn mode(self) -> CheckpointMode {
        match self {
            Self::WithSnapshots => CheckpointMode::Include,
            Self::MainOnly => CheckpointMode::Skip,
        }
    }

    fn complete(self, replay: &ReplaySummary) -> bool {
        match self {
            Self::WithSnapshots => replay.skipped_checkpoint_chunks == 0,
            Self::MainOnly => replay.checkpoints == Default::default(),
        }
    }
}

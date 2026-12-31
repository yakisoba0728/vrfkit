#![forbid(unsafe_code)]

//! Project the replay's main stream into a redacted vrfview v1 document.
//!
//! The [Bundle] contains local player numbers, public labels and observations.
//! The paired [vrf_engine::ReplaySummary] retains private metadata and schema evidence.
//! Only send the bundle to a viewer.
//!
//! ```
//! #![forbid(unsafe_code)]
//! use vrf_view::{Options, SampleRate};
//! # let bytes = vrf_testkit::movement::viewer_replay(vrf_testkit::Build::V1210);
//! let options = Options::default().with_sample_rate(SampleRate::try_from(12)?);
//! let decoded = options.read(&bytes)?;
//! let mut json = Vec::new();
//! decoded.value.write_json(&mut json)?;
//! assert!(json.ends_with(b"}"));
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```

mod actors;
#[cfg(feature = "browser")]
pub mod browser;
mod combat;
mod equipment;
mod model;
mod motion;
mod objective;
mod projection;
mod provenance;
mod timeline;
mod vitals;

use std::collections::BTreeMap;
use vrf_engine::{Decoded, ReadError, ReadOptions, ReplayReader, Routes};
use vrf_game::{MatchError, abilities, blinds, economy, firing, lives, scores, ultimates};

pub use model::Bundle;
pub use projection::Builder;

type Counters = BTreeMap<&'static str, u64>;

fn add(counts: &mut Counters, name: &'static str, n: u64) {
    *counts.entry(name).or_default() += n;
}

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ViewError {
    #[error("sample rate must be in 0..=1000")]
    Rate,
    #[error("no players with verified roster identities")]
    Roster,
    #[error("no finite movement for unambiguous player bodies")]
    Movement,
    #[error("ambiguous or reversed round boundaries")]
    Rounds,
    #[error("movement timestamps arrived out of order")]
    Order,
    #[error("movement storage budget exhausted")]
    Capacity,
    #[error(transparent)]
    Match(#[from] MatchError),
    #[error(transparent)]
    Credits(#[from] economy::Error),
    #[error(transparent)]
    Scores(#[from] scores::Error),
    #[error(transparent)]
    Ultimates(#[from] ultimates::Error),
    #[error(transparent)]
    Abilities(#[from] abilities::Error),
    #[error(transparent)]
    Blinds(#[from] blinds::Error),
    #[error(transparent)]
    Firing(#[from] firing::Error),
    #[error(transparent)]
    Lives(#[from] lives::Error),
}

/// Error from a projection, distinct from a replay reader failure.
pub type Error = ViewError;

/// Zero keeps the last valid correction at every distinct millisecond.
/// Other values retain the first sample per bin, the last sample and both
/// neighbors of discontinuities and life or round transitions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SampleRate(u16);

impl SampleRate {
    pub const ALL: Self = Self(0);

    pub const fn hz(self) -> u16 {
        self.0
    }
}

impl Default for SampleRate {
    fn default() -> Self {
        Self(12)
    }
}

impl TryFrom<u16> for SampleRate {
    type Error = ViewError;

    fn try_from(hz: u16) -> Result<Self, Self::Error> {
        match hz {
            0..=1000 => Ok(Self(hz)),
            _ => Err(ViewError::Rate),
        }
    }
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
#[must_use]
pub struct Options {
    rate: SampleRate,
}

impl Options {
    pub const fn with_sample_rate(self, rate: SampleRate) -> Self {
        Self { rate }
    }

    pub fn with_sample_hz(self, hz: u16) -> Result<Self, ViewError> {
        Ok(self.with_sample_rate(hz.try_into()?))
    }

    pub const fn sample_rate(self) -> SampleRate {
        self.rate
    }

    pub const fn sample_hz(self) -> u16 {
        self.rate.hz()
    }

    /// Select movement rows and exactly the companions needed by this view.
    pub fn requirements(self) -> ReadOptions {
        ReadOptions::default().with_routes(Routes::VIEW)
    }

    pub fn read(self, bytes: &[u8]) -> Result<Decoded<Bundle>, ReadError<ViewError>> {
        read(bytes, self)
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn read_path(
        self,
        path: impl AsRef<std::path::Path>,
    ) -> Result<Decoded<Bundle>, ReadError<ViewError>> {
        read_path(path, self)
    }
}

/// Decode one in-memory replay without any intermediate files.
pub fn read(bytes: &[u8], options: Options) -> Result<Decoded<Bundle>, ReadError<ViewError>> {
    ReplayReader::new(options.requirements()).project(bytes, Builder::new(options))
}

/// Project a stable native file. With the native engine enabled the reader
/// prefetches ReplayData. Standalone builds can use the serial seek reader.
#[cfg(not(target_arch = "wasm32"))]
pub fn read_path(
    path: impl AsRef<std::path::Path>,
    options: Options,
) -> Result<Decoded<Bundle>, ReadError<ViewError>> {
    read_file(path.as_ref(), options)
}

// Share one native reader across Path, PathBuf and string entry points.
#[cfg(not(target_arch = "wasm32"))]
#[inline(never)]
fn read_file(
    path: &std::path::Path,
    options: Options,
) -> Result<Decoded<Bundle>, ReadError<ViewError>> {
    // The inherent method takes precedence when vrf-engine/native is active.
    #[allow(dead_code, reason = "standalone vrf-view without the native engine")]
    trait FileProjection {
        fn project_path(
            &self,
            path: impl AsRef<std::path::Path>,
            sink: Builder,
        ) -> Result<Decoded<Bundle>, ReadError<ViewError>>;
    }

    impl FileProjection for ReplayReader {
        fn project_path(
            &self,
            path: impl AsRef<std::path::Path>,
            sink: Builder,
        ) -> Result<Decoded<Bundle>, ReadError<ViewError>> {
            self.project_seek(std::fs::File::open(path)?, sink)
        }
    }

    ReplayReader::new(options.requirements()).project_path(path, Builder::new(options))
}

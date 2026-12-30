#![forbid(unsafe_code)]

//! Shared one-pass adapters. A caller can fan out a borrowed event to many
//! histories, or give any one builder directly to ReplayReader::project.
use vrf_engine::{ReplayEvent, ReplaySummary};
use vrf_records::NetGuidRecord;

/// A unique candidate is required. Two agreeing writes are still two
/// observations unless the caller explicitly groups them first.
pub(crate) fn one<T>(mut iter: impl Iterator<Item = T>) -> Option<T> {
    let first = iter.next()?;
    iter.next().is_none().then_some(first)
}

pub(crate) fn check_clock<E>(
    first: Option<E>,
    replay: &ReplaySummary,
    invalid: E,
) -> Result<(), E> {
    if let Some(error) = first {
        return Err(error);
    }
    if replay.non_finite_frame_times != 0 {
        return Err(invalid);
    }
    Ok(())
}

pub(crate) fn ordered_registry(rows: &[NetGuidRecord]) -> bool {
    rows.windows(2).all(|r| r[0].net_guid < r[1].net_guid)
}

pub(crate) fn branch(replay: &ReplaySummary) -> &str {
    &replay.metadata.header.replay_version.branch
}

/// Admit metadata exactly once and only as the first notification.
pub(crate) fn enter<'a, E>(
    branch: &mut Option<String>,
    event: &'a ReplayEvent<'_>,
    invalid: E,
) -> Result<Option<&'a str>, E> {
    match (branch.is_some(), event) {
        (false, ReplayEvent::Metadata(header)) => {
            let version = &header.header.replay_version.branch;
            *branch = Some(version.clone());
            Ok(Some(version))
        }
        (true, ReplayEvent::Metadata(_)) | (false, _) => Err(invalid),
        _ => Ok(None),
    }
}

/// Keep the first error even when the caller elects to continue another
/// projection on the same read. The closure also captures early returns.
macro_rules! sticky {
    ($this:ident, $body:block) => {
        sticky!($this, (|| $body)())
    };
    ($this:ident, $result:expr) => {{
        if let Some(error) = $this.error {
            Err(error)
        } else {
            let outcome = $result;
            if let Err(error) = &outcome {
                $this.error = Some(*error);
            }
            outcome
        }
    }};
}

macro_rules! sink {
    ($builder:ty, $output:ty, $error:ty $(, $arg:expr)?) => {
        impl vrf_engine::ReplayVisitor for $builder {
            type Error = $error;
            fn visit(&mut self, event: vrf_engine::ReplayEvent<'_>) -> std::result::Result<(), Self::Error> {
                self.observe(&event).map(|_| ())
            }
        }
        impl vrf_engine::RecordSink for $builder {
            type Output = $output;
            fn finish(self, replay: &vrf_engine::ReplaySummary) -> std::result::Result<Self::Output, Self::Error> {
                self.finish(replay $(, $arg)?)
            }
        }
    };
}

macro_rules! history {
    ($routes:expr) => {
        sink!(Builder, History, Error);
        impl Builder {
            pub fn requirements(&self) -> vrf_engine::ReadOptions {
                crate::counts_only().with_routes($routes)
            }
        }
        pub fn read(
            data: &[u8],
        ) -> std::result::Result<vrf_engine::Decoded<History>, vrf_engine::ReadError<Error>> {
            let builder = Builder::default();
            vrf_engine::ReplayReader::new(builder.requirements()).project(data, builder)
        }
        #[cfg(not(target_arch = "wasm32"))]
        pub fn read_path(
            path: impl AsRef<std::path::Path>,
        ) -> std::result::Result<vrf_engine::Decoded<History>, vrf_engine::ReadError<Error>> {
            let builder = Builder::default();
            crate::paths::project(
                vrf_engine::ReplayReader::new(builder.requirements()),
                path,
                builder,
            )
        }
    };
}

/// Counters can be evaluated on either a first-write or a known zero
/// baseline. A manual finish chooses the origin after observing the stream.
macro_rules! counter_history {
    ($routes:expr) => {
        impl Builder {
            pub fn new(origin: Origin) -> Self {
                Self {
                    history: History {
                        origin,
                        ..History::default()
                    },
                    ..Self::default()
                }
            }
            pub fn requirements(&self) -> vrf_engine::ReadOptions {
                crate::counts_only().with_routes($routes)
            }
        }
        impl vrf_engine::ReplayVisitor for Builder {
            type Error = Error;
            fn visit(
                &mut self,
                event: vrf_engine::ReplayEvent<'_>,
            ) -> std::result::Result<(), Error> {
                self.observe(&event)
            }
        }
        impl vrf_engine::RecordSink for Builder {
            type Output = History;
            fn finish(
                self,
                replay: &vrf_engine::ReplaySummary,
            ) -> std::result::Result<History, Error> {
                let origin = self.history.origin;
                self.finish(replay, origin)
            }
        }
        pub fn read(
            bytes: &[u8],
            origin: Origin,
        ) -> std::result::Result<vrf_engine::Decoded<History>, vrf_engine::ReadError<Error>> {
            let builder = Builder::new(origin);
            vrf_engine::ReplayReader::new(builder.requirements()).project(bytes, builder)
        }
        #[cfg(not(target_arch = "wasm32"))]
        pub fn read_path(
            path: impl AsRef<std::path::Path>,
            origin: Origin,
        ) -> std::result::Result<vrf_engine::Decoded<History>, vrf_engine::ReadError<Error>> {
            let builder = Builder::new(origin);
            crate::paths::project(
                vrf_engine::ReplayReader::new(builder.requirements()),
                path,
                builder,
            )
        }
    };
}

/// Read either main or saved review evidence with an explicit selection.
macro_rules! selected_history {
    () => {
        pub fn read(
            data: &[u8],
            selection: Selection,
        ) -> Result<vrf_engine::Decoded<History>, vrf_engine::ReadError<Error>> {
            vrf_engine::ReplayReader::new(selection.options())
                .project(data, Builder::new(selection))
        }
        pub fn read_bounded<R: std::io::Read + ?Sized>(
            input: &mut R,
            max_input_bytes: usize,
            selection: Selection,
        ) -> Result<vrf_engine::Decoded<History>, vrf_engine::ReadError<Error>> {
            vrf_engine::ReplayReader::new(selection.options()).project_bounded(
                input,
                vrf_engine::ByteLimit(max_input_bytes),
                Builder::new(selection),
            )
        }
        #[cfg(not(target_arch = "wasm32"))]
        pub fn read_path(
            path: impl AsRef<std::path::Path>,
            selection: Selection,
        ) -> Result<vrf_engine::Decoded<History>, vrf_engine::ReadError<Error>> {
            crate::paths::project(
                vrf_engine::ReplayReader::new(selection.options()),
                path,
                Builder::new(selection),
            )
        }
    };
}

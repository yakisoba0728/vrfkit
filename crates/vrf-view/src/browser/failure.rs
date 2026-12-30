#![forbid(unsafe_code)]

//! Errors passed to the worker are copyable numeric codes. No underlying
//! exceptions, metadata, or parser diagnostics are returned to its caller.

use crate::ViewError;
use std::io::ErrorKind;
use vrf_engine::{Fault, ReadError};
use vrf_game::{
    GameplayError, MatchError, abilities, blinds, economy, firing, health, lives, scores, ultimates,
};
use vrf_records::SchemaError;

/// Stable ABI 1 error codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
#[non_exhaustive]
pub enum Failure {
    InputSize = 1,
    Read = 2,
    Container = 3,
    Version = 4,
    Encrypted = 5,
    Decode = 6,
    Roster = 7,
    Movement = 8,
    Timing = 9,
    Budget = 10,
    OrderLimit = 11,
    OutputLimit = 12,
    Privacy = 13,
    Callback = 14,
    Serialize = 15,
}

impl From<ReadError<Failure>> for Failure {
    fn from(error: ReadError<Self>) -> Self {
        match error {
            ReadError::Consumer(code) => code,
            ReadError::InputLimit { .. } => Self::InputSize,
            ReadError::Replay(fault) => match fault {
                Fault::Io(e) if e.kind() == ErrorKind::OutOfMemory => Self::Budget,
                Fault::Io(_) => Self::Read,
                Fault::UnsupportedBranch(_) => Self::Version,
                Fault::Container(e) => container(&e.to_string()),
                Fault::Frame(e) | Fault::Schema(e) => frame(&*e),
                _ => Self::Decode,
            },
        }
    }
}

// The engine erases these two error types. Restrict comparisons to fixed
// parser diagnostics and discard them before returning the code.
fn container(reason: &str) -> Failure {
    if matches!(
        reason,
        "encrypted replay data is not supported"
            | "completed replay is marked encrypted but has no encryption key"
    ) {
        return Failure::Encrypted;
    }
    if [
        "unsupported file version: ",
        "unsupported LocalFileReplay version: ",
        "unexpected network version: ",
        "unexpected engine network protocol version: ",
        "missing LocalFileReplay custom version (",
    ]
    .iter()
    .any(|prefix| reason.starts_with(prefix))
    {
        return Failure::Version;
    }
    if reason.starts_with("Oodle decompression error: ")
        || reason.starts_with("Oodle output size mismatch: ")
        || reason.starts_with("compressed chunk needs ")
    {
        return Failure::Decode;
    }
    Failure::Container
}

fn frame(error: &(dyn std::error::Error + 'static)) -> Failure {
    let mut next = Some(error);
    while let Some(cause) = next {
        if matches!(
            cause.downcast_ref::<SchemaError>(),
            Some(SchemaError::ResourceLimit { .. })
        ) {
            return Failure::Budget;
        }
        next = cause.source();
    }
    let diagnostic = error.to_string();
    let seconds = diagnostic
        .strip_prefix("frame time ")
        .and_then(|s| s.strip_suffix(" s is outside the representable millisecond range"));
    if seconds.is_some_and(|t| t.parse::<f32>().is_ok()) {
        Failure::Timing
    } else {
        Failure::Decode
    }
}

impl From<ViewError> for Failure {
    fn from(error: ViewError) -> Self {
        use ViewError as V;
        match error {
            V::Capacity => Self::Budget,
            V::Order => Self::Read,
            V::Movement => Self::Movement,
            V::Roster
            | V::Scores(scores::Error::Roster { .. })
            | V::Match(MatchError::Roster(_))
            | V::Credits(economy::Error::Roster(_)) => Self::Roster,
            V::Match(MatchError::Event(event)) | V::Credits(economy::Error::Event(event)) => {
                match event {
                    GameplayError::ActivityTime | GameplayError::PayloadTime => Self::Timing,
                    _ => Self::Container,
                }
            }
            V::Rounds
            | V::Match(MatchError::OpeningOrder | MatchError::Clock | MatchError::Phase(_))
            | V::Credits(economy::Error::Clock)
            | V::Scores(scores::Error::Clock)
            | V::Ultimates(ultimates::Error::Clock)
            | V::Firing(firing::Error::Clock)
            | V::Blinds(blinds::Error::Clock)
            | V::Lives(lives::Error::Clock)
            | V::Abilities(
                abilities::Error::Clock | abilities::Error::Health(health::Error::Clock),
            ) => Self::Timing,
            V::Credits(economy::Error::Unsupported)
            | V::Scores(scores::Error::Unsupported)
            | V::Ultimates(ultimates::Error::Unsupported)
            | V::Firing(firing::Error::Unsupported)
            | V::Blinds(blinds::Error::Unsupported)
            | V::Lives(lives::Error::Unsupported)
            | V::Abilities(abilities::Error::Health(health::Error::Unsupported)) => Self::Version,
            _ => Self::Decode,
        }
    }
}

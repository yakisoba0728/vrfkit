//! The only application errors across the worker boundary. Discriminants are
//! part of ABI 1. Never forward replay-derived diagnostics or caught exceptions.

use crate::{
    ReadError, ReplayError, SchemaError,
    gameplay::{
        GameplayError, MatchError, abilities, blinds, economy, firing, health, lives, scores,
        ultimates,
    },
    vrfview::Error,
};
use vrf_container::ContainerError;
use vrf_frame::FrameError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
#[repr(u32)]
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

impl From<ReadError<Self>> for Failure {
    fn from(error: ReadError<Self>) -> Self {
        match error {
            ReadError::Consumer(f) => f,
            ReadError::InputLimit { .. } => Self::InputSize,
            ReadError::Replay(e) => match e {
                ReplayError::Io(e) if e.kind() == std::io::ErrorKind::OutOfMemory => Self::Budget,
                ReplayError::Io(_) => Self::Read,
                ReplayError::UnsupportedBranch { .. } => Self::Version,
                ReplayError::Container(e) => match e {
                    ContainerError::EncryptedWithoutKey | ContainerError::EncryptedNotSupported => {
                        Self::Encrypted
                    }
                    ContainerError::UnsupportedFileVersion { .. }
                    | ContainerError::UnexpectedNetworkVersion { .. }
                    | ContainerError::UnexpectedEngineNetProtoVersion { .. }
                    | ContainerError::MissingLocalReplayVersion
                    | ContainerError::UnsupportedLocalReplayVersion { .. } => Self::Version,
                    ContainerError::OodleDecompression(_)
                    | ContainerError::OodleOutputSizeMismatch { .. }
                    | ContainerError::OodleUnsupported { .. } => Self::Decode,
                    _ => Self::Container,
                },
                ReplayError::Frame(FrameError::Schema(SchemaError::ResourceLimit { .. })) => {
                    Self::Budget
                }
                ReplayError::Frame(FrameError::TimeOutOfRange { .. }) => Self::Timing,
                _ => Self::Decode,
            },
        }
    }
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        match error {
            Error::Roster
            | Error::Match(MatchError::Roster(_))
            | Error::Credits(economy::Error::Roster(_))
            | Error::Scores(scores::Error::Roster { .. }) => Self::Roster,
            Error::Movement => Self::Movement,
            Error::Rounds
            | Error::Match(MatchError::Clock | MatchError::OpeningOrder | MatchError::Phase(_))
            | Error::Abilities(
                abilities::Error::Clock | abilities::Error::Health(health::Error::Clock),
            )
            | Error::Blinds(blinds::Error::Clock)
            | Error::Credits(economy::Error::Clock)
            | Error::Firing(firing::Error::Clock)
            | Error::Lives(lives::Error::Clock)
            | Error::Scores(scores::Error::Clock)
            | Error::Ultimates(ultimates::Error::Clock) => Self::Timing,
            Error::Abilities(abilities::Error::Health(health::Error::Unsupported))
            | Error::Blinds(blinds::Error::Unsupported)
            | Error::Credits(economy::Error::Unsupported)
            | Error::Firing(firing::Error::Unsupported)
            | Error::Lives(lives::Error::Unsupported)
            | Error::Scores(scores::Error::Unsupported)
            | Error::Ultimates(ultimates::Error::Unsupported) => Self::Version,
            Error::Match(MatchError::Event(e)) | Error::Credits(economy::Error::Event(e)) => {
                match e {
                    GameplayError::ActivityTime | GameplayError::PayloadTime => Self::Timing,
                    _ => Self::Container,
                }
            }
            _ => Self::Decode,
        }
    }
}

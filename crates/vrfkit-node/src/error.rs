#![forbid(unsafe_code)]

//! Only fixed codes cross the boundary. A decoder error may contain input text.

use std::io::ErrorKind;
use std::panic::{UnwindSafe, catch_unwind};
use vrfkit::{Fault, ReadError};

pub type Result<T> = std::result::Result<T, Failure>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    Argument,
    Empty,
    TooLarge,
    Io,
    Container,
    Unsupported,
    Decode,
    Limit,
    Internal,
}

impl From<Fault> for Failure {
    fn from(fault: Fault) -> Self {
        match fault {
            Fault::Io(e) if e.kind() == ErrorKind::OutOfMemory => Self::Limit,
            Fault::Io(e) if e.kind() == ErrorKind::UnexpectedEof => Self::Container,
            Fault::Io(_) => Self::Io,
            Fault::Container(_) => Self::Container,
            Fault::UnsupportedBranch(_) => Self::Unsupported,
            _ => Self::Decode,
        }
    }
}

impl<E> From<ReadError<E>> for Failure {
    fn from(error: ReadError<E>) -> Self {
        match error {
            ReadError::Replay(fault) => fault.into(),
            ReadError::InputLimit { .. } => Self::Limit,
            ReadError::Consumer(_) => Self::Decode,
        }
    }
}

impl From<Failure> for napi::Error {
    fn from(failure: Failure) -> Self {
        Self::from_reason(match failure {
            Failure::Argument => "ERR_VRF_ARGUMENT",
            Failure::Empty => "ERR_VRF_EMPTY",
            Failure::TooLarge => "ERR_VRF_TOO_LARGE",
            Failure::Io => "ERR_VRF_IO",
            Failure::Container => "ERR_VRF_CONTAINER",
            Failure::Unsupported => "ERR_VRF_UNSUPPORTED",
            Failure::Decode => "ERR_VRF_DECODE",
            Failure::Limit => "ERR_VRF_LIMIT",
            Failure::Internal => "ERR_VRF_INTERNAL",
        })
    }
}

// AsyncTask::compute runs inside a different C callback from the export.
// Catch at both entry points and never pass a panic message to JavaScript.
pub fn guard<T>(call: impl FnOnce() -> Result<T> + UnwindSafe) -> napi::Result<T> {
    match catch_unwind(call) {
        Ok(result) => result.map_err(Into::into),
        Err(payload) => {
            // A custom panic payload can itself panic when dropped.
            if let Err(second) = catch_unwind(std::panic::AssertUnwindSafe(|| drop(payload))) {
                std::mem::forget(second);
            }
            Err(Failure::Internal.into())
        }
    }
}

// SPDX-License-Identifier: Apache-2.0
//! Only fixed diagnostics cross the Python boundary. Never format a native error.
use pyo3::{create_exception, exceptions::PyException, prelude::*};
use vrf_container::{ContainerError, ContainerReadError};
use vrf_frame::FrameError;
use vrfkit::{ReadError, ReplayError, SchemaError};

create_exception!(vrfkit, VrfError, PyException);
create_exception!(vrfkit, VrfInputError, VrfError);
create_exception!(vrfkit, VrfContainerError, VrfError);
create_exception!(vrfkit, VrfUnsupportedVersionError, VrfError);
create_exception!(vrfkit, VrfDecodeError, VrfError);
create_exception!(vrfkit, VrfLimitError, VrfError);

pub fn register(module: &Bound<'_, PyModule>) -> PyResult<()> {
    module.add("VrfError", module.py().get_type::<VrfError>())?;
    module.add("VrfInputError", module.py().get_type::<VrfInputError>())?;
    module.add(
        "VrfContainerError",
        module.py().get_type::<VrfContainerError>(),
    )?;
    module.add(
        "VrfUnsupportedVersionError",
        module.py().get_type::<VrfUnsupportedVersionError>(),
    )?;
    module.add("VrfDecodeError", module.py().get_type::<VrfDecodeError>())?;
    module.add("VrfLimitError", module.py().get_type::<VrfLimitError>())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Input,
    Empty,
    Limit,
    Container,
    Unsupported,
    Decode,
}

impl From<Error> for PyErr {
    fn from(value: Error) -> Self {
        match value {
            Error::Input => VrfInputError::new_err("replay input unavailable"),
            Error::Empty => VrfInputError::new_err("empty replay input"),
            Error::Limit => VrfLimitError::new_err("replay processing limit exceeded"),
            Error::Container => VrfContainerError::new_err("invalid replay container"),
            Error::Unsupported => VrfUnsupportedVersionError::new_err("unsupported replay version"),
            Error::Decode => VrfDecodeError::new_err("replay processing failed"),
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(_: std::io::Error) -> Self {
        Self::Input
    }
}

impl From<ContainerReadError> for Error {
    fn from(error: ContainerReadError) -> Self {
        match error {
            ContainerReadError::Io(_) => Self::Input,
            ContainerReadError::Container(e) => e.into(),
        }
    }
}

impl From<ContainerError> for Error {
    fn from(error: ContainerError) -> Self {
        match error {
            ContainerError::UnsupportedFileVersion { .. }
            | ContainerError::UnexpectedNetworkVersion { .. }
            | ContainerError::UnexpectedEngineNetProtoVersion { .. }
            | ContainerError::UnsupportedLocalReplayVersion { .. } => Self::Unsupported,
            ContainerError::CountOverflow { count, max, .. } if count > max => Self::Limit,
            ContainerError::InvalidMemorySize { size } if size > 0 => Self::Limit,
            _ => Self::Container,
        }
    }
}

impl From<ReplayError> for Error {
    fn from(error: ReplayError) -> Self {
        match error {
            ReplayError::Io(_) => Self::Input,
            ReplayError::Container(e) => e.into(),
            ReplayError::UnsupportedBranch { .. } => Self::Unsupported,
            ReplayError::Checkpoint { error, .. } => (*error).into(),
            ReplayError::CheckpointIndexLimit { .. }
            | ReplayError::CheckpointSchema {
                error: SchemaError::ResourceLimit { .. },
                ..
            }
            | ReplayError::Frame(FrameError::Schema(SchemaError::ResourceLimit { .. })) => {
                Self::Limit
            }
            _ => Self::Decode,
        }
    }
}

impl<E> From<ReadError<E>> for Error {
    fn from(error: ReadError<E>) -> Self {
        match error {
            ReadError::Replay(e) => e.into(),
            ReadError::InputLimit { .. } => Self::Limit,
            _ => Self::Decode,
        }
    }
}

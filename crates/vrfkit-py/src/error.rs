#![forbid(unsafe_code)]
//! Classify structured causes without interpolating paths, event data or parser text.

use pyo3::{create_exception, exceptions::PyException, prelude::*};
use std::error::Error;
use vrfkit::{ContainerError, Fault, ReadError, SchemaError};

create_exception!(vrfkit, VrfError, PyException);

macro_rules! exceptions {
    ($($class:ident),+) => {
        $(create_exception!(vrfkit, $class, VrfError);)+

        pub fn install(module: &Bound<'_, PyModule>) -> PyResult<()> {
            module.add("VrfError", module.py().get_type::<VrfError>())?;
            $(module.add(stringify!($class), module.py().get_type::<$class>())?;)+
            Ok(())
        }
    };
}

exceptions!(
    VrfInputError,
    VrfContainerError,
    VrfUnsupportedVersionError,
    VrfDecodeError,
    VrfLimitError
);

pub fn input() -> PyErr {
    VrfInputError::new_err("replay input unavailable")
}

pub fn limit() -> PyErr {
    VrfLimitError::new_err("replay processing limit exceeded")
}

pub fn decode() -> PyErr {
    VrfDecodeError::new_err("replay processing failed")
}

pub fn container() -> PyErr {
    VrfContainerError::new_err("invalid replay container")
}

fn unsupported() -> PyErr {
    VrfUnsupportedVersionError::new_err("unsupported replay version")
}

pub fn classify(fault: Fault) -> PyErr {
    use ContainerError as C;
    let mut cause: &(dyn Error + 'static) = &fault;
    let mut framing = false;
    loop {
        match cause.downcast_ref::<Fault>() {
            Some(Fault::Checkpoint { error, .. }) => {
                cause = error.as_ref();
                continue;
            }
            Some(Fault::Io(_)) => return input(),
            Some(Fault::UnsupportedBranch(_)) => return unsupported(),
            Some(Fault::CheckpointIndexLimit { .. }) => return limit(),
            Some(Fault::Container(_)) => framing = true,
            _ => {}
        }
        match cause.downcast_ref::<C>() {
            Some(
                C::UnsupportedFileVersion { .. }
                | C::UnsupportedLocalReplayVersion { .. }
                | C::UnexpectedNetworkVersion { .. }
                | C::UnexpectedEngineNetProtoVersion { .. },
            ) => return unsupported(),
            Some(C::CountOverflow { count, max, .. }) if count > max => return limit(),
            Some(C::InvalidMemorySize { size }) if *size > 0 => return limit(),
            Some(_) => framing = true,
            None => {}
        }
        if matches!(
            cause.downcast_ref::<SchemaError>(),
            Some(SchemaError::ResourceLimit { .. })
        ) {
            return limit();
        }
        let Some(next) = cause.source() else { break };
        cause = next;
    }
    if framing { container() } else { decode() }
}

pub fn stream(error: ReadError<PyErr>) -> PyErr {
    match error {
        ReadError::Consumer(original) => original,
        ReadError::Replay(fault) => classify(fault),
        ReadError::InputLimit { .. } => limit(),
    }
}

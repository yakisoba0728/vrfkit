// SPDX-License-Identifier: Apache-2.0
//! Terminal-free operations for the vrfkit Python facade.
#![forbid(unsafe_code)]
mod error;
mod gameplay;
mod input;
mod inspect;
mod json;

use std::{convert::Infallible, io::Write, panic::UnwindSafe};

use crate::{error::Error, input::Source};
use pyo3::{
    prelude::*,
    types::{PyBytes, PyTuple},
};
use vrfkit::{ReadOptions, ReplayReader, vrfview::Options, wire::Route};

fn run<'a, T: Send>(
    py: Python<'_>,
    source: &'a Bound<'_, PyAny>,
    limit: u64,
    operation: impl FnOnce(Source<'a>) -> Result<T, Error> + Send + UnwindSafe,
) -> PyResult<T> {
    py.check_signals()?;
    let input = Source::new(source, limit)?;
    let result = py.detach(move || {
        std::panic::catch_unwind(|| operation(input)).unwrap_or(Err(Error::Decode))
    });
    py.check_signals()?;
    Ok(result?)
}

// Cap serialized viewer bytes independently of the encoded input budget.
const OUTPUT_LIMIT: usize = 512 * 1024 * 1024;

#[derive(Default)]
struct Output(Vec<u8>);

impl Write for Output {
    fn write(&mut self, slice: &[u8]) -> std::io::Result<usize> {
        if slice.len() > OUTPUT_LIMIT - self.0.len() || self.0.try_reserve(slice.len()).is_err() {
            return Err(std::io::ErrorKind::FileTooLarge.into());
        }
        self.0.extend_from_slice(slice);
        Ok(slice.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[pyfunction]
fn to_vrfview_bytes<'py>(
    py: Python<'py>,
    source: &Bound<'py, PyAny>,
    limit: u64,
    hz: u16,
    gzip: bool,
) -> PyResult<Bound<'py, PyBytes>> {
    let options = Options::default()
        .with_sample_hz(hz)
        .map_err(|_| Error::Input)?;
    let bytes = run(py, source, limit, |input| {
        input.decode(limit, |data, _| {
            let (bundle, summary) = options.read(data)?;
            drop(summary);
            let mut output = Output::default();
            if gzip {
                bundle.write_gzip(&mut output).map_err(|_| Error::Limit)?;
            } else {
                bundle.write_json(&mut output).map_err(|_| Error::Limit)?;
                output.write_all(b"\n").map_err(|_| Error::Limit)?;
            }
            Ok(output.0)
        })
    })?;
    PyBytes::new_with(py, bytes.len(), |dest| {
        dest.copy_from_slice(&bytes);
        Ok(())
    })
}

#[pyfunction]
fn gameplay_json(py: Python<'_>, source: &Bound<'_, PyAny>, limit: u64) -> PyResult<String> {
    run(py, source, limit, |input| {
        input.decode(limit, |data, _| gameplay::read(data))
    })
}

#[pyfunction]
fn inspect_json(
    py: Python<'_>,
    source: &Bound<'_, PyAny>,
    limit: u64,
    redact: bool,
) -> PyResult<String> {
    run(py, source, limit, |input| input.inspect(limit, redact))
}

#[pyfunction]
fn validate_json(py: Python<'_>, source: &Bound<'_, PyAny>, limit: u64) -> PyResult<String> {
    run(py, source, limit, |input| {
        input.decode(limit, |data, offset| {
            let data = input::validation_stream(data, offset)?;
            let options = ReadOptions::default().with_movement_rows(false);
            let summary =
                ReplayReader.read_with_options(&data, options, |_| Ok::<_, Infallible>(()))?;
            let code = summary.block_verdict().exit_code();
            let verdict = match code {
                0 => "passed",
                1 => "failed",
                2 => "no_content_blocks",
                _ => return Err(Error::Decode),
            };
            let stats = summary.network;
            Ok(serde_json::json!({
                "verdict": verdict, "exit_code": code, "passed": code == 0,
                "content_blocks": stats.content_blocks,
                "rep_layout_blocks": stats.rep_layout_blocks,
                "class_net_cache_blocks": stats.class_net_cache_blocks,
                "malformed_packets": stats.malformed_packets,
                "replay_data_chunks": summary.replay_data_chunks,
                "replay_data_trailing_bytes": summary.replay_data_trailing_bytes,
                "skipped_checkpoints": summary.skipped_checkpoint_chunks,
                "unknown_chunks": summary.unknown_chunks
            })
            .to_string())
        })
    })
}

#[pyfunction]
fn supported_routes(py: Python<'_>) -> PyResult<Bound<'_, PyTuple>> {
    PyTuple::new(py, Route::all().map(|route| format!("{route:?}")))
}

#[pyfunction]
fn supported_builds(py: Python<'_>) -> PyResult<Bound<'_, PyTuple>> {
    PyTuple::new(py, vrf_transform::ALL_VERSIONS.iter().map(|v| v.branch()))
}

#[pymodule(gil_used = true)]
fn _native(module: &Bound<'_, PyModule>) -> PyResult<()> {
    error::register(module)?;
    module.add_function(wrap_pyfunction!(to_vrfview_bytes, module)?)?;
    module.add_function(wrap_pyfunction!(gameplay_json, module)?)?;
    module.add_function(wrap_pyfunction!(inspect_json, module)?)?;
    module.add_function(wrap_pyfunction!(validate_json, module)?)?;
    module.add_function(wrap_pyfunction!(supported_routes, module)?)?;
    module.add_function(wrap_pyfunction!(supported_builds, module)?)?;
    module.add("MAX_INPUT_BYTES", input::MAX_INPUT_BYTES)?;
    module.add("BINDING_API", 1)?;
    module.add("VERSION", env!("CARGO_PKG_VERSION"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::VrfDecodeError;

    #[test]
    fn unwind_discards_payload_and_restores_the_gil() {
        Python::initialize();
        Python::attach(|py| {
            let source = PyBytes::new(py, b"x");
            let error =
                run::<()>(py, &source, 1, |_| panic!("synthetic panic marker")).unwrap_err();
            assert!(error.is_instance_of::<VrfDecodeError>(py));
            assert_eq!(error.value(py).to_string(), "replay processing failed");
            assert_eq!(run(py, &source, 1, |_| Ok(123)).unwrap(), 123);
        });
    }

    #[test]
    fn schema_limits_take_priority_over_checkpoint_context() {
        use vrf_frame::FrameError;
        use vrfkit::{ReplayError, SchemaError};
        let error = ReplayError::Checkpoint {
            checkpoint_index: 1,
            checkpoint_id: Some("synthetic marker".into()),
            error: Box::new(ReplayError::Frame(FrameError::Schema(
                SchemaError::ResourceLimit {
                    resource: "test",
                    requested: 2,
                    limit: 1,
                },
            ))),
        };
        assert_eq!(Error::from(error), Error::Limit);
    }
}

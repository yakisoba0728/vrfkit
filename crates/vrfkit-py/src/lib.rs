#![forbid(unsafe_code)]
//! In-process CPython adapter. Python handles protocol normalization and models.

mod error;
mod game;
mod input;
mod projection;
mod report;
mod stream;
mod tables;

use pyo3::{
    prelude::*,
    types::{PyBytes, PyTuple},
};
use vrfkit::{Route, SUPPORTED_BRANCHES, gameplay::timeline::EventMask, vrfview};

#[pyfunction]
fn supported_routes(py: Python<'_>) -> PyResult<Bound<'_, PyTuple>> {
    PyTuple::new(py, Route::all().map(Route::name))
}

#[pyfunction]
fn supported_builds(py: Python<'_>) -> PyResult<Bound<'_, PyTuple>> {
    PyTuple::new(py, SUPPORTED_BRANCHES.iter().copied())
}

#[pyfunction]
fn validate_json(source: &Bound<'_, PyAny>, limit: u64) -> PyResult<String> {
    input::run(source.py(), source, limit, report::validate)
}

#[pyfunction]
fn inspect_json(source: &Bound<'_, PyAny>, limit: u64, redact: bool) -> PyResult<String> {
    input::run(source.py(), source, limit, |data| {
        report::inspect(data, redact)
    })
}

#[pyfunction]
fn gameplay_json(source: &Bound<'_, PyAny>, limit: u64) -> PyResult<String> {
    input::run(source.py(), source, limit, game::gameplay)
}

#[pyfunction]
fn timeline_json(source: &Bound<'_, PyAny>, limit: u64, categories: &str) -> PyResult<String> {
    let mask = categories
        .parse::<EventMask>()
        .map_err(|e| error::VrfInputError::new_err(e.to_string()))?;
    input::run(source.py(), source, limit, |data| {
        game::timeline(data, mask)
    })
}

#[pyfunction]
fn to_vrfview_bytes<'py>(
    source: &Bound<'py, PyAny>,
    limit: u64,
    hz: u16,
    gzip: bool,
) -> PyResult<Bound<'py, PyBytes>> {
    let py = source.py();
    let options = vrfview::Options::default()
        .with_sample_hz(hz)
        .map_err(|_| error::input())?;
    let output = input::run(py, source, limit, |data| {
        projection::viewer(data, options, gzip)
    })?;
    PyBytes::new_with(py, output.len(), |buffer| {
        buffer.copy_from_slice(&output);
        Ok(())
    })
}

#[pymodule(gil_used = true)]
fn _native(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add("VERSION", env!("CARGO_PKG_VERSION"))?;
    m.add("BINDING_API", 1u8)?;
    m.add("MAX_INPUT_BYTES", input::MAX_INPUT_BYTES)?;
    error::install(m)?;
    m.add_function(wrap_pyfunction!(supported_routes, m)?)?;
    m.add_function(wrap_pyfunction!(supported_builds, m)?)?;
    m.add_function(wrap_pyfunction!(validate_json, m)?)?;
    m.add_function(wrap_pyfunction!(inspect_json, m)?)?;
    m.add_function(wrap_pyfunction!(gameplay_json, m)?)?;
    m.add_function(wrap_pyfunction!(timeline_json, m)?)?;
    m.add_function(wrap_pyfunction!(stream::stream_gameplay, m)?)?;
    m.add_function(wrap_pyfunction!(tables::list_tick_fields, m)?)?;
    m.add_function(wrap_pyfunction!(tables::list_event_tables, m)?)?;
    m.add_function(wrap_pyfunction!(tables::parse_ticks_columns, m)?)?;
    m.add_function(wrap_pyfunction!(tables::parse_ticks_columns_bytes, m)?)?;
    m.add_function(wrap_pyfunction!(tables::parse_events_columns, m)?)?;
    m.add_function(wrap_pyfunction!(tables::parse_events_columns_bytes, m)?)?;
    m.add_function(wrap_pyfunction!(tables::parse_match_columns, m)?)?;
    m.add_function(wrap_pyfunction!(tables::parse_match_columns_bytes, m)?)?;
    m.add_function(wrap_pyfunction!(to_vrfview_bytes, m)?)
}

#[cfg(test)]
mod tests;

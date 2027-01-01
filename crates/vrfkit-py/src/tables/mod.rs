#![forbid(unsafe_code)]

//! Tables from one checked main-stream traversal. Bundle's public row contract
//! is Serialize (its fields are private). Project it in memory, without writing
//! JSON text, re-parsing it or constructing a Python object for every row.

mod events;
mod schema;
mod sink;
mod ticks;

use crate::{error, input};
use events::{economy, event_tables};
use pyo3::{
    exceptions::PyValueError,
    prelude::*,
    types::{PyBytes, PyDict, PyInt, PyString},
};
use schema::{EVENTS, TICKS};
use sink::read;
use std::path::PathBuf;
use ticks::tick_table;

#[pyfunction]
pub fn list_tick_fields() -> Vec<&'static str> {
    TICKS.iter().map(|&(name, _)| name).collect()
}

#[pyfunction]
pub fn list_event_tables() -> Vec<&'static str> {
    EVENTS.iter().map(|&(name, _)| name).collect()
}

fn select(names: Option<Vec<String>>, available: &[&str]) -> PyResult<Vec<usize>> {
    let Some(names) = names else {
        return Ok((0..available.len()).collect());
    };
    let mut indices = Vec::new();
    for name in names {
        let Some(i) = available.iter().position(|&s| s == name) else {
            return Err(PyValueError::new_err("unknown tick field or event table"));
        };
        if indices.contains(&i) {
            return Err(PyValueError::new_err("duplicate tick field or event table"));
        }
        indices.push(i);
    }
    Ok(indices)
}

fn rate(value: &Bound<'_, PyAny>) -> PyResult<u16> {
    value
        .cast_exact::<PyInt>()
        .ok()
        .and_then(|n| n.extract::<u16>().ok())
        .filter(|&hz| hz <= 1000)
        .ok_or_else(|| {
            error::VrfInputError::new_err("sample_hz must be an integer from 0 through 1000")
        })
}

fn path_string<'py>(path: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyString>> {
    if let Ok(text) = path.cast_exact::<PyString>() {
        return Ok(text.clone());
    }
    if path.is_instance_of::<PyBytes>() {
        return Err(error::input());
    }
    let path_buf = path.extract::<PathBuf>().map_err(|_| error::input())?;
    path_buf
        .as_os_str()
        .into_pyobject(path.py())
        .map_err(|_| error::input())
}

fn names(selection: Option<&Bound<'_, PyAny>>) -> PyResult<Option<Vec<String>>> {
    selection
        .map(|v| {
            if let Ok(text) = v.cast::<PyString>() {
                Ok(vec![text.extract()?])
            } else {
                v.extract()
            }
        })
        .transpose()
}

/// Read selected movement and player state columns from a replay path.
#[pyfunction(signature = (path, sample_hz=12, fields=None))]
pub fn parse_ticks_columns(
    path: &Bound<'_, PyAny>,
    #[pyo3(from_py_with = rate)] sample_hz: u16,
    fields: Option<&Bound<'_, PyAny>>,
) -> PyResult<Py<PyDict>> {
    ticks(path_string(path)?.as_any(), sample_hz, names(fields)?)
}

/// Read selected movement and player state columns from exact replay bytes.
#[pyfunction(signature = (data, sample_hz=12, fields=None))]
pub fn parse_ticks_columns_bytes(
    data: &Bound<'_, PyBytes>,
    #[pyo3(from_py_with = rate)] sample_hz: u16,
    fields: Option<&Bound<'_, PyAny>>,
) -> PyResult<Py<PyDict>> {
    ticks(data, sample_hz, names(fields)?)
}

fn ticks(source: &Bound<'_, PyAny>, hz: u16, fields: Option<Vec<String>>) -> PyResult<Py<PyDict>> {
    let fields = select(fields, &list_tick_fields())?;
    input::run(source.py(), source, input::MAX_INPUT_BYTES, |data| {
        let doc = read(data, hz, true, false)?;
        let table = tick_table(&doc, &fields)?;
        Python::attach(|py| Ok(table.into_dict(py)?.unbind()))
    })
}

/// Read a mapping from event table names to columns from a replay path.
#[pyfunction(signature = (path, kinds=None))]
pub fn parse_events_columns(
    path: &Bound<'_, PyAny>,
    kinds: Option<&Bound<'_, PyAny>>,
) -> PyResult<Py<PyDict>> {
    tables(path_string(path)?.as_any(), None, names(kinds)?)
}

/// Read a mapping from event table names to columns from exact replay bytes.
#[pyfunction(signature = (data, kinds=None))]
pub fn parse_events_columns_bytes(
    data: &Bound<'_, PyBytes>,
    kinds: Option<&Bound<'_, PyAny>>,
) -> PyResult<Py<PyDict>> {
    tables(data, None, names(kinds)?)
}

/// Read all event tables and ticks in one traversal of a replay path.
#[pyfunction(signature = (path, sample_hz=12))]
pub fn parse_match_columns(
    path: &Bound<'_, PyAny>,
    #[pyo3(from_py_with = rate)] sample_hz: u16,
) -> PyResult<Py<PyDict>> {
    tables(path_string(path)?.as_any(), Some(sample_hz), None)
}

/// Read all event tables and ticks in one traversal of exact replay bytes.
#[pyfunction(signature = (data, sample_hz=12))]
pub fn parse_match_columns_bytes(
    data: &Bound<'_, PyBytes>,
    #[pyo3(from_py_with = rate)] sample_hz: u16,
) -> PyResult<Py<PyDict>> {
    tables(data, Some(sample_hz), None)
}

fn tables(
    source: &Bound<'_, PyAny>,
    hz: Option<u16>,
    kinds: Option<Vec<String>>,
) -> PyResult<Py<PyDict>> {
    let kinds = select(kinds, &list_event_tables())?;
    let view = hz.is_some() || kinds.iter().any(|&i| EVENTS[i].0 != "gameplay_events");
    input::run(source.py(), source, input::MAX_INPUT_BYTES, |data| {
        // Event-only queries need just the endpoints and discontinuities
        // of the movement tracks. Sampling never changes the timeline.
        let mut doc = read(data, hz.unwrap_or(1), view, !kinds.is_empty())?;
        if kinds.iter().any(|&i| EVENTS[i].0 == "economy") {
            doc["economy"] = economy(&doc);
        }
        let ticks = hz
            .map(|_| tick_table(&doc, &(0..TICKS.len()).collect::<Vec<_>>()))
            .transpose()?;
        let events = event_tables(&doc, &kinds)?;
        Python::attach(|py| {
            let out = PyDict::new(py);
            for (name, table) in events {
                out.set_item(name, table.into_dict(py)?)?;
            }
            if let Some(table) = ticks {
                out.set_item("ticks", table.into_dict(py)?)?;
            }
            Ok(out.unbind())
        })
    })
}

#[cfg(test)]
mod tests;

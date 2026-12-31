#![forbid(unsafe_code)]
//! Only owned handles cross detach. Each Python event is scoped to one callback.

use crate::{error, game, input};
use pyo3::prelude::*;

#[derive(Default)]
pub struct Event {
    pub ordinal: u64,
    pub time_ms: u32,
    pub kind: &'static str,
    pub round_number: Option<u32>,
    pub killer: Option<u32>,
    pub victim: Option<u32>,
    pub character: Option<u32>,
    pub completed_round: Option<u32>,
    pub phase: Option<u8>,
}

impl Event {
    pub fn new(ordinal: u64, time_ms: u32, kind: &'static str) -> Self {
        Self {
            ordinal,
            time_ms,
            kind,
            ..Self::default()
        }
    }

    fn model<'py>(self, factory: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyAny>> {
        factory.call1((
            self.ordinal,
            self.time_ms,
            self.kind,
            self.round_number,
            self.killer,
            self.victim,
            self.character,
            self.completed_round,
            self.phase,
        ))
    }
}

#[pyfunction]
pub fn stream_gameplay(
    source: &Bound<'_, PyAny>,
    limit: u64,
    on_event: Py<PyAny>,
    event_type: Py<PyAny>,
) -> PyResult<[u64; 11]> {
    let py = source.py();
    if !on_event.bind(py).is_callable() {
        return Err(error::VrfInputError::new_err("on_event must be callable"));
    }
    input::run(py, source, limit, move |data| {
        game::stream(data, |event| {
            Python::attach(|py| {
                py.check_signals()?;
                let value = event.model(event_type.bind(py))?;
                let result = on_event.bind(py).call1((value,))?;
                if !result.is_none() {
                    return Err(error::VrfInputError::new_err("on_event must return None"));
                }
                py.check_signals()
            })
        })
    })
}

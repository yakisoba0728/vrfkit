#![forbid(unsafe_code)]

//! Streaming ndjson-v10. Exactly one `match_header` opens a stream. Each LF
//! terminates one flat object with a `type` tag. One `player_roster` record is
//! emitted per player. A round yields a start, observed live/post transitions
//! and an end at the exclusive interval boundary. Missing phases are omitted.
//! The writer preserves input order and does no global timestamp sorting.
//! Call [Writer::finish] to flush. Discard partial output after an error.

use crate::ExportError;
use crate::analytics::{Row, Sink};
use serde::Serialize;
use std::io::Write;

#[derive(Serialize)]
struct Event<T> {
    #[serde(rename = "type")]
    kind: &'static str,
    #[serde(flatten)]
    data: T,
}

#[derive(Serialize)]
struct Header {
    format: &'static str,
    version: u8,
    map: String,
    sample_hz: u16,
    redacted: bool,
}

#[derive(Serialize)]
struct Start {
    time_ms: u32,
    round_number: u32,
    source_number: Option<u32>,
    attack: Option<String>,
}

#[derive(Serialize)]
struct Phase {
    time_ms: u32,
    round_number: u32,
    phase: &'static str,
}

#[derive(Serialize)]
struct End {
    time_ms: u64,
    round_number: u32,
    winner: Option<String>,
    result: Option<String>,
    score_award: Option<bool>,
}

pub struct Writer<W> {
    out: W,
    redact: bool,
    lines: u64,
    failed: bool,
}

impl<W: Write> Writer<W> {
    pub fn new(out: W, redact: bool) -> Self {
        Self {
            out,
            redact,
            lines: 0,
            failed: false,
        }
    }

    fn emit(&mut self, kind: &'static str, data: impl Serialize) -> Result<(), ExportError> {
        serde_json::to_writer(&mut self.out, &Event { kind, data })
            .map_err(std::io::Error::from)?;
        self.out.write_all(b"\n")?;
        self.lines += 1;
        Ok(())
    }

    fn write(&mut self, row: Row) -> Result<(), ExportError> {
        if matches!(row, Row::Header { .. }) != (self.lines == 0) {
            return Err(ExportError::Usage(
                "expected exactly one leading match header".into(),
            ));
        }
        match row {
            Row::Header { map, sample_hz } => self.emit(
                "match_header",
                Header {
                    format: "ndjson-v10",
                    version: 10,
                    map,
                    sample_hz,
                    redacted: self.redact,
                },
            ),
            Row::Player(player) => self.emit("player_roster", player),
            Row::Round(round) => {
                let round_number = round.round_number;
                self.emit(
                    "round_started",
                    Start {
                        time_ms: round.start_ms,
                        round_number,
                        source_number: round.source_number,
                        attack: round.attack,
                    },
                )?;
                for (time, name) in [(round.live_ms, "live"), (round.post_ms, "post")] {
                    if let Some(time_ms) = time {
                        self.emit(
                            "round_phase_changed",
                            Phase {
                                time_ms,
                                round_number,
                                phase: name,
                            },
                        )?;
                    }
                }
                self.emit(
                    "round_ended",
                    End {
                        time_ms: round.end_ms,
                        round_number,
                        winner: round.winner,
                        result: round.result,
                        score_award: round.score_award,
                    },
                )
            }
            Row::Kill(row) => self.emit("kill", row),
            Row::Shot(row) => self.emit("shot", row),
            Row::Damage(row) => self.emit("damage", row),
            Row::Spike(row) => self.emit(row.kind.event(), row),
            Row::Economy(row) => self.emit("economy_snapshot", row),
            Row::Tick(row) => self.emit("movement_tick", row),
        }
    }

    fn ready(&self) -> Result<(), ExportError> {
        if self.failed {
            return Err(ExportError::Usage("NDJSON writer already failed".into()));
        }
        Ok(())
    }

    /// Returns the number of complete lines written, including the header.
    pub fn finish(mut self) -> Result<u64, ExportError> {
        self.ready()?;
        if self.lines == 0 {
            return Err(ExportError::Usage("missing match header".into()));
        }
        self.out.flush()?;
        Ok(self.lines)
    }
}

impl<W: Write> Sink for Writer<W> {
    fn push(&mut self, mut row: Row) -> Result<(), ExportError> {
        self.ready()?;
        if self.redact {
            row.redact();
        }
        let result = self.write(row);
        self.failed = result.is_err();
        result
    }
}

#![forbid(unsafe_code)]

//! Flat, replay-local tables. Use `vrfkit::analytics_export` for decoding.
//! All times are replay milliseconds. Round numbers are one-based, and
//! intervals are half-open. A missing round means the observation falls
//! outside the projected timeline. Player IDs join all eight tables.
//! Positions and angles use vrfview units (centimeters and degrees).
//! Shots include the first vector and the total projectile count. Economy
//! rows are observed credit writes, with no inferred balances.
//!
//! [Tables] creates files exclusively in a caller-owned staging directory.
//! Discard that directory on any error. Parquet uses the same bounded ZSTD
//! [TableWriter] as the raw exporter. CSV writes a header even for empty
//! tables, doubles embedded quotes and leaves null cells empty.
//! Provide only public labels for string fields. Redaction suppresses the
//! replay-local player state GUID, the only extra join key in private mode.
//! Neither mode requires account identifiers.

mod rows;
#[cfg(test)]
mod tests;
mod view;

pub use rows::*;
pub use view::project;

use crate::{ExportError, Table, TableWriter};
use rows::CsvRow;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;

type Result<T> = std::result::Result<T, ExportError>;

/// One public observation, ready for a table or the NDJSON writer.
#[derive(Debug, Clone, PartialEq)]
pub enum Row {
    Header { map: String, sample_hz: u16 },
    Player(Player),
    Round(Round),
    Kill(Kill),
    Damage(Damage),
    Shot(Shot),
    Economy(Economy),
    Spike(SpikeEvent),
    Tick(Tick),
}

impl Row {
    pub(crate) fn redact(&mut self) {
        if let Self::Player(player) = self {
            player.player_state_net_guid = None;
        }
    }
}

/// A failed push aborts the projection. Discard partial output on failure.
pub trait Sink {
    fn push(&mut self, row: Row) -> Result<()>;
}

impl<F: FnMut(Row) -> Result<()>> Sink for F {
    fn push(&mut self, row: Row) -> Result<()> {
        self(row)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Parquet,
    Csv,
}

enum Output<T: Table> {
    Parquet(Box<TableWriter<T, File>>),
    Csv(BufWriter<File>),
}

impl<T: Table> Output<T>
where
    T::Row: CsvRow,
{
    fn create(dir: &Path, format: Format) -> Result<Self> {
        let path = dir.join(T::FILE_NAME);
        match format {
            Format::Parquet => Ok(Self::Parquet(Box::new(TableWriter::new(
                File::create_new(path)?,
            )?))),
            Format::Csv => {
                let mut out = BufWriter::new(File::create_new(path.with_extension("csv"))?);
                for (i, field) in T::schema().fields().iter().enumerate() {
                    if i != 0 {
                        out.write_all(b",")?;
                    }
                    out.write_all(field.name().as_bytes())?;
                }
                out.write_all(b"\n")?;
                Ok(Self::Csv(out))
            }
        }
    }
    fn push(&mut self, row: T::Row) -> Result<()> {
        match self {
            Self::Parquet(out) => out.push(row),
            Self::Csv(out) => Ok(row.write_csv(out)?),
        }
    }
    fn finish(self) -> Result<()> {
        match self {
            Self::Parquet(out) => {
                out.finish()?;
            }
            Self::Csv(mut out) => out.flush()?,
        }
        Ok(())
    }
}

macro_rules! outputs {
    ($($name:ident: $table:ty => $variant:ident),+) => {
        /// Eight independent files. Call [Self::finish] after a successful projection.
        pub struct Tables {
            redact: bool,
            failed: bool,
            $($name: Output<$table>),+
        }

        impl Tables {
            pub fn create(dir: impl AsRef<Path>, format: Format, redact: bool) -> Result<Self> {
                let dir = dir.as_ref();
                Ok(Self { redact, failed: false, $($name: Output::create(dir, format)?),+ })
            }

            fn ready(&self) -> Result<()> {
                if self.failed { return Err(ExportError::Usage("analytics writer already failed".into())); }
                Ok(())
            }

            pub fn finish(self) -> Result<()> {
                self.ready()?;
                $(self.$name.finish()?;)+
                Ok(())
            }
        }

        impl Sink for Tables {
            fn push(&mut self, mut row: Row) -> Result<()> {
                self.ready()?;
                if self.redact { row.redact(); }
                let result = match row {
                    Row::Header { .. } => Ok(()),
                    $(Row::$variant(row) => self.$name.push(row)),+
                };
                self.failed = result.is_err();
                result
            }
        }
    };
}

outputs!(players: Players => Player, rounds: Rounds => Round, kills: Kills => Kill,
    damage: DamageTable => Damage, shots: Shots => Shot, economy: EconomyTable => Economy,
    spike_events: SpikeEvents => Spike, ticks: Ticks => Tick);

#![forbid(unsafe_code)]

//! A single field list drives the public row, CSV and physical Arrow schema.

use super::Result;
use crate::Table;
use crate::columns::{
    Column, Flags, I32, Layout, Numbers, OptF64, OptText, OptU32, Text, U32, U64,
};
use arrow_array::{ArrayRef, types::Float64Type};
use arrow_schema::{Field, Schema, SchemaRef};
use serde::Serialize;
use std::io::{self, Write};
use std::sync::{Arc, LazyLock};

trait Cell {
    type Storage: Column;
    fn value(&self) -> Option<<Self::Storage as Column>::Item<'_>>;
    fn csv(&self, out: &mut impl Write) -> io::Result<()>;
    fn bytes(&self) -> usize {
        0
    }
}

macro_rules! number {
    ($ty:ty, $column:ty) => {
        impl Cell for $ty {
            type Storage = $column;
            fn value(&self) -> Option<<Self::Storage as Column>::Item<'_>> {
                (*self).into()
            }
            fn csv(&self, out: &mut impl Write) -> io::Result<()> {
                if let Some(n) = self.value() {
                    write!(out, "{n}")?;
                }
                Ok(())
            }
        }
    };
}

number!(u32, U32);
number!(u64, U64);
number!(i32, I32);
number!(f64, Numbers<Float64Type>);
number!(bool, Flags);
number!(Option<u32>, OptU32);
number!(Option<f64>, OptF64);
number!(Option<bool>, Flags<true>);

impl Cell for Option<String> {
    type Storage = OptText;
    fn value(&self) -> Option<&str> {
        self.as_deref()
    }
    fn bytes(&self) -> usize {
        self.as_ref().map_or(0, String::len)
    }
    fn csv(&self, out: &mut impl Write) -> io::Result<()> {
        // Always quote present text, including empty strings. Null is unquoted.
        if let Some(s) = self {
            out.write_all(b"\"")?;
            let mut pieces = s.split('"');
            out.write_all(pieces.next().unwrap_or_default().as_bytes())?;
            for part in pieces {
                out.write_all(b"\"\"")?;
                out.write_all(part.as_bytes())?;
            }
            out.write_all(b"\"")?;
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SpikeKind {
    Planted,
    Defused,
    Exploded,
}

impl SpikeKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Planted => "planted",
            Self::Defused => "defused",
            Self::Exploded => "exploded",
        }
    }

    pub(crate) fn event(self) -> &'static str {
        match self {
            Self::Planted => "spike_planted",
            Self::Defused => "spike_defused",
            Self::Exploded => "spike_exploded",
        }
    }
}

impl Cell for SpikeKind {
    type Storage = Text;
    fn value(&self) -> Option<&str> {
        Some(self.as_str())
    }
    fn csv(&self, out: &mut impl Write) -> io::Result<()> {
        out.write_all(self.as_str().as_bytes())
    }
    fn bytes(&self) -> usize {
        self.as_str().len()
    }
}

pub(super) trait CsvRow {
    fn write_csv(&self, out: &mut impl Write) -> io::Result<()>;
}

macro_rules! table {
    (@csv $row:ident, $out:ident, $head:ident $(, $tail:ident)*) => {{
        $row.$head.csv($out)?;
        $(
            $out.write_all(b",")?;
            $row.$tail.csv($out)?;
        )*
        $out.write_all(b"\n")
    }};
    ($table:ident, $row:ident, $name:literal, { $($field:ident : $ty:ty),+ $(,)? }) => {
        #[derive(Clone, Debug, PartialEq, Serialize)]
        pub struct $row { $(pub $field: $ty),+ }

        impl CsvRow for $row {
            fn write_csv(&self, out: &mut impl Write) -> io::Result<()> {
                table!(@csv self, out, $($field),+)
            }
        }

        pub struct $table { $($field: <$ty as Cell>::Storage),+ }

        impl Layout<$row> for $table {
            fn fields() -> Vec<Field> {
                vec![$(<$ty as Cell>::Storage::field(stringify!($field))),+]
            }
            fn allocate(rows: usize) -> Self {
                Self { $($field: <$ty as Cell>::Storage::allocate(rows)),+ }
            }
            fn check<'a>(rows: impl Iterator<Item=&'a $row> + Clone) -> Result<()> {
                $(<$ty as Cell>::Storage::check(rows.clone().map(|r| r.$field.value()))?;)+
                Ok(())
            }
            fn append(&mut self, row: &$row) -> Result<()> {
                $(self.$field.push(row.$field.value())?;)+
                Ok(())
            }
            fn drain(&mut self, arrays: &mut Vec<ArrayRef>) -> Result<()> {
                $(arrays.push(self.$field.take()?);)+
                Ok(())
            }
            fn recycle(&mut self, arrays: &mut impl Iterator<Item=ArrayRef>) {
                $(self.$field.recycle(arrays.next().expect("same analytics schema"));)+
            }
        }

        impl Table for $table {
            type Row = $row;
            const FILE_NAME: &'static str = concat!($name, ".parquet");
            const DEFAULT_ROW_GROUP_SIZE: usize = 65_536;
            const MAX_BUFFERED_BYTES: usize = 8 << 20;
            const DICTIONARY_COLUMNS: &'static [&'static str] = &[];
            fn schema() -> SchemaRef {
                static SCHEMA: LazyLock<SchemaRef> = LazyLock::new(|| Arc::new(Schema::new($table::fields())));
                Arc::clone(&SCHEMA)
            }
            fn initial_capacity(rows: usize) -> usize { rows.min(256) }
            fn retained_bytes(row: &$row) -> usize {
                0usize$(.saturating_add(row.$field.bytes()))+
            }
        }
    };
}

table!(Players, Player, "players", {
    player_id: u32, team: Option<String>, agent: Option<String>, player_state_net_guid: Option<u32>,
});
table!(Rounds, Round, "rounds", {
    round_number: u32, source_number: Option<u32>, start_ms: u32, end_ms: u64,
    live_ms: Option<u32>, post_ms: Option<u32>, attack: Option<String>,
    winner: Option<String>, result: Option<String>, score_award: Option<bool>,
});
table!(Kills, Kill, "kills", {
    time_ms: u32, round_number: Option<u32>, killer_id: Option<u32>, victim_id: Option<u32>,
    weapon: Option<String>, hit_region: Option<String>, wallbang: Option<bool>, zoomed: Option<bool>,
    x: Option<f64>, y: Option<f64>, z: Option<f64>,
});
table!(DamageTable, Damage, "damage", {
    time_ms: u32, round_number: Option<u32>, attacker_id: Option<u32>, victim_id: u32,
    amount: f64, taken: Option<f64>, credit_id: Option<u32>, lethal: bool,
    weapon: Option<String>, hit_region: Option<String>, wallbang: Option<bool>, zoomed: Option<bool>,
    x: Option<f64>, y: Option<f64>, z: Option<f64>,
});
table!(Shots, Shot, "shots", {
    time_ms: u32, round_number: Option<u32>, player_id: Option<u32>, weapon: Option<String>,
    projectile_count: u32, ammo: Option<u32>, burst: Option<u32>,
    x: Option<f64>, y: Option<f64>, z: Option<f64>,
    vector_x: Option<f64>, vector_y: Option<f64>, vector_z: Option<f64>,
});
table!(EconomyTable, Economy, "economy", {
    time_ms: u32, round_number: Option<u32>, player_id: u32, credits: i32,
});
table!(SpikeEvents, SpikeEvent, "spike_events", {
    time_ms: u32, round_number: Option<u32>, player_id: Option<u32>, kind: SpikeKind,
    site: Option<String>, x: Option<f64>, y: Option<f64>, z: Option<f64>,
});
table!(Ticks, Tick, "ticks", {
    time_ms: u32, round_number: Option<u32>, player_id: u32,
    x: f64, y: f64, z: f64, yaw: f64, pitch: f64,
});

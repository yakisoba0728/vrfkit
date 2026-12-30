#![forbid(unsafe_code)]

//! Check packet storage while rows are borrowed, then check the sizes of
//! the retained projection and its serialized representation separately.

use super::{Failure, MAX_EVENTS, MAX_MOVES, MAX_OUTPUT_BYTES, MAX_ROUNDS, Phase};
use crate::{Bundle, model::Timeline, projection::View};
use std::{
    io::{self, Read, Seek, Write},
    mem::size_of_val,
};
use vrf_engine::{ReadOptions, ReplayEvent, ReplayRecords, ReplaySummary, SchemaLimits};

const MAX_PACKETS: u32 = 2_000_000;
const MAX_FIELDS: u64 = 8_000_000;
const MAX_ACTORS: u64 = 1_000_000;
const MAX_PLAYERS: usize = 64;
const MAX_BINDINGS: usize = 16_384;
const MAX_BOUNDARIES: usize = 65_536;
const MAX_STATES: usize = 128_000;
const MAX_LOADOUTS: usize = 16_384;

#[derive(Default, PartialEq)]
struct Counts {
    fields: u64,
    actors: u64,
    movements: u64,
}

impl Counts {
    fn accept(&mut self, batch: ReplayRecords<'_>) -> Result<(), Failure> {
        self.fields += batch.fields.len() as u64;
        self.actors += batch.actors.len() as u64;
        self.movements += batch.movement.len() as u64;
        if self.fields > MAX_FIELDS
            || self.actors > MAX_ACTORS
            || self.movements > MAX_MOVES as u64
            || batch
                .fields
                .last()
                .is_some_and(|r| r.packet_id >= MAX_PACKETS)
            || batch
                .actors
                .last()
                .is_some_and(|r| r.packet_id >= MAX_PACKETS)
            || batch
                .movement
                .last()
                .is_some_and(|r| r.packet_id >= MAX_PACKETS)
        {
            return Err(Failure::Budget);
        }

        let fields = batch
            .fields
            .iter()
            .map(|r| r.variable_bytes())
            .fold(size_of_val(batch.fields), usize::saturating_add);
        let other = [
            size_of_val(batch.actors),
            size_of_val(batch.movement),
            size_of_val(batch.movement_provenance),
            size_of_val(batch.partials),
            size_of_val(batch.wire_values.unwrap_or_default()),
        ]
        .into_iter()
        .chain(batch.actors.iter().map(|a| a.variable_bytes()))
        .chain(batch.partials.iter().map(|p| p.raw_bits.len()))
        .fold(0, usize::saturating_add);
        if fields > 8 << 20 || other > 4 << 20 {
            return Err(Failure::Budget);
        }
        Ok(())
    }

    fn verify(self, summary: &ReplaySummary) -> Result<(), Failure> {
        if summary.packets > MAX_PACKETS
            || summary.network.partial_resource_limit_failures != 0
            || summary.network.channel_state_limit_failures != 0
        {
            return Err(Failure::Budget);
        }
        let rows = Self {
            fields: summary.field_rows,
            actors: summary.actor_rows,
            movements: summary.movement_rows,
        };
        if self != rows {
            return Err(Failure::Read);
        }
        Ok(())
    }
}

pub(super) fn traverse(
    input: &mut (impl Read + Seek),
    total: u32,
    phase: Phase,
    options: ReadOptions,
    progress: &mut impl FnMut(Phase, u32, u32) -> Result<(), Failure>,
    mut receive: impl FnMut(ReplayEvent<'_>) -> Result<(), Failure>,
) -> Result<ReplaySummary, Failure> {
    progress(phase, 0, total)?;
    let limits = SchemaLimits::default()
        .with_max_field_slots(262_144)
        .with_max_groups(2048)
        .with_max_guids(131_072)
        .with_max_lookup_rebuilds(128)
        .with_max_retained_string_bytes(16 << 20);
    let mut counts = Counts::default();
    let summary = vrf_engine::browser::read(
        input,
        total,
        options.with_schema_limits(limits),
        |event| {
            if let ReplayEvent::Records(rows) = &event {
                counts.accept(*rows)?;
            }
            receive(event)
        },
        |done| progress(phase, done, total),
    )?;
    counts.verify(&summary)?;
    Ok(summary)
}

pub(super) fn before_motion(view: &View) -> Result<(), Failure> {
    let rounds = &view.game.rounds;
    if view.players.rows.len() > MAX_PLAYERS
        || view.players.bodies.len() > MAX_BINDINGS
        || rounds.starts.len() > MAX_ROUNDS
        || rounds.played.len() > MAX_ROUNDS
        || view.boundaries().nth(MAX_BOUNDARIES).is_some()
    {
        return Err(Failure::Budget);
    }
    Ok(())
}

pub(super) fn after_motion(timeline: &Timeline) -> Result<(), Failure> {
    if timeline.rounds.len() > MAX_ROUNDS
        || timeline.states.len() > MAX_STATES
        || timeline.events.len() > MAX_EVENTS
        || timeline
            .rounds
            .iter()
            .map(|r| r.loadouts.len())
            .sum::<usize>()
            > MAX_LOADOUTS
    {
        return Err(Failure::Budget);
    }
    Ok(())
}

#[derive(Default)]
struct Size(u32);

impl Write for Size {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > (MAX_OUTPUT_BYTES - self.0) as usize {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        self.0 += bytes.len() as u32;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(super) fn measure(bundle: &Bundle) -> Result<u32, Failure> {
    let mut size = Size::default();
    bundle
        .write_json(&mut size)
        .map_err(|error| match error.io_error_kind() {
            Some(io::ErrorKind::FileTooLarge) => Failure::OutputLimit,
            _ => Failure::Serialize,
        })?;
    Ok(size.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::motion::tests::movement;

    #[test]
    fn byte_budget_is_inclusive_and_never_wraps() {
        let mut size = Size(MAX_OUTPUT_BYTES - 2);
        size.write_all(b"{}").unwrap();
        assert_eq!(size.0, MAX_OUTPUT_BYTES);
        assert_eq!(
            size.write(b"x").unwrap_err().kind(),
            io::ErrorKind::FileTooLarge
        );
        assert_eq!(size.0, MAX_OUTPUT_BYTES);
        assert_eq!(size.write(b"").unwrap(), 0);
    }

    #[test]
    fn oversized_json_returns_the_output_code_during_the_count_pass() {
        use crate::model::{Change, State};
        use vrf_testkit::{Build, movement::viewer_replay};

        let input = viewer_replay(Build::V1210);
        let mut bundle = crate::Options::default().read(&input).unwrap().value;
        let label = std::str::from_utf8(&[b'A'; 4096]).unwrap();
        // Share the label to exercise the complete serializer without
        // allocating a 32 MiB input string or output buffer.
        bundle.states = (0..MAX_OUTPUT_BYTES / label.len() as u32)
            .map(|t| State {
                t,
                p: 1,
                change: Change::Weapon(Some(label)),
                order: t.into(),
            })
            .collect();
        assert_eq!(measure(&bundle), Err(Failure::OutputLimit));
    }

    #[test]
    fn all_timeline_limits_are_inclusive_and_independent() {
        use crate::model::{Activity, Change, Loadout, Round};

        let mut data = Timeline::default();
        for _ in 0..MAX_ROUNDS {
            data.rounds.push(Round::default());
        }
        let loadout = || Loadout {
            p: 1,
            primary: None,
            sidearm: None,
            armor_type: None,
        };
        for round in &mut data.rounds {
            round
                .loadouts
                .resize_with(MAX_LOADOUTS / MAX_ROUNDS, loadout);
        }
        for t in 0..MAX_STATES as u32 {
            data.state(t, 0, 1, Change::Ult(0));
        }
        for t in 0..MAX_EVENTS as u32 {
            data.emit(t, 0, None, Activity::Switch);
        }
        after_motion(&data).unwrap();
        data.rounds.push(Round::default());
        assert_eq!(after_motion(&data), Err(Failure::Budget));
        data.rounds.pop();
        data.rounds[0].loadouts.push(loadout());
        assert_eq!(after_motion(&data), Err(Failure::Budget));
        data.rounds[0].loadouts.pop();
        data.state(0, 0, 1, Change::Ult(0));
        assert_eq!(after_motion(&data), Err(Failure::Budget));
        data.states.pop();
        data.emit(0, 0, None, Activity::Switch);
        assert_eq!(after_motion(&data), Err(Failure::Budget));
    }

    #[test]
    fn reject_excess_packet_numbers_and_row_totals_on_admission() {
        let mut counts = Counts {
            fields: 0,
            actors: 0,
            movements: MAX_MOVES as u64 - 1,
        };
        let ordinary = [movement(10, MAX_PACKETS - 1, 2, 1.0)];
        let mut batch = ReplayRecords {
            movement: &ordinary,
            ..ReplayRecords::default()
        };
        counts.accept(batch).unwrap();
        assert_eq!(counts.accept(batch), Err(Failure::Budget));
        let excess = [movement(10, MAX_PACKETS, 2, 1.0)];
        batch.movement = &excess;
        assert_eq!(Counts::default().accept(batch), Err(Failure::Budget));
    }
}

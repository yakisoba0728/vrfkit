#![forbid(unsafe_code)]

use super::{Beep, Bomb, Call, Clock, Event, History, State, Value, Write, windows};
use crate::{
    RecordProvenance,
    actors::Actors,
    counters::{Position, declared},
    groups::STATE,
    rpc,
    spike_summary::{BOMB, CALL},
};
use std::collections::BTreeMap;
use vrf_decode::wire::health;
use vrf_engine::ReplayRecords;
use vrf_records::{CLASS_NET_CACHE_SUFFIX, FieldRecord, PacketSchema};

const CACHE: &str = "/Game/GameModes/Bomb/TimedBomb.TimedBomb_C_ClassNetCache";
const BEEP: &str = "/Game/GameModes/Bomb/PlantedBomb.PlantedBomb_C:MulticastBeep";
const BOT: &str =
    "/Game/Characters/AggroBot/S0/Ability_Q/Pawn_Aggrobot_SeekerNade.Pawn_Aggrobot_SeekerNade_C";

fn character(actors: &Actors, row: &FieldRecord, nullable: bool) -> Option<u32> {
    let id = health::field_guid(row).ok()?;
    if id == 0 && nullable {
        return Some(id);
    }
    let pawn = actors.get(id)?;
    (pawn.active(RecordProvenance::of(row))
        && (pawn.class.ends_with("_PC_C") || pawn.class.as_ref() == BOT))
        .then_some(id)
}

fn property(actors: &Actors, schema: PacketSchema<'_>, row: &FieldRecord) -> Option<Value> {
    let valid = |name, crc| declared(schema, row, row.handle, name, crc);
    match row.handle {
        17 if valid("BombHasBeenDefused", 3_575_627_530) => {
            Some(Value::CompletionFlag(health::field_bool(row).ok()?))
        }
        18 if valid("BombDefuseState", 1_734_112_453) => {
            let states = [State::Idle, State::Defusing, State::Completed];
            Some(Value::State(
                *states.get(usize::from(rpc::raw_byte(row, 2)?))?,
            ))
        }
        19 if valid("CurrentDefuser", 199_454_979) => {
            Some(Value::Defuser(character(actors, row, true)?))
        }
        20 if valid("DefuseProgress", 195_753_536) => Some(Value::Progress(rpc::double(row)?)),
        22 if valid("CurrentDefuseSection", 899_085_191) => {
            let section = health::field_int(row).ok()?;
            (1..=2)
                .contains(&section)
                .then_some(Value::Section(section as u8))
        }
        _ => None,
    }
}

pub(crate) fn call(
    actors: &Actors,
    batch: ReplayRecords<'_>,
    i: usize,
    ordinal: u64,
) -> Option<Call> {
    let row = batch.fields.get(i)?;
    let (name, crc) = match row.handle {
        1 => ("BombDefuseCheckpointReachedRPC", 1_958_841_084),
        2 => ("BombDefusedRPC", 1_471_924_892),
        4 => ("BombDefuseStartRPC", 1_686_851_053),
        5 => ("BombDefuseStopRPC", 3_965_614_756),
        _ => return None,
    };
    let object = row.object_net_guid?;
    let schema = batch.schema;
    if object == 0
        || object % 2 != 0
        || object == row.actor_net_guid
        || vrf_decode::canonical_group(actors.class_at(row)?) != STATE
        || schema.guid(object)? != ("Comp_BombEvents", Some(row.actor_net_guid))
        || schema.field(CALL, row.handle)? != (name, crc)
    {
        return None;
    }
    let path = format!("{}:{name}", CALL.strip_suffix(CLASS_NET_CACHE_SUFFIX)?);
    let argument = |r, slot, name, crc| rpc::argument(schema, r, &path, slot, name, crc);
    let event = match row.handle {
        5 if row.field_name.as_deref() == Some(name)
            && row.compatible_checksum.is_none()
            && row.bit_count == 0
            && row.raw_bits.as_deref().is_none_or(<[u8]>::is_empty)
            && row.value.is_none() =>
        {
            Event::Stop
        }
        2 if argument(row, 0, "DefusingCharacter", 2_403_630_779) => {
            Event::Defused(character(actors, row, false)?)
        }
        4 if argument(row, 0, "Defuser", 1_324_040_165) => {
            Event::Start(character(actors, row, false)?)
        }
        1 if argument(row, 0, "Defuser", 1_324_040_165) => {
            let character = character(actors, row, false)?;
            let number = batch.fields.get(i + 1)?;
            let amount = batch.fields.get(i + 2)?;
            if !rpc::same(row, number)
                || !rpc::same(row, amount)
                || !argument(number, 1, "CheckpointNumber", 4_019_761_052)
                || !argument(amount, 2, "Progress", 1_974_666_688)
                || health::field_int(number).ok()? != 1
            {
                return None;
            }
            let progress = rpc::double(amount)?;
            if progress <= 0. {
                return None;
            }
            Event::Checkpoint {
                character,
                progress,
            }
        }
        _ => return None,
    };
    let last_row = ordinal + if row.handle == 1 { 2 } else { 0 };
    Some(Call {
        first: Position::new(row, ordinal),
        last_row,
        event,
    })
}

#[derive(Default)]
struct Samples {
    last: Option<Position>,
    clock: Option<Clock>,
    last_beep: Option<u32>,
    waiting: Vec<usize>,
}
#[derive(Default)]
pub(crate) struct Builder {
    saved_only: bool,
    clocks: BTreeMap<Bomb, Samples>,
    history: History,
}
impl Builder {
    pub fn snapshot() -> Self {
        Self {
            saved_only: true,
            ..Self::default()
        }
    }
    pub fn saved(self) -> (Vec<Write>, Vec<Clock>, Vec<u64>) {
        (
            self.history.writes,
            self.history.clocks,
            self.history.refused,
        )
    }
    pub fn finish(mut self) -> History {
        self.history.windows = windows::build(&self.history.writes, &self.history.calls);
        self.history
    }
    pub fn observe(&mut self, actors: &Actors, batch: ReplayRecords<'_>, first: u64) {
        let mut i = 0;
        while let Some(row) = batch.fields.get(i) {
            let ordinal = first + i as u64;
            match (row.group_path.as_ref(), row.handle) {
                (CALL, 1 | 2 | 4 | 5) if !self.saved_only => {
                    if let Some(entry) = call(actors, batch, i, ordinal) {
                        self.history.calls.push(entry);
                        i += (entry.last_row - ordinal) as usize;
                    } else {
                        self.history.refused.push(ordinal)
                    }
                }
                (BOMB, 15 | 17..=20 | 22) | (CACHE, 1)
                    if !self.saved_only || row.group_path.as_ref() == BOMB =>
                {
                    if self
                        .observe_bomb(actors, batch.schema, row, ordinal)
                        .is_none()
                    {
                        self.history.refused.push(ordinal)
                    }
                }
                _ => {}
            }
            i += 1;
        }
    }
    fn observe_bomb(
        &mut self,
        actors: &Actors,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        ordinal: u64,
    ) -> Option<()> {
        if row.object_net_guid.is_some() || actors.class_at(row)? != BOMB {
            return None;
        }
        let bomb = Bomb {
            net_guid: row.actor_net_guid,
            opening: actors.get(row.actor_net_guid)?.opened.ordinal,
        };
        let position = Position::new(row, ordinal);
        if !matches!(row.handle, 1 | 15) {
            self.history.writes.push(Write {
                bomb,
                position,
                value: property(actors, schema, row)?,
            });
            return Some(());
        }
        let state = self.clocks.entry(bomb).or_default();
        if state.last.is_some_and(|p| !p.precedes(position)) {
            return None;
        }
        state.last = Some(position);
        if row.handle == 15 {
            if !declared(schema, row, 15, "TimeRemainingToExplode", 513_457_490) {
                return None;
            }
            let sample = Clock {
                bomb,
                position,
                remaining_s: rpc::double(row)?,
            };
            for i in state.waiting.drain(..) {
                self.history.beeps[i].next_clock = Some(sample)
            }
            state.clock = Some(sample);
            self.history.clocks.push(sample);
        } else {
            if rpc::route(actors, schema, row, "MulticastBeep", 3_522_596_993)? != BOMB {
                return None;
            }
            let state_code = if row.field_name.as_deref() == Some("MulticastBeep")
                && row.compatible_checksum.is_none()
                && row.bit_count == 9
                && row.raw_bits.as_deref() == Some(&[0, 0])
                && row.value.is_none()
            {
                None
            } else if rpc::argument(schema, row, BEEP, 0, "BombTickState", 1_266_963_872) {
                Some(rpc::raw_byte(row, 3)?)
            } else {
                return None;
            };
            let previous_gap_ms = state
                .last_beep
                .replace(row.time_ms)
                .map(|t| row.time_ms - t);
            state.waiting.push(self.history.beeps.len());
            self.history.beeps.push(Beep {
                bomb,
                position,
                state_code,
                previous_gap_ms,
                prior_clock: state.clock,
                next_clock: None,
            });
        }
        Some(())
    }
}

//! Explicit timed-bomb state and independent defuse calls. The call, flag
//! and beep clock never substitute for a missing state transition. V1 tap
//! estimates and round summaries are unaffected.
use super::{BOMB, CALL};
use crate::gameplay::{
    RecordProvenance,
    actors::Actors,
    counters::{Position, declared},
    review::rpc,
};
use crate::{FieldRecord, ReplayRecords, groups::BOMB_GAME_STATE, wire::health};
use std::collections::BTreeMap;

const CACHE: &str = "/Game/GameModes/Bomb/TimedBomb.TimedBomb_C_ClassNetCache";
const BEEP_PARAMS: &str = "/Game/GameModes/Bomb/PlantedBomb.PlantedBomb_C:MulticastBeep";
const BOT: &str =
    "/Game/Characters/AggroBot/S0/Ability_Q/Pawn_Aggrobot_SeekerNade.Pawn_Aggrobot_SeekerNade_C";

/// Dynamic GUID plus its physical actor opening.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Bomb {
    pub net_guid: u32,
    pub opening: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Idle,
    Defusing,
    Completed,
}

#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum Value {
    State(State),
    Defuser(u32),
    Progress(f64),
    Section(u8),
    CompletionFlag(bool),
}

#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct Write {
    pub bomb: Bomb,
    pub position: Position,
    pub value: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum End {
    Cancelled,
    Completed,
    Superseded,
    Censored,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Window {
    pub bomb: Bomb,
    /// Indices into [`History::writes`]. A completion may lack a start.
    pub start: Option<usize>,
    pub end: Option<usize>,
    pub outcome: End,
    pub character: Option<u32>,
    pub conflict: bool,
    /// A unique flag in the completion packet, with its original value.
    pub completion_flag: Option<usize>,
    /// Index in [`History::calls`], unique in both directions.
    pub completion_call: Option<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum Event {
    Start(u32),
    Stop,
    Checkpoint { character: u32, progress: f64 },
    Defused(u32),
}

#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct Call {
    pub first: Position,
    pub last_row: u64,
    pub event: Event,
}

#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct Clock {
    pub bomb: Bomb,
    pub position: Position,
    pub remaining_s: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct Beep {
    pub bomb: Bomb,
    pub position: Position,
    /// None is an omitted argument, distinct from Some(0).
    pub state_code: Option<u8>,
    pub previous_gap_ms: Option<u32>,
    pub prior_clock: Option<Clock>,
    pub next_clock: Option<Clock>,
}

impl Beep {
    #[must_use]
    pub fn nearest(&self) -> Option<Clock> {
        [self.prior_clock, self.next_clock]
            .into_iter()
            .flatten()
            .min_by_key(|c| {
                c.position
                    .source
                    .time_ms
                    .abs_diff(self.position.source.time_ms)
            })
    }

    /// Compare only with a strictly prior clock. No countdown is generated.
    #[must_use]
    pub fn band_agrees(&self) -> Option<bool> {
        let state = match self.state_code {
            None => 0,
            Some(n @ 1..=4) => n,
            _ => return None,
        };
        let prior = self.prior_clock?;
        let band = [20.0, 10.0, 5.0, 0.9]
            .into_iter()
            .filter(|&cut| prior.remaining_s <= cut)
            .count();
        Some(band == usize::from(state))
    }
}

#[derive(Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct History {
    pub writes: Vec<Write>,
    pub calls: Vec<Call>,
    pub windows: Vec<Window>,
    pub clocks: Vec<Clock>,
    pub beeps: Vec<Beep>,
    pub refused: Vec<u64>,
}

impl History {
    pub fn for_bomb(&self, bomb: Bomb) -> impl Iterator<Item = &Write> {
        self.writes.iter().filter(move |w| w.bomb == bomb)
    }
    pub fn windows_for(&self, bomb: Bomb) -> impl Iterator<Item = &Window> {
        self.windows.iter().filter(move |w| w.bomb == bomb)
    }

    pub fn beeps_for(&self, bomb: Bomb) -> impl Iterator<Item = &Beep> {
        self.beeps.iter().filter(move |b| b.bomb == bomb)
    }

    pub fn clocks_for(&self, bomb: Bomb) -> impl Iterator<Item = &Clock> {
        self.clocks.iter().filter(move |c| c.bomb == bomb)
    }

    /// Require both state edges and exclude the closing field. This does
    /// not extend a censored attempt or backdate an orphan completion.
    #[must_use]
    pub fn defusing_at(&self, bomb: Bomb, row: u64) -> Option<&Window> {
        self.windows_for(bomb).find(|w| {
            let at = |i| {
                self.writes
                    .get(i)
                    .map(|v: &Write| v.position.field_row_ordinal)
            };
            w.start.and_then(at).is_some_and(|start| start <= row)
                && w.end.and_then(at).is_some_and(|end| row < end)
        })
    }

    /// Explicit completion states, including those with no corroborating call.
    pub fn completions(&self) -> impl Iterator<Item = &Window> {
        self.windows.iter().filter(|w| w.outcome == End::Completed)
    }

    /// Restrict to a unique true flag and a unique call naming this character.
    pub fn confirmed_completions(&self) -> impl Iterator<Item = &Window> {
        self.completions().filter(|w| {
            !w.conflict
                && w.character.is_some()
                && w.completion_flag
                    .and_then(|i| self.writes.get(i))
                    .is_some_and(|f| f.bomb == w.bomb && f.value == Value::CompletionFlag(true))
                && w.completion_call
                    .and_then(|i| self.calls.get(i))
                    .is_some_and(
                        |c| matches!(c.event, Event::Defused(who) if Some(who) == w.character),
                    )
        })
    }
}

fn double(row: &FieldRecord) -> Option<f64> {
    let raw = row.raw_bits.as_deref()?;
    let value = f64::from_le_bytes(raw.try_into().ok()?);
    (row.bit_count == 64
        && value.is_finite()
        && (row.value.is_none()
            || row
                .value_f64()
                .is_some_and(|v| v.to_bits() == value.to_bits())))
    .then_some(value)
}

fn pawn(actors: &Actors, row: &FieldRecord, nullable: bool) -> Option<u32> {
    let id = health::field_guid(row).ok()?;
    if id == 0 && nullable {
        return Some(0);
    }
    let actor = actors.get(id)?;
    (actor.active(RecordProvenance::of(row))
        && (actor.class.ends_with("_PC_C") || actor.class.as_ref() == BOT))
        .then_some(id)
}

fn property(actors: &Actors, batch: ReplayRecords<'_>, row: &FieldRecord) -> Option<Value> {
    let (name, crc) = match row.handle {
        17 => ("BombHasBeenDefused", 3575627530),
        18 => ("BombDefuseState", 1734112453),
        19 => ("CurrentDefuser", 199454979),
        20 => ("DefuseProgress", 195753536),
        22 => ("CurrentDefuseSection", 899085191),
        _ => return None,
    };
    if !declared(batch.schema, row, row.handle, name, crc) {
        return None;
    }
    Some(match row.handle {
        17 => Value::CompletionFlag(health::field_bool(row).ok()?),
        18 => Value::State(match rpc::raw_byte(row, 2)? {
            0 => State::Idle,
            1 => State::Defusing,
            2 => State::Completed,
            _ => return None,
        }),
        19 => Value::Defuser(pawn(actors, row, true)?),
        20 => Value::Progress(double(row)?),
        22 => Value::Section(match health::field_int(row).ok()? {
            1 => 1,
            2 => 2,
            _ => return None,
        }),
        _ => return None,
    })
}

pub(in crate::gameplay) fn call(
    actors: &Actors,
    batch: ReplayRecords<'_>,
    i: usize,
    ordinal: u64,
) -> Option<Call> {
    let row = &batch.fields[i];
    let (name, crc) = match row.handle {
        1 => ("BombDefuseCheckpointReachedRPC", 1958841084),
        2 => ("BombDefusedRPC", 1471924892),
        4 => ("BombDefuseStartRPC", 1686851053),
        5 => ("BombDefuseStopRPC", 3965614756),
        _ => return None,
    };
    let object = row.object_net_guid?;
    if object == 0
        || object & 1 != 0
        || object == row.actor_net_guid
        || vrf_decode::canonical_group(actors.class_at(row)?) != BOMB_GAME_STATE
        || batch.schema.guid(object) != Some(("Comp_BombEvents", Some(row.actor_net_guid)))
        || batch.schema.field(CALL, row.handle) != Some((name, crc))
    {
        return None;
    }
    let path = format!("{}:{name}", CALL.strip_suffix("_ClassNetCache")?);
    let mut last_row = ordinal;
    let event = if row.handle == 5 {
        if row.field_name.as_deref() != Some(name)
            || row.compatible_checksum.is_some()
            || row.bit_count != 0
            || row.raw_bits.as_deref().is_some_and(|r| !r.is_empty())
            || !row.value.is_none()
        {
            return None;
        }
        Event::Stop
    } else if row.handle == 2 {
        if !rpc::argument(batch.schema, row, &path, 0, "DefusingCharacter", 2403630779) {
            return None;
        }
        Event::Defused(pawn(actors, row, false)?)
    } else {
        if !rpc::argument(batch.schema, row, &path, 0, "Defuser", 1324040165) {
            return None;
        }
        let character = pawn(actors, row, false)?;
        if row.handle == 4 {
            Event::Start(character)
        } else {
            let n = batch.fields.get(i + 1)?;
            let progress = batch.fields.get(i + 2)?;
            if !rpc::same(row, n)
                || !rpc::same(row, progress)
                || !rpc::argument(batch.schema, n, &path, 1, "CheckpointNumber", 4019761052)
                || !rpc::argument(batch.schema, progress, &path, 2, "Progress", 1974666688)
                || health::field_int(n).ok()? != 1
            {
                return None;
            }
            let progress = double(progress)?;
            if progress <= 0.0 {
                return None;
            }
            last_row += 2;
            Event::Checkpoint {
                character,
                progress,
            }
        }
    };
    Some(Call {
        first: Position::new(row, ordinal),
        last_row,
        event,
    })
}

#[derive(Default)]
struct Bracket {
    last: Option<Position>,
    clock: Option<Clock>,
    beep: Option<u32>,
    pending: Vec<usize>,
}

#[derive(Default)]
pub(in crate::gameplay) struct Builder {
    properties_only: bool,
    brackets: BTreeMap<Bomb, Bracket>,
    history: History,
}

impl Builder {
    /// Checkpoint properties have no RPC sequence or beep cadence.
    pub(in crate::gameplay) fn snapshot() -> Self {
        Self {
            properties_only: true,
            ..Self::default()
        }
    }

    pub fn observe(&mut self, actors: &Actors, batch: ReplayRecords<'_>, first: u64) {
        let mut next = 0;
        for (i, row) in batch.fields.iter().enumerate() {
            if i < next || self.properties_only && row.group_path.as_ref() != BOMB {
                continue;
            }
            let ordinal = first + i as u64;
            match (row.group_path.as_ref(), row.handle) {
                (CALL, 1 | 2 | 4 | 5) => {
                    if let Some(call) = call(actors, batch, i, ordinal) {
                        next = i + 1 + (call.last_row - ordinal) as usize;
                        self.history.calls.push(call);
                    } else {
                        self.history.refused.push(ordinal);
                    }
                }
                (BOMB, 15 | 17..=20 | 22) | (CACHE, 1) => {
                    if self.bomb(actors, batch, row, ordinal).is_none() {
                        self.history.refused.push(ordinal);
                    }
                }
                _ => {}
            }
        }
    }

    fn bomb(
        &mut self,
        actors: &Actors,
        batch: ReplayRecords<'_>,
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
        let state = self.brackets.entry(bomb).or_default();
        if row.handle == 1 || row.handle == 15 {
            if state.last.is_some_and(|p| !p.precedes(position)) {
                return None;
            }
            state.last = Some(position);
        }
        match row.handle {
            1 => {
                if rpc::route(actors, batch.schema, row, "MulticastBeep", 3522596993)? != BOMB {
                    return None;
                }
                let state_code = if row.field_name.as_deref() == Some("MulticastBeep")
                    && row.compatible_checksum.is_none()
                    && row.bit_count == 9
                    && row.raw_bits.as_deref() == Some(&[0, 0])
                    && row.value.is_none()
                {
                    None
                } else {
                    if !rpc::argument(
                        batch.schema,
                        row,
                        BEEP_PARAMS,
                        0,
                        "BombTickState",
                        1266963872,
                    ) {
                        return None;
                    }
                    Some(rpc::raw_byte(row, 3)?)
                };
                state.pending.push(self.history.beeps.len());
                let previous_gap_ms = state.beep.map(|ms| row.time_ms - ms);
                state.beep = Some(row.time_ms);
                self.history.beeps.push(Beep {
                    bomb,
                    position,
                    state_code,
                    previous_gap_ms,
                    prior_clock: state.clock,
                    next_clock: None,
                });
            }
            15 => {
                if !declared(batch.schema, row, 15, "TimeRemainingToExplode", 513457490) {
                    return None;
                }
                let sample = Clock {
                    bomb,
                    position,
                    remaining_s: double(row)?,
                };
                for i in state.pending.drain(..) {
                    self.history.beeps[i].next_clock = Some(sample);
                }
                self.history.clocks.push(sample);
                state.clock = Some(sample);
            }
            _ => self.history.writes.push(Write {
                bomb,
                position,
                value: property(actors, batch, row)?,
            }),
        }
        Some(())
    }

    pub(in crate::gameplay) fn saved(self) -> (Vec<Write>, Vec<Clock>, Vec<u64>) {
        (
            self.history.writes,
            self.history.clocks,
            self.history.refused,
        )
    }

    pub fn finish(mut self) -> History {
        self.history.windows = windows(&self.history.writes, &self.history.calls);
        self.history
    }
}

fn windows(writes: &[Write], calls: &[Call]) -> Vec<Window> {
    let mut previous = BTreeMap::new();
    let mut open = BTreeMap::<Bomb, usize>::new();
    let mut completed = BTreeMap::<Bomb, (u32, u32, usize)>::new();
    let mut completions = BTreeMap::<_, usize>::new();
    let mut result = Vec::<Window>::new();
    let mut flags = BTreeMap::new();
    for (i, w) in writes.iter().enumerate() {
        let bomb = w.bomb;
        let packet = w.position.source.packet_id;
        let ms = w.position.source.time_ms;
        match w.value {
            Value::CompletionFlag(_) => {
                flags
                    .entry((bomb, packet, ms))
                    .and_modify(|v| *v = None)
                    .or_insert(Some(i));
            }
            Value::Defuser(character) => {
                // A same-packet write may follow an orphan completion. Once
                // consumed it cannot identify a second attempt in that packet.
                previous.remove(&bomb);
                if character != 0 {
                    let current = open.get(&bomb).copied().or_else(|| {
                        let &(p, t, id) = completed.get(&bomb)?;
                        (packet == p && ms == t).then_some(id)
                    });
                    if let Some(id) = current {
                        let current = &mut result[id];
                        current.conflict |=
                            *current.character.get_or_insert(character) != character;
                    } else {
                        previous.insert(bomb, (packet, ms, character));
                    }
                }
            }
            Value::State(state) => {
                completed.remove(&bomb);
                let who = previous
                    .remove(&bomb)
                    .and_then(|(p, t, c)| (p == packet && t == ms).then_some(c));
                let prior = open.remove(&bomb);
                if let Some(id) = prior {
                    let window = &mut result[id];
                    window.end = Some(i);
                    window.outcome = match state {
                        State::Idle => End::Cancelled,
                        State::Completed => End::Completed,
                        State::Defusing => End::Superseded,
                    };
                }
                if state == State::Completed {
                    let id = prior.unwrap_or(result.len());
                    completed.insert(bomb, (packet, ms, id));
                    *completions.entry((bomb, packet, ms)).or_default() += 1;
                }
                let start = state == State::Defusing;
                if start || prior.is_none() && state == State::Completed {
                    if start {
                        open.insert(bomb, result.len());
                    }
                    result.push(Window {
                        bomb,
                        start: start.then_some(i),
                        end: (!start).then_some(i),
                        outcome: if start { End::Censored } else { End::Completed },
                        character: who,
                        conflict: false,
                        completion_flag: None,
                        completion_call: None,
                    });
                }
            }
            _ => {}
        }
    }
    let links = super::super::association::associate(
        result.iter().map(|w| {
            (w.outcome == End::Completed)
                .then_some(())
                .and_then(|()| Some((w.character?, writes[w.end?].position.source.time_ms)))
        }),
        calls.iter().map(|call| match call.event {
            Event::Defused(player) => Some((player, call.first.source.time_ms)),
            _ => None,
        }),
        0,
    );
    for (window, association) in result.iter_mut().zip(links.forward) {
        if window.outcome == End::Completed {
            if let Some(end) = window.end {
                let p = writes[end].position.source;
                let key = (window.bomb, p.packet_id, p.time_ms);
                if completions.get(&key) == Some(&1) {
                    window.completion_flag = flags.get(&key).copied().flatten();
                }
            }
            if !window.conflict {
                window.completion_call = association.index();
            }
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample(bomb: Bomb, i: u64, value: Value) -> Write {
        let row = crate::gameplay::tests::declaration(1, bomb.net_guid, 0);
        Write {
            bomb,
            position: Position::new(&row, i),
            value,
        }
    }
    #[test]
    fn windows_are_local_to_one_bomb_and_support_orphan_completions() {
        let bomb = Bomb {
            net_guid: 8,
            opening: 1,
        };
        let other = Bomb { opening: 5, ..bomb };
        let writes = [
            sample(bomb, 0, Value::Defuser(12)),
            sample(bomb, 1, Value::State(State::Defusing)),
            sample(other, 2, Value::State(State::Completed)),
            sample(bomb, 3, Value::State(State::Defusing)),
            sample(bomb, 4, Value::Defuser(16)),
            sample(bomb, 5, Value::Defuser(18)),
        ];
        let spans = windows(&writes, &[]);
        assert_eq!(spans.len(), 3);
        assert_eq!(spans[0].outcome, End::Superseded);
        assert_eq!(spans[0].character, Some(12));
        assert_eq!(spans[1].start, None);
        assert_eq!(spans[1].character, None);
        assert_eq!(spans[2].outcome, End::Censored);
        assert!(spans[2].conflict);
    }

    #[test]
    fn duplicate_calls_do_not_establish_completion_or_replace_state() {
        let bomb = Bomb {
            net_guid: 8,
            opening: 1,
        };
        let writes = [
            sample(bomb, 0, Value::Defuser(14)),
            sample(bomb, 1, Value::State(State::Completed)),
            sample(bomb, 2, Value::CompletionFlag(true)),
        ];
        let call = Call {
            first: writes[0].position,
            last_row: 0,
            event: Event::Defused(14),
        };
        assert_eq!(windows(&writes, &[call])[0].completion_call, Some(0));
        let window = &windows(&writes, &[call, call])[0];
        assert_eq!(window.completion_call, None);
        assert_eq!(window.completion_flag, Some(2));
        assert!(windows(&writes[2..], &[call]).is_empty());
    }

    #[test]
    fn a_late_defuser_requires_the_completion_packet_and_is_used_once() {
        let bomb = Bomb {
            net_guid: 8,
            opening: 1,
        };
        let writes = [
            sample(bomb, 0, Value::State(State::Completed)),
            sample(bomb, 1, Value::Defuser(12)),
            sample(bomb, 2, Value::State(State::Defusing)),
            sample(bomb, 3, Value::Defuser(20)),
            sample(bomb, 4, Value::State(State::Defusing)),
        ];
        let spans = windows(&writes, &[]);
        assert_eq!(spans[0].character, Some(12));
        assert_eq!(spans[1].character, Some(20));
        assert_eq!(spans[2].character, None);
        let mut late = writes;
        late[1].position.source.packet_id += 1;
        assert_eq!(windows(&late, &[])[0].character, None);
        let mut late = writes;
        late[1].position.source.time_ms += 1;
        assert_eq!(windows(&late, &[])[0].character, None);
    }

    #[test]
    fn duplicate_states_and_false_flags_cannot_confirm_a_completion() {
        let bomb = Bomb {
            net_guid: 8,
            opening: 1,
        };
        let mut writes = vec![
            sample(bomb, 0, Value::State(State::Completed)),
            sample(bomb, 1, Value::Defuser(14)),
            sample(bomb, 2, Value::CompletionFlag(true)),
        ];
        let calls = vec![Call {
            first: writes[0].position,
            last_row: 0,
            event: Event::Defused(14),
        }];
        let mut h = History {
            windows: windows(&writes, &calls),
            writes: writes.clone(),
            calls,
            ..History::default()
        };
        assert_eq!(h.confirmed_completions().count(), 1);
        h.writes[2].value = Value::CompletionFlag(false);
        assert_eq!(h.completions().count(), 1);
        assert_eq!(h.confirmed_completions().count(), 0);
        writes.push(sample(bomb, 3, Value::State(State::Completed)));
        assert!(
            windows(&writes, &h.calls)
                .iter()
                .all(|w| w.completion_flag.is_none())
        );
    }

    #[test]
    fn defusing_requires_a_bounded_interval_in_this_generation() {
        let bomb = Bomb {
            net_guid: 8,
            opening: 1,
        };
        let other = Bomb { opening: 2, ..bomb };
        let writes = vec![
            sample(bomb, 0, Value::Defuser(14)),
            sample(bomb, 1, Value::Defuser(0)),
            sample(bomb, 2, Value::State(State::Defusing)),
            sample(other, 3, Value::State(State::Defusing)),
            sample(bomb, 4, Value::State(State::Idle)),
        ];
        let h = History {
            windows: windows(&writes, &[]),
            writes,
            ..History::default()
        };
        assert!(h.defusing_at(bomb, 1).is_none());
        assert_eq!(h.defusing_at(bomb, 2).unwrap().character, None);
        assert!(h.defusing_at(bomb, 3).is_some());
        assert!(h.defusing_at(bomb, 4).is_none());
        assert!(h.defusing_at(other, 3).is_none());
        assert_eq!(h.windows_for(other).count(), 1);
    }

    #[test]
    fn omitted_tick_and_explicit_zero_are_distinct() {
        let bomb = Bomb {
            net_guid: 8,
            opening: 1,
        };
        let position = sample(bomb, 0, Value::Defuser(0)).position;
        let clock = Clock {
            bomb,
            position,
            remaining_s: 22.0,
        };
        let mut beep = Beep {
            bomb,
            position,
            state_code: None,
            prior_clock: Some(clock),
            next_clock: None,
            previous_gap_ms: None,
        };
        assert_eq!(beep.band_agrees(), Some(true));
        beep.state_code = Some(0);
        assert_eq!(beep.band_agrees(), None);
        beep.state_code = Some(1);
        assert_eq!(beep.band_agrees(), Some(false));
    }
}

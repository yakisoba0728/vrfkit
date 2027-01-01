#![forbid(unsafe_code)]

use crate::{
    MatchError, PlayedRound, RoundCounts, checked_location,
    identity::checked_guid,
    records::same_source,
    rounds::{Unique, locate},
};
use std::collections::BTreeMap;
use vrf_records::FieldRecord;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
#[repr(u8)]
pub enum PlantSite {
    A = 0,
    B = 1,
    C = 2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum SiteSource {
    TimedBomb,
    PlantRpc,
    Both,
    OmittedDefault,
}

#[derive(Debug, Clone, Default, PartialEq)]
#[non_exhaustive]
pub struct Spike {
    pub plant_ms: Option<u32>,
    pub defuse_ms: Option<u32>,
    pub explode_ms: Option<u32>,
    pub site: Option<(PlantSite, SiteSource)>,
    pub location: Option<[f64; 3]>,
    pub planter_guid: Option<u32>,
    pub defuser_guid: Option<u32>,
    pub plant_attempts: Option<u64>,
    pub plant_start_calls: Option<u64>,
    pub defuse_taps: Option<u64>,
    pub defuse_evidence: Option<DefuseEvidence>,
    pub defuse_reached_half: Option<bool>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct DefuseEvidence {
    pub defusing_writes: u64,
    pub start_stop: u64,
    pub stop_start: u64,
    pub ambiguous: u64,
}

impl DefuseEvidence {
    pub const fn total(&self) -> u64 {
        self.start_stop + self.stop_start + self.ambiguous + self.defusing_writes
    }
}

pub(crate) const BOMB: &str = "/Game/GameModes/Bomb/TimedBomb.TimedBomb_C";
pub(crate) const SITE: &str =
    "/Game/GameModes/Bomb/BombDestination.BombDestination_C_ClassNetCache";
pub(crate) const CALL: &str =
    "/Game/GameModes/Components/Comp_BombEvents.Comp_BombEvents_C_ClassNetCache";

#[derive(Clone, Copy)]
pub(crate) enum Signal {
    Plant,
    Defuse,
    Explosion,
    Site(PlantSite),
    Announced(PlantSite),
    Effect([f64; 3]),
    Location([f64; 3]),
    Planter(u32, bool),
    Defuser(u32),
    Half,
    Partial,
}

type Origin = (u32, Option<u32>, u32);
#[derive(Default)]
struct Tap {
    start_count: usize,
    start: Option<Origin>,
    after_stop: bool,
    stops: Vec<Origin>,
    writes: u64,
}

impl Tap {
    fn recovery(&self) -> bool {
        self.writes == 0
            && self.start_count == 1
            && self.start.is_some_and(|who| self.stops.contains(&who))
    }
}

#[derive(Default)]
pub(crate) struct Signals {
    pub events: Vec<(u32, Signal)>,
    by_packet: BTreeMap<(u32, u32), u64>,
    by_time: BTreeMap<u32, Tap>,
    defuse_observed: bool,
    sections_observed: bool,
}

const INVALID: MatchError = MatchError::Field("spike");

fn code(row: &FieldRecord, bits: u32) -> Result<u8, MatchError> {
    let n = row
        .value_i64()
        .filter(|n| (0..=2).contains(n))
        .ok_or(INVALID)? as u8;
    let expected = u32::from(n).to_le_bytes();
    if row.bit_count == bits
        && row.raw_bits.as_deref() == Some(&expected[..bits.div_ceil(8) as usize])
    {
        Ok(n)
    } else {
        Err(INVALID)
    }
}

fn site(row: &FieldRecord) -> Result<PlantSite, MatchError> {
    Ok([PlantSite::A, PlantSite::B, PlantSite::C][code(row, 2)? as usize])
}

#[derive(Clone, Copy)]
pub(crate) enum SpikeField {
    Site,
    State,
    Defuser,
    Section,
    Effect,
    DefuseStart,
    DefuseStop,
    Partial,
    Location,
    Planter,
    Announced,
    StartSite,
    StartPlanter,
}

impl SpikeField {
    fn declaration(self) -> (&'static str, u32, Option<u32>) {
        match self {
            Self::Site => (BOMB, 16, Some(1_767_712_565)),
            Self::State => (BOMB, 18, Some(1_734_112_453)),
            Self::Defuser => (BOMB, 19, Some(199_454_979)),
            Self::Section => (BOMB, 22, Some(899_085_191)),
            Self::Effect => (SITE, 1, Some(1_543_508_200)),
            Self::DefuseStart => (CALL, 4, Some(1_324_040_165)),
            Self::DefuseStop => (CALL, 5, None),
            Self::Partial => (CALL, 10, None),
            Self::Location => (CALL, 10, Some(2_873_175_244)),
            Self::Planter => (CALL, 10, Some(2_737_763_130)),
            Self::Announced => (CALL, 10, Some(2_721_616_182)),
            Self::StartSite => (CALL, 12, Some(2_721_616_182)),
            Self::StartPlanter => (CALL, 12, Some(3_204_108_415)),
        }
    }
}

impl Signals {
    pub fn field(
        &mut self,
        row: &FieldRecord,
        field: SpikeField,
        previous: Option<&FieldRecord>,
    ) -> Result<(), MatchError> {
        let expected = field.declaration();
        let origin = (row.actor_net_guid, row.object_net_guid, row.channel_index);
        if (row.group_path.as_ref(), row.handle, row.compatible_checksum) != expected
            || origin.0 == 0
            || (expected.0 == CALL) != origin.1.is_some()
            || origin
                .1
                .is_some_and(|id| id == 0 || id == origin.0 || id % 2 != 0)
        {
            return Err(INVALID);
        }
        let time = row.time_ms;
        let preceding = |key: &str| {
            previous.is_some_and(|prev| {
                prev.field_name.as_deref() == Some(key)
                    && same_source(row, prev)
                    && row.time_ms == prev.time_ms
                    && row.group_path == prev.group_path
            })
        };
        let id = || checked_guid(row).map_err(|_| INVALID);
        let xyz = || checked_location(row).map(|v| v.to_array()).ok_or(INVALID);
        let event = match field {
            SpikeField::Site => Signal::Site(site(row)?),
            SpikeField::Announced => Signal::Announced(site(row)?),
            SpikeField::Location => Signal::Location(xyz()?),
            SpikeField::Effect => Signal::Effect(xyz()?),
            SpikeField::Planter => {
                Signal::Planter(id()?, preceding("BombPlantedRPC.PlantLocation"))
            }
            SpikeField::Partial => Signal::Partial,
            SpikeField::Defuser => Signal::Defuser(id()?),
            SpikeField::Section => {
                self.sections_observed = true;
                if code(row, 32)? == 0 {
                    return Ok(());
                }
                Signal::Half
            }
            SpikeField::State => {
                self.defuse_observed = true;
                if code(row, 2)? == 1 {
                    self.by_time.entry(time).or_default().writes += 1;
                }
                return Ok(());
            }
            SpikeField::DefuseStart => {
                let at = self.by_time.entry(time).or_default();
                at.start = (id()? != 0).then_some(origin);
                at.start_count += 1;
                at.after_stop = !at.stops.is_empty();
                return Ok(());
            }
            SpikeField::DefuseStop => {
                if row.bit_count != 0 {
                    return Err(INVALID);
                }
                self.by_time.entry(time).or_default().stops.push(origin);
                return Ok(());
            }
            SpikeField::StartPlanter | SpikeField::StartSite => {
                let new_call = if matches!(field, SpikeField::StartPlanter) {
                    id()?;
                    true
                } else {
                    site(row)?;
                    !preceding("BombPlantStartRPC.Planter")
                        || previous.is_none_or(|r| r.handle != row.handle)
                };
                *self.by_packet.entry((row.packet_id, time)).or_default() += u64::from(new_call);
                return Ok(());
            }
        };
        self.events.push((time, event));
        Ok(())
    }

    pub fn finish(
        self,
        rounds: &mut [PlayedRound],
        counts: &mut RoundCounts,
    ) -> Result<(), MatchError> {
        let mut slots: Vec<_> = rounds.iter().map(|_| Slot::default()).collect();
        for (time, event) in self.events {
            if let Some(i) = locate(rounds, time) {
                slots[i].record(time, event, counts);
            } else {
                counts.unplaced_spike_events += 1;
            }
        }
        let attempts = !self.by_packet.is_empty();
        for ((_, time), calls) in self.by_packet {
            if let Some(i) = locate(rounds, time) {
                slots[i].attempts += 1;
                slots[i].calls += calls;
            }
        }
        let mut taps = self.defuse_observed;
        for (time, tap) in self.by_time {
            let recovered = tap.recovery();
            taps |= recovered;
            counts.recovered_defuse_taps += u64::from(recovered);
            let Some(i) = locate(rounds, time) else {
                continue;
            };
            let evidence = &mut slots[i].taps;
            evidence.defusing_writes += tap.writes;
            if recovered {
                if tap.stops.len() > 1 {
                    evidence.ambiguous += 1;
                } else if tap.after_stop {
                    evidence.stop_start += 1;
                } else {
                    evidence.start_stop += 1;
                }
            }
        }
        for (round, slot) in rounds.iter_mut().zip(slots) {
            round.spike = slot.resolve(attempts, taps, self.sections_observed)?;
        }
        Ok(())
    }
}

#[derive(Default)]
struct Slot {
    planted: Unique<u32>,
    defused: Unique<u32>,
    exploded: Unique<u32>,
    site: Unique<PlantSite>,
    announced: Unique<PlantSite>,
    location: Unique<[f64; 3]>,
    effect: Unique<[f64; 3]>,
    planter: Unique<(u32, bool)>,
    defusers: Vec<(u32, u32)>,
    partial: bool,
    half: bool,
    calls: u64,
    attempts: u64,
    taps: DefuseEvidence,
}

impl Slot {
    fn record(&mut self, time: u32, event: Signal, counts: &mut RoundCounts) {
        let repeated = &mut counts.repeated_spike_values;
        match event {
            Signal::Plant => self.planted.push(time, repeated),
            Signal::Explosion => self.exploded.push(time, repeated),
            Signal::Defuse => self.defused.push(time, repeated),
            Signal::Site(site) => self.site.push(site, repeated),
            Signal::Announced(site) => self.announced.push(site, repeated),
            Signal::Location(xyz) => self.location.push(xyz, repeated),
            Signal::Effect(xyz) => self.effect.push(xyz, repeated),
            Signal::Planter(id, paired) => self.planter.push((id, paired), repeated),
            Signal::Defuser(id) => self.defusers.push((time, id)),
            Signal::Half => self.half = true,
            Signal::Partial => {
                self.partial = true;
                counts.truncated_plant_calls += 1;
            }
        }
    }

    fn resolve(self, attempts: bool, taps: bool, section: bool) -> Result<Spike, MatchError> {
        use Unique::{Absent, One};
        let site = match (self.site, self.announced) {
            (One(x), One(y)) if x != y => return Err(MatchError::Site),
            (One(x), One(_)) => Some((x, SiteSource::Both)),
            (One(x), Absent) => Some((x, SiteSource::TimedBomb)),
            (Absent, One(x)) => Some((x, SiteSource::PlantRpc)),
            (Absent, Absent)
                if !self.partial
                    && self.location.get().is_some()
                    && matches!(self.planter, One((1.., true))) =>
            {
                Some((PlantSite::A, SiteSource::OmittedDefault))
            }
            _ => None,
        };
        let location = match (self.location.get(), self.effect.get()) {
            (Some(a), Some(b)) if a != b => return Err(MatchError::Location),
            (a, b) => a.or(b),
        };
        let plant_ms = self.planted.get();
        let defuse_ms = self.defused.get();
        let planted = plant_ms.is_some() || site.is_some();
        let defuser_guid = defuse_ms.and_then(|end| {
            let window = plant_ms.unwrap_or(0)..=end.saturating_add(100);
            self.defusers
                .into_iter()
                .filter(|(t, _)| window.contains(t))
                .max_by_key(|e| e.0)
                .map(|e| e.1)
                .filter(|&id| id != 0)
        });
        let defuse_evidence = (planted && taps).then_some(self.taps);
        Ok(Spike {
            site,
            location,
            plant_ms,
            defuse_ms,
            explode_ms: self.exploded.get(),
            defuser_guid,
            planter_guid: self.planter.get().map(|v| v.0).filter(|&id| id != 0),
            plant_attempts: attempts.then_some(self.attempts),
            plant_start_calls: attempts.then_some(self.calls),
            defuse_evidence,
            defuse_taps: defuse_evidence.map(|v| v.total()),
            defuse_reached_half: (planted && section).then_some(self.half),
        })
    }
}

//! Spike fields and native declarations retain their separate sources.

use std::collections::{BTreeMap, BTreeSet};

use super::rounds::{PlayedRound, RoundCounts, locate};
use super::{MatchError, same_source};
use crate::FieldRecord;
use crate::gameplay::identity::checked_guid;

/// Site codes replicated by the timed bomb and the plant RPC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
#[repr(u8)]
pub enum PlantSite {
    A = 0,
    B = 1,
    C = 2,
}

/// Evidence for the site. Actor instance names play no role in this join.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum SiteSource {
    TimedBomb,
    PlantRpc,
    Both,
    /// No site override was sent in the complete measured plant call.
    OmittedDefault,
}

/// Native declarations plus independently replicated plant and defuse data.
/// GUIDs are raw references. Absence of a count means the relevant evidence
/// was unavailable, even if its numeric value could have been zero.
#[derive(Debug, Clone, Default, PartialEq)]
#[non_exhaustive]
pub struct Spike {
    pub plant_ms: Option<u32>,
    pub defuse_ms: Option<u32>,
    pub explode_ms: Option<u32>,
    pub site: Option<(PlantSite, SiteSource)>,
    /// World coordinates in wire X, Y, Z order.
    pub location: Option<[f64; 3]>,
    pub planter_guid: Option<u32>,
    /// Last nonzero CurrentDefuser in the interval through 100 ms after the
    /// native defuse declaration, following the Python round extractor.
    pub defuser_guid: Option<u32>,
    pub plant_attempts: Option<u64>,
    pub defuse_taps: Option<u64>,
    pub defuse_reached_half: Option<bool>,
}

const BOMB: &str = "/Game/GameModes/Bomb/TimedBomb.TimedBomb_C";
const EFFECTS: &str = "/Game/GameModes/Bomb/BombDestination.BombDestination_C_ClassNetCache";
const CALL: &str = "/Game/GameModes/Components/Comp_BombEvents.Comp_BombEvents_C_ClassNetCache";

enum Fact {
    Plant,
    Defuse,
    Explode,
    Site(PlantSite),
    RpcSite(PlantSite),
    EffectLocation([f64; 3]),
    RpcLocation([f64; 3]),
    Planter(u32, bool),
    Defuser(u32),
    Half,
    Truncated,
}

type Source = (u32, u32);

#[derive(Default)]
struct Taps {
    starts: u64,
    started: Option<Source>,
    stops: BTreeSet<Source>,
    writes: u64,
}

#[derive(Default)]
pub(super) struct Builder {
    facts: Vec<(u32, Fact)>,
    attempts: BTreeSet<(u32, u32)>,
    taps: BTreeMap<u32, Taps>,
    state_seen: bool,
    section_seen: bool,
}

fn scalar(field: &FieldRecord, width: u32) -> Option<u8> {
    let value = u8::try_from(field.value_i64()?).ok()?;
    let bytes = u32::from(value).to_le_bytes();
    (value <= 2
        && field.bit_count == width
        && field.raw_bits.as_deref()? == &bytes[..width.div_ceil(8) as usize])
        .then_some(value)
}

fn site(field: &FieldRecord) -> Option<PlantSite> {
    [PlantSite::A, PlantSite::B, PlantSite::C]
        .get(scalar(field, 2)? as usize)
        .copied()
}

fn location(field: &FieldRecord) -> Option<[f64; 3]> {
    let raw: &[u8; 24] = field.raw_bits.as_deref()?.try_into().ok()?;
    let component = |i| f64::from_le_bytes(std::array::from_fn(|j| raw[i + j]));
    let (x, y, z) = (component(0), component(8), component(16));
    let point = vrf_decode::FVector { x, y, z };
    (field.bit_count == 192
        && [x, y, z].into_iter().all(f64::is_finite)
        && field.value_str()? == point.to_string())
    .then_some([x, y, z])
}

impl Builder {
    pub fn planted(&mut self, time: u32) {
        self.facts.push((time, Fact::Plant));
    }

    pub fn defused(&mut self, time: u32) {
        self.facts.push((time, Fact::Defuse));
    }

    pub fn exploded(&mut self, time: u32) {
        self.facts.push((time, Fact::Explode));
    }

    pub fn field(
        &mut self,
        field: &FieldRecord,
        name: &str,
        previous: Option<&FieldRecord>,
    ) -> Result<(), MatchError> {
        let (group, handle, checksum) = match name {
            "PlantedAtSite" => (BOMB, 16, Some(1_767_712_565)),
            "BombDefuseState" => (BOMB, 18, Some(1_734_112_453)),
            "CurrentDefuser" => (BOMB, 19, Some(199_454_979)),
            "CurrentDefuseSection" => (BOMB, 22, Some(899_085_191)),
            "MulticastActivateBombSiteEffects.BombLocation" => (EFFECTS, 1, Some(1_543_508_200)),
            "BombDefuseStartRPC.Defuser" => (CALL, 4, Some(1_324_040_165)),
            "BombDefuseStopRPC" => (CALL, 5, None),
            "BombPlantedRPC" => (CALL, 10, None),
            "BombPlantedRPC.PlantLocation" => (CALL, 10, Some(2_873_175_244)),
            "BombPlantedRPC.BombPlanter" => (CALL, 10, Some(2_737_763_130)),
            "BombPlantedRPC.PlantSite" => (CALL, 10, Some(2_721_616_182)),
            "BombPlantStartRPC.PlantSite" => (CALL, 12, Some(2_721_616_182)),
            "BombPlantStartRPC.Planter" => (CALL, 12, Some(3_204_108_415)),
            _ => return Ok(()),
        };
        let err = MatchError::Field("spike");
        if field.group_path.as_ref() != group
            || field.actor_net_guid == 0
            || (group == CALL) != field.object_net_guid.is_some()
            || field.object_net_guid == Some(0)
            || field.handle != handle
            || field.compatible_checksum != checksum
        {
            return Err(err);
        }
        let time = field.time_ms;
        let source = (
            field.actor_net_guid,
            field.object_net_guid.unwrap_or_default(),
        );
        let guid = || checked_guid(field).map_err(|_| err);
        let fact = match name {
            "PlantedAtSite" => Fact::Site(site(field).ok_or(err)?),
            "BombPlantedRPC.PlantSite" => Fact::RpcSite(site(field).ok_or(err)?),
            "BombPlantedRPC" => Fact::Truncated,
            "BombPlantedRPC.BombPlanter" => {
                // The measured call sends location then planter in adjacent
                // rows. Never infer the omitted site from another invocation.
                let complete = previous.is_some_and(|location| {
                    location.field_name.as_deref() == Some("BombPlantedRPC.PlantLocation")
                        && location.group_path == field.group_path
                        && location.time_ms == field.time_ms
                        && same_source(location, field)
                });
                Fact::Planter(guid()?, complete)
            }
            "BombPlantedRPC.PlantLocation" => Fact::RpcLocation(location(field).ok_or(err)?),
            "MulticastActivateBombSiteEffects.BombLocation" => {
                Fact::EffectLocation(location(field).ok_or(err)?)
            }
            "CurrentDefuser" => Fact::Defuser(guid()?),
            "CurrentDefuseSection" => {
                self.section_seen = true;
                if scalar(field, 32).ok_or(err)? == 0 {
                    return Ok(());
                }
                Fact::Half
            }
            "BombDefuseState" => {
                self.state_seen = true;
                if scalar(field, 2).ok_or(err)? == 1 {
                    self.taps.entry(time).or_default().writes += 1;
                }
                return Ok(());
            }
            "BombDefuseStartRPC.Defuser" => {
                guid()?;
                let tap = self.taps.entry(time).or_default();
                tap.starts += 1;
                tap.started = Some(source);
                return Ok(());
            }
            "BombDefuseStopRPC" => {
                if field.bit_count != 0 {
                    return Err(err);
                }
                self.taps.entry(time).or_default().stops.insert(source);
                return Ok(());
            }
            "BombPlantStartRPC.PlantSite" | "BombPlantStartRPC.Planter" => {
                if name.ends_with(".Planter") {
                    guid()?;
                } else {
                    site(field).ok_or(err)?;
                }
                self.attempts.insert((field.packet_id, time));
                return Ok(());
            }
            _ => unreachable!("selected names only"),
        };
        self.facts.push((time, fact));
        Ok(())
    }

    pub fn finish(
        mut self,
        rounds: &mut [PlayedRound],
        counts: &mut RoundCounts,
    ) -> Result<(), MatchError> {
        let mut buckets: Vec<Bucket> = (0..rounds.len()).map(|_| Bucket::default()).collect();
        for (time, fact) in self.facts {
            if let Some(i) = locate(rounds, time) {
                buckets[i].record(time, fact, counts);
            } else {
                counts.unplaced_spike_events += 1;
            }
        }
        let attempts_seen = !self.attempts.is_empty();
        for (_, time) in self.attempts {
            if let Some(i) = locate(rounds, time) {
                buckets[i].attempts += 1;
            }
        }
        for (time, tap) in self.taps {
            // A lone start never supplies a tap. A same-component start/stop
            // pair in one frame recovers a write only if no state reported it.
            let recovered = tap.starts == 1
                && tap.writes == 0
                && tap
                    .started
                    .is_some_and(|source| tap.stops.contains(&source));
            self.state_seen |= recovered;
            counts.recovered_defuse_taps += u64::from(recovered);
            if let Some(i) = locate(rounds, time) {
                buckets[i].taps += tap.writes + u64::from(recovered);
            }
        }
        for (round, bucket) in rounds.iter_mut().zip(buckets) {
            round.spike = bucket.finish(attempts_seen, self.state_seen, self.section_seen)?;
        }
        Ok(())
    }
}

/// The second occurrence makes a single-valued observation ambiguous. A
/// third occurrence cannot bring it back.
struct Single<T> {
    value: Option<T>,
    repeated: bool,
}

impl<T> Default for Single<T> {
    fn default() -> Self {
        Self {
            value: None,
            repeated: false,
        }
    }
}

impl<T> Single<T> {
    fn push(&mut self, value: T, counts: &mut RoundCounts) {
        if !self.repeated && self.value.replace(value).is_some() {
            self.value = None;
            self.repeated = true;
            counts.repeated_spike_values += 1;
        }
    }
}

#[derive(Default)]
struct Bucket {
    plant: Single<u32>,
    defuse: Single<u32>,
    explode: Single<u32>,
    site: Single<PlantSite>,
    rpc_site: Single<PlantSite>,
    effect_location: Single<[f64; 3]>,
    rpc_location: Single<[f64; 3]>,
    planter: Single<(u32, bool)>,
    defusers: Vec<(u32, u32)>,
    truncated: bool,
    half: bool,
    attempts: u64,
    taps: u64,
}

impl Bucket {
    fn record(&mut self, time: u32, fact: Fact, counts: &mut RoundCounts) {
        match fact {
            Fact::Plant => self.plant.push(time, counts),
            Fact::Defuse => self.defuse.push(time, counts),
            Fact::Explode => self.explode.push(time, counts),
            Fact::Site(site) => self.site.push(site, counts),
            Fact::RpcSite(site) => self.rpc_site.push(site, counts),
            Fact::RpcLocation(v) => self.rpc_location.push(v, counts),
            Fact::EffectLocation(v) => self.effect_location.push(v, counts),
            Fact::Planter(guid, complete) => self.planter.push((guid, complete), counts),
            Fact::Defuser(guid) => self.defusers.push((time, guid)),
            Fact::Half => self.half = true,
            Fact::Truncated => {
                self.truncated = true;
                counts.truncated_plant_calls += 1;
            }
        }
    }

    fn site(&self) -> Result<Option<(PlantSite, SiteSource)>, MatchError> {
        if self.site.repeated || self.rpc_site.repeated {
            return Ok(None);
        }
        let (value, source) = match (self.site.value, self.rpc_site.value) {
            (Some(a), Some(b)) if a != b => return Err(MatchError::Site),
            (Some(a), Some(_)) => (a, SiteSource::Both),
            (Some(a), None) => (a, SiteSource::TimedBomb),
            (None, Some(b)) => (b, SiteSource::PlantRpc),
            (None, None)
                if !self.truncated
                    && self.rpc_location.value.is_some()
                    && matches!(self.planter.value, Some((1.., true))) =>
            {
                (PlantSite::A, SiteSource::OmittedDefault)
            }
            _ => return Ok(None),
        };
        Ok(Some((value, source)))
    }

    fn finish(self, attempts: bool, taps: bool, section: bool) -> Result<Spike, MatchError> {
        let site = self.site()?;
        let planted = self.plant.value.is_some() || site.is_some();
        let location = match (self.rpc_location.value, self.effect_location.value) {
            (Some(a), Some(b)) if a != b => return Err(MatchError::Location),
            (a, b) => a.or(b),
        };
        let defuser_guid = self.defuse.value.and_then(|end| {
            self.defusers
                .into_iter()
                .filter(|&(time, who)| who != 0 && time <= end.saturating_add(100))
                .max_by_key(|&(time, _)| time)
                .map(|(_, who)| who)
        });
        Ok(Spike {
            plant_ms: self.plant.value,
            defuse_ms: self.defuse.value,
            explode_ms: self.explode.value,
            site,
            location,
            planter_guid: self.planter.value.map(|p| p.0).filter(|&guid| guid != 0),
            defuser_guid,
            plant_attempts: attempts.then_some(self.attempts),
            defuse_taps: (planted && taps).then_some(self.taps),
            defuse_reached_half: (planted && section).then_some(self.half),
        })
    }
}

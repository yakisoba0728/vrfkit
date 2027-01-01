#![forbid(unsafe_code)]

//! Resolve after the walk. A source spawn and its projectile close may be
//! delivered in different packets, and blind writes can follow effect RPCs.
use super::{
    capture::{Capture, Effect, Track, location},
    kinds::Kind,
    *,
};
use crate::{blinds, projection};
use vrf_records::{FxHashMap, FxHashSet, NetGuidRecord};

const SOURCE_WINDOW_MS: u32 = 50;
const CONFIG_WINDOW_MS: u32 = 250;

struct Links<'a> {
    capture: &'a Capture,
    registry: &'a [NetGuidRecord],
    /// Index of the cast for each projectile or matched source.
    casts: FxHashMap<u32, usize>,
    sources: FxHashMap<usize, usize>,
    abilities: FxHashMap<u32, Vec<usize>>,
}

impl Track {
    fn at(&self) -> Moment {
        Moment::actor(&self.spawn)
    }
    fn id(&self) -> u32 {
        self.spawn.actor_net_guid
    }
    fn position(&self, packet: u32) -> Option<FVector> {
        self.path
            .iter()
            .rev()
            .find(|(at, _)| at.packet_id <= packet)
            .map(|(_, m)| m.location)
            .or_else(|| location(&self.spawn))
    }
    fn distance(&self, other: &Track) -> f64 {
        let (Some(a), Some(b)) = (self.position(u32::MAX), location(&other.spawn)) else {
            return f64::INFINITY;
        };
        (a.x - b.x).powi(2) + (a.y - b.y).powi(2) + (a.z - b.z).powi(2)
    }
}

impl<'a> Links<'a> {
    fn new(capture: &'a Capture, registry: &'a [NetGuidRecord]) -> Self {
        let mut links = Self {
            capture,
            registry,
            casts: FxHashMap::default(),
            sources: FxHashMap::default(),
            abilities: FxHashMap::default(),
        };
        let tracks = &capture.tracks;
        let mut closed = Vec::new();
        for (i, t) in tracks.iter().enumerate().filter(|(_, t)| !t.source) {
            links.casts.insert(t.id(), i);
            if let Some(at) = t.closed {
                closed.push((at.time_ms, i));
            }
        }
        closed.sort_unstable();
        for (s, source) in tracks.iter().enumerate().filter(|(_, t)| t.source) {
            let ms = source.at().time_ms;
            let start =
                closed.partition_point(|&(time, _)| time < ms.saturating_sub(SOURCE_WINDOW_MS));
            let best = closed[start..]
                .iter()
                .copied()
                .take_while(|&(time, _)| time <= ms.saturating_add(SOURCE_WINDOW_MS))
                .filter(|&(_, i)| {
                    let t = &tracks[i];
                    t.kind == source.kind
                        && !links.sources.contains_key(&i)
                        && t.at().packet_id <= source.at().packet_id
                        && t.instigator
                            .zip(source.instigator)
                            .is_none_or(|(a, b)| a == b)
                })
                .min_by(|&(ta, a), &(tb, b)| {
                    tracks[a]
                        .distance(source)
                        .total_cmp(&tracks[b].distance(source))
                        .then_with(|| tb.cmp(&ta))
                });
            if let Some((_, i)) = best {
                links.casts.insert(source.id(), i);
                links.sources.insert(i, s);
            }
        }
        for (i, t) in tracks
            .iter()
            .enumerate()
            .filter(|(_, t)| !t.source && matches!(t.kind, Kind::Near(_)))
        {
            for owner in t
                .owner
                .into_iter()
                .chain(links.source(i).and_then(|s| s.owner))
            {
                links.abilities.entry(owner).or_default().push(i);
            }
        }
        links
    }
    fn source(&self, i: usize) -> Option<&'a Track> {
        self.sources.get(&i).map(|&s| &self.capture.tracks[s])
    }
    fn guid(&self, id: u32) -> Option<&NetGuidRecord> {
        let i = self
            .registry
            .binary_search_by_key(&id, |r| r.net_guid)
            .ok()?;
        self.registry.get(i)
    }
    fn chain(&self, id: u32) -> impl Iterator<Item = u32> + '_ {
        std::iter::successors((id != 0).then_some(id), |&n| self.guid(n)?.outer_net_guid).take(17)
    }
    fn caster(&self, i: usize) -> Option<Player> {
        let t = &self.capture.tracks[i];
        let source = self.source(i);
        let instigator = t.instigator.or_else(|| source?.instigator);
        instigator
            .into_iter()
            .chain(t.owner.or_else(|| source?.owner))
            .flat_map(|id| self.chain(id))
            .find_map(|id| self.capture.players.get(&id).copied())
    }
    fn direct(&self, id: u32, at: Moment) -> Option<usize> {
        let i = *self.casts.get(&id)?;
        let t = &self.capture.tracks[i];
        let origin = if t.id() == id { t } else { self.source(i)? };
        // The target channel can report a projectile several packets before
        // its spawn in the same frame. Require the exact GUID and timestamp
        // for a forward reference, never a future frame.
        (origin.at().packet_id <= at.packet_id || origin.at().time_ms == at.time_ms).then_some(i)
    }

    fn flash(&self, id: u32, at: Moment) -> Option<(usize, FlashHitCorrelation)> {
        use FlashHitCorrelation::*;
        for actor in self.chain(id) {
            let Some(i) = self.direct(actor, at) else {
                continue;
            };
            let t = &self.capture.tracks[i];
            if matches!(t.kind, Kind::Flash(_)) {
                let correlation = if actor != id {
                    CausingActorOuter
                } else if actor != t.id() {
                    CausingFlashSource
                } else {
                    CausingProjectile
                };
                return Some((i, correlation));
            }
        }
        None
    }
    fn near(&self, e: &Effect) -> Option<(usize, NearsightKind, NearsightHitCorrelation)> {
        use NearsightHitCorrelation::*;
        for actor in self.chain(e.context) {
            let (i, how) = if let Some(i) = self.direct(actor, e.at) {
                (
                    i,
                    if actor == self.capture.tracks[i].id() {
                        EffectContextProjectile
                    } else {
                        EffectContextSource
                    },
                )
            } else if let Some(indices) = self.abilities.get(&actor) {
                let n = indices
                    .partition_point(|&i| self.capture.tracks[i].at().packet_id <= e.at.packet_id);
                let Some(&i) = indices[..n].last() else {
                    continue;
                };
                (i, EffectContextAbility)
            } else {
                continue;
            };
            if let Kind::Near(kind) = self.capture.tracks[i].kind {
                return Some((
                    i,
                    kind,
                    if actor == e.context {
                        how
                    } else {
                        EffectContextOuter
                    },
                ));
            }
        }
        None
    }
}

fn cast<K: Copy>(
    t: &Track,
    kind: K,
    caster: Option<Player>,
    samples: &mut Vec<PathSample<K>>,
) -> Cast<K> {
    let a = &t.spawn;
    let cast = Cast {
        at: t.at(),
        actor_net_guid: t.id(),
        kind,
        caster,
        location: location(a),
        rotation: a
            .spawn_pitch
            .zip(a.spawn_yaw)
            .zip(a.spawn_roll)
            .map(|((x, y), z)| [x, y, z].into()),
        velocity: a
            .spawn_vx
            .zip(a.spawn_vy)
            .zip(a.spawn_vz)
            .map(|((x, y), z)| [x.into(), y.into(), z.into()].into()),
    };
    samples.push(PathSample {
        at: t.at(),
        actor_net_guid: t.id(),
        kind,
        sample_index: 0,
        source: PathSampleSource::SpawnTransform,
        location: cast.location,
        rotation: cast.rotation,
        linear_velocity: cast.velocity,
        angular_velocity: None,
        server_frame: None,
    });
    samples.extend(t.path.iter().enumerate().map(|(j, &(at, m))| PathSample {
        at,
        actor_net_guid: t.id(),
        kind,
        sample_index: j + 1,
        source: PathSampleSource::ReplicatedMovement,
        location: Some(m.location),
        rotation: Some(m.rotation),
        linear_velocity: Some(m.linear_velocity),
        angular_velocity: m.angular_velocity,
        server_frame: m.server_frame,
    }));
    cast
}

fn explosion(
    t: &Track,
    kind: FlashKind,
    source: Option<&Track>,
    blind: Option<Moment>,
) -> Option<FlashExplosion> {
    use FlashExplosionEvidence::*;
    let (at, evidence) = if kind == FlashKind::VyseArcRose {
        (blind?, VyseFlashSource)
    } else if let Some(s) = source {
        (s.at(), SkyeFlashSource)
    } else if kind.hush()
        && blind.is_some_and(|b| t.stop.is_none_or(|stop| b.time_ms < stop.time_ms))
    {
        (blind?, BlindObserved)
    } else if let Some(at) = t.stop {
        (
            at,
            if kind.hush() {
                FlashWindupEnded
            } else {
                StopProjectileRpc
            },
        )
    } else {
        (t.closed?, ActorDestroyedFallback)
    };
    let position = t
        .exit
        .as_ref()
        .map(|v| v.location.map(f64::from).into())
        .or_else(|| location(&source?.spawn))
        .or_else(|| t.position(at.packet_id));
    Some(FlashExplosion {
        at,
        actor_net_guid: t.id(),
        kind,
        source_actor_net_guid: source.map(Track::id),
        location: position,
        evidence,
        max_flash_duration_seconds: source.and_then(|s| s.max_duration),
        breach_exit_hit: t.exit.clone(),
    })
}

impl Links<'_> {
    fn trajectories(&self, out: &mut VisionEffectsHistory, blinds: &blinds::History) {
        let mut observations: FxHashMap<usize, Vec<Moment>> = FxHashMap::default();
        for b in blinds.lifetimes() {
            let at = moment(b);
            if let Some((i, _)) = self.flash(b.values.causing_actor_net_guid, at) {
                let times = observations.entry(i).or_default();
                if times.last().is_none_or(|last| last.time_ms != at.time_ms) {
                    times.push(at);
                }
            }
        }
        for (i, t) in self
            .capture
            .tracks
            .iter()
            .enumerate()
            .filter(|(_, t)| !t.source)
        {
            let source = self.source(i);
            let caster = self.caster(i);
            match t.kind {
                Kind::Flash(kind) => {
                    let f = &mut out.flashes;
                    f.casts.push(cast(t, kind, caster, &mut f.path_samples));
                    let times = observations.get(&i).map_or(&[][..], Vec::as_slice);
                    if kind == FlashKind::VyseArcRose {
                        f.explosions.extend(
                            times
                                .iter()
                                .filter_map(|&at| explosion(t, kind, None, Some(at))),
                        );
                    } else if let Some(e) = explosion(t, kind, source, times.first().copied()) {
                        f.explosions.push(e);
                    }
                }
                Kind::Near(kind) => {
                    let n = &mut out.nearsights;
                    n.casts.push(cast(t, kind, caster, &mut n.path_samples));
                    if let Some(origin) =
                        source.or_else(|| (kind == NearsightKind::OmenParanoia).then_some(t))
                    {
                        n.activations.push(NearsightActivation {
                            at: origin.at(),
                            actor_net_guid: t.id(),
                            kind,
                            source_actor_net_guid: source.map(Track::id),
                            location: location(&origin.spawn),
                        });
                    }
                }
            }
        }
        out.flashes.path_samples.sort_by_key(|v| v.at.packet_id);
        out.flashes.explosions.sort_by_key(|v| v.at.packet_id);
        out.nearsights.path_samples.sort_by_key(|v| v.at.packet_id);
        out.nearsights.activations.sort_by_key(|v| v.at.packet_id);
    }
}

fn moment(b: &blinds::Lifetime) -> Moment {
    let p = b.first.source;
    Moment {
        time_ms: p.time_ms,
        packet_id: p.packet_id,
    }
}

impl Links<'_> {
    fn blind(&self, b: &blinds::Lifetime, explosions: &[FlashExplosion]) -> Option<FlashHit> {
        let at = moment(b);
        let target = *self.capture.players.get(&b.first.source.actor_net_guid)?;
        let v = b.values;
        let resolved = self.flash(v.causing_actor_net_guid, at).or_else(|| {
            let name = &self.guid(v.blind_config_net_guid)?.path;
            let candidate = projection::one(explosions.iter().filter(|e| {
                e.kind.config() == name.as_ref()
                    && e.at.time_ms <= at.time_ms
                    && at.time_ms - e.at.time_ms <= CONFIG_WINDOW_MS
            }))?;
            Some((
                *self.casts.get(&candidate.actor_net_guid)?,
                FlashHitCorrelation::BlindConfigAndUniqueExplosion,
            ))
        });
        let (actor_net_guid, kind, correlation) = match resolved {
            Some((i, how)) => {
                let t = &self.capture.tracks[i];
                let Kind::Flash(kind) = t.kind else {
                    return None;
                };
                (Some(t.id()), Some(kind), how)
            }
            None => (None, None, FlashHitCorrelation::Unresolved),
        };
        Some(FlashHit {
            at,
            actor_net_guid,
            kind,
            target,
            duration_seconds: v.initial_duration,
            blind_id: Some(v.blind_id),
            effect_id: Some(v.effect_id),
            blind_config_net_guid: Some(v.blind_config_net_guid),
            causing_actor_net_guid: (v.causing_actor_net_guid != 0)
                .then_some(v.causing_actor_net_guid),
            start_movement_time: Some(v.start_net_movement_time),
            correlation,
            duration_source: FlashDurationSource::BlindManagerInitialDuration,
        })
    }

    fn fallback(&self, e: &Effect, explosions: &[FlashExplosion]) -> Option<FlashHit> {
        let (i, correlation) = self.flash(e.context, e.at)?;
        let actor = self.capture.tracks[i].id();
        let explosion = explosions
            .iter()
            .rev()
            .find(|x| x.actor_net_guid == actor && x.at.time_ms <= e.at.time_ms)?;
        Some(FlashHit {
            at: e.at,
            actor_net_guid: Some(actor),
            kind: Some(explosion.kind),
            target: *self.capture.players.get(&e.target)?,
            duration_seconds: e.duration?,
            blind_id: None,
            effect_id: e.id,
            blind_config_net_guid: None,
            causing_actor_net_guid: Some(e.context),
            start_movement_time: e.start,
            correlation,
            duration_source: FlashDurationSource::EffectDataGameplayTag,
        })
    }

    fn nearsight(&self, e: &Effect) -> Option<NearsightHit> {
        let (i, kind, correlation) = self.near(e)?;
        // The earliest layouts omit the buff tag entirely. Only an exact
        // effect class can corroborate a context-only observation.
        if e.duration.is_none() {
            let expected = match kind {
                NearsightKind::OmenParanoia => "FXC_Wraith_Q_NearsightMissile_Nearsight_C",
                NearsightKind::ReynaLeer => "FXC_Vampire_4_NearsightAOE_Nearsight_C",
                NearsightKind::HarborStormSurge => "FXC_Mage_4_SplashGrenade_Nearsight_C",
            };
            if self.guid(e.container?)?.path.as_ref() != expected {
                return None;
            }
        }
        let observed = e.end.map(|(at, stop)| {
            e.start
                .zip(stop)
                .filter(|&(a, b)| a >= 0. && b >= a)
                .map_or_else(
                    || at.time_ms.saturating_sub(e.at.time_ms) as f32 / 1000.,
                    |(a, b)| b - a,
                )
        });
        Some(NearsightHit {
            at: e.at,
            actor_net_guid: self.capture.tracks[i].id(),
            kind,
            target: *self.capture.players.get(&e.target)?,
            duration_seconds: e.duration.filter(|&v| v >= 0.),
            duration_until_removed: e.duration.is_some_and(|v| v < 0.),
            effect_id: e.id?,
            effect_container_net_guid: e.container,
            effect_context_net_guid: e.context,
            start_movement_time: e.start,
            correlation,
            ended_at: e.end.map(|v| v.0),
            observed_duration_seconds: observed,
        })
    }

    fn hits(&self, out: &mut VisionEffectsHistory, blinds: &blinds::History) {
        let f = &mut out.flashes;
        let mut authoritative = FxHashSet::default();
        let mut targets = FxHashSet::default();
        for b in blinds.lifetimes() {
            if let Some(hit) = self.blind(b, &f.explosions) {
                authoritative.insert((hit.target.character_net_guid, b.values.effect_id));
                if let Some(id) = hit.actor_net_guid {
                    targets.insert((hit.target.character_net_guid, id));
                }
                f.hits.push(hit);
            }
        }
        let mut near = FxHashSet::default();
        for e in &self.capture.effects {
            if e.near {
                if let Some(hit) = self.nearsight(e) {
                    if let (Some((at, stop_movement_time)), Some(observed_duration_seconds)) =
                        (e.end, hit.observed_duration_seconds)
                    {
                        out.nearsights.effect_ends.push(NearsightEffectEnded {
                            at,
                            applied_at: e.at,
                            actor_net_guid: hit.actor_net_guid,
                            kind: hit.kind,
                            target: hit.target,
                            effect_id: hit.effect_id,
                            start_movement_time: e.start,
                            stop_movement_time,
                            observed_duration_seconds,
                        });
                    }
                    if near.insert((e.target, hit.actor_net_guid)) {
                        out.nearsights.hits.push(hit);
                    }
                }
            } else if e
                .id
                .is_none_or(|id| !authoritative.contains(&(e.target, id)))
            {
                if let Some(hit) = self.fallback(e, &f.explosions) {
                    if hit
                        .actor_net_guid
                        .is_some_and(|id| targets.insert((e.target, id)))
                    {
                        f.hits.push(hit);
                    }
                }
            }
        }
        out.nearsights
            .effect_ends
            .sort_by_key(|end| end.at.packet_id);
        f.hits.sort_by_key(|hit| hit.at.packet_id);
    }
}

pub(super) fn finish(
    capture: Capture,
    blinds: &blinds::History,
    registry: &[NetGuidRecord],
) -> VisionEffectsHistory {
    let links = Links::new(&capture, registry);
    let mut out = VisionEffectsHistory::default();
    links.trajectories(&mut out, blinds);
    links.hits(&mut out, blinds);
    out
}

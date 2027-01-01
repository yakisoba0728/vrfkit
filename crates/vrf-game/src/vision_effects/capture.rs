#![forbid(unsafe_code)]

//! Retain only projectile tracks, player bindings and candidate vision
//! effects. In particular, unrelated stop commands are never buffered.
use super::{
    BreachExitHit, Error, FlashKind, Moment, Player, VisionEffectsHistory,
    kinds::{Kind, classify},
};
use crate::{blinds, classes::Agent, projection, rpc, spawned_character_observation};
use vrf_base::Cursor;
use vrf_decode::{
    FRepMovement, FVector, RotatorQuantization, Route, Value, VectorQuantization,
    reflection::{MethodCall, Name, Value as Scalar},
    wire::{ActiveEffect, Counts},
};
use vrf_engine::{ReplayEvent, ReplayRecords, ReplaySummary};
use vrf_records::{ActorRecord, FieldRecord, FxHashMap, PacketSchema};

const TAGS: &str = "NetworkGameplayTagNodeIndex";
const WINDUP: &str = "FXC_Paprika_Q_Projectile_FlashWindup_C";

impl Moment {
    pub(super) fn actor(row: &ActorRecord) -> Self {
        Self {
            time_ms: row.time_ms,
            packet_id: row.packet_id,
        }
    }
    fn field(row: &FieldRecord) -> Self {
        Self {
            time_ms: row.time_ms,
            packet_id: row.packet_id,
        }
    }
}

pub(super) fn location(a: &ActorRecord) -> Option<FVector> {
    Some(FVector::from([
        a.spawn_x?.into(),
        a.spawn_y?.into(),
        a.spawn_z?.into(),
    ]))
}

pub(super) struct Track {
    pub spawn: ActorRecord,
    pub kind: Kind,
    pub source: bool,
    pub owner: Option<u32>,
    pub instigator: Option<u32>,
    pub path: Vec<(Moment, FRepMovement)>,
    pub closed: Option<Moment>,
    pub stop: Option<Moment>,
    pub max_duration: Option<f64>,
    pub exit: Option<BreachExitHit>,
    windup: Option<i64>,
}

impl Track {
    fn new(spawn: &ActorRecord, kind: Kind, source: bool) -> Self {
        Self {
            spawn: spawn.clone(),
            kind,
            source,
            owner: None,
            instigator: None,
            path: Vec::new(),
            closed: None,
            stop: None,
            max_duration: None,
            exit: None,
            windup: None,
        }
    }

    fn property(&mut self, row: &FieldRecord) -> Result<(), Error> {
        if row.object_net_guid.is_some()
            || row.channel_index != self.spawn.channel_index
            || classify(&row.group_path) != Some((self.kind, self.source))
        {
            return Ok(());
        }
        match (row.handle, row.field_name.as_deref()) {
            (11, Some("Owner")) | (13, Some("Instigator")) => {
                let expected = if row.handle == 11 {
                    1_022_089_157
                } else {
                    220_456_479
                };
                if row.compatible_checksum != Some(expected) {
                    return Err(Error::Evidence);
                }
                let id = rpc::reference(row)
                    .filter(|id| id % 2 == 0)
                    .ok_or(Error::Evidence)?;
                if id != 0 {
                    if row.handle == 11 {
                        self.owner.get_or_insert(id);
                    } else {
                        self.instigator.get_or_insert(id);
                    }
                }
            }
            (10, Some("ReplicatedMovement")) if !self.source => {
                if row.compatible_checksum != Some(2_749_104_612) {
                    return Err(Error::Evidence);
                }
                let raw = row
                    .raw_bits
                    .as_deref()
                    .filter(|b| vrf_decode::is_zero_padded(b, row.bit_count))
                    .ok_or(Error::Evidence)?;
                let mut bits =
                    Cursor::with_bit_len(raw, row.bit_count.into()).map_err(|_| Error::Evidence)?;
                let movement = FRepMovement::read(
                    &mut bits,
                    VectorQuantization::RoundWholeNumber,
                    Some(RotatorQuantization::ByteComponents),
                )
                .map_err(|_| Error::Evidence)?;
                if !bits.at_end()
                    || !movement.location.is_finite()
                    || !movement.linear_velocity.is_finite()
                    || movement.angular_velocity.is_some_and(|v| !v.is_finite())
                {
                    return Err(Error::Evidence);
                }
                self.path.push((Moment::field(row), movement));
            }
            _ => {}
        }
        Ok(())
    }
}

pub(super) struct Effect {
    pub at: Moment,
    pub target: u32,
    pub context: u32,
    pub container: Option<u32>,
    pub id: Option<i64>,
    pub start: Option<f32>,
    pub duration: Option<f32>,
    pub end: Option<(Moment, Option<f32>)>,
    pub near: bool,
}

fn tag(schema: PacketSchema<'_>, index: Option<u32>, expected: &str) -> bool {
    index.and_then(|i| schema.field(TAGS, i)) == Some((expected, 0))
}

impl Effect {
    fn active(row: &FieldRecord, schema: PacketSchema<'_>, v: &ActiveEffect) -> Option<Self> {
        let context = projection::one(
            v.objects
                .as_ref()?
                .iter()
                .filter(|t| tag(schema, Some(t.tag_index), "FXC.EffectContext")),
        )?
        .value;
        let duration = projection::one(
            v.floats
                .as_ref()?
                .iter()
                .filter(|t| tag(schema, Some(t.tag_index), "FXC.TimedStateDuration")),
        )?
        .value;
        (context != 0 && duration.is_finite() && duration >= 0.).then_some(Self {
            at: Moment::field(row),
            target: row.actor_net_guid,
            context,
            container: Some(v.effect_type_net_guid),
            id: Some(v.effect_id),
            start: None,
            duration: Some(duration),
            end: None,
            near: false,
        })
    }

    fn command(row: &FieldRecord, schema: PacketSchema<'_>, call: &MethodCall) -> Option<Self> {
        let effect = call.effect()?;
        let context = projection::one(
            effect
                .objects?
                .effect_objects()?
                .filter(|o| tag(schema, o.tag_index, "FXC.EffectContext")),
        )?
        .value?;
        if context == 0 {
            return None;
        }
        let near = effect.method == "MulticastPlayContinuousEffect"
            && matches!(
                call.scalar_named("AttachSocket"),
                Some(Scalar::Name(Name::Inline { text, number: 0 })) if text.eq_ignore_ascii_case("Head")
            );
        let expected = if near {
            "FXC.Buff.Duration"
        } else {
            "FXC.TimedStateDuration"
        };
        let duration = effect
            .floats
            .and_then(|v| v.effect_floats())
            .and_then(|iter| {
                projection::one(iter.filter(|f| tag(schema, f.tag_index, expected)))?.value
            });
        if duration.is_some_and(|d| !d.is_finite()) || (!near && duration.is_none_or(|d| d < 0.)) {
            return None;
        }
        Some(Self {
            at: Moment::field(row),
            target: row.actor_net_guid,
            context,
            container: effect.container,
            id: effect.id.map(|i| i.effect_id),
            start: effect.start_movement_time,
            duration,
            end: None,
            near,
        })
    }
}

#[derive(Default)]
pub(super) struct Capture {
    pub tracks: Vec<Track>,
    pub effects: Vec<Effect>,
    pub players: FxHashMap<u32, Player>,
    by_actor: FxHashMap<u32, usize>,
    active: FxHashMap<(u32, i64), usize>,
    counts: Counts,
}

impl Capture {
    fn actor(&mut self, a: &ActorRecord) {
        let id = a.actor_net_guid;
        if a.event == "close" {
            if let Some(&i) = self.by_actor.get(&id) {
                self.tracks[i].closed = Some(Moment::actor(a));
            }
            return;
        }
        if a.event != "open" || id == 0 {
            return;
        }
        if a.class_path
            .as_deref()
            .and_then(Agent::from_character_class)
            .is_some()
        {
            self.players.entry(id).or_insert(Player {
                character_net_guid: id,
                player_state_net_guid: None,
            });
        }
        let Some((kind, source)) = a
            .class_path
            .as_deref()
            .and_then(classify)
            .or_else(|| a.archetype_path.as_deref().and_then(classify))
        else {
            return;
        };
        if let Some(&i) = self.by_actor.get(&id) {
            if self.tracks[i].closed.is_none() {
                self.tracks[i].spawn.channel_index = a.channel_index;
                return;
            }
        }
        self.by_actor.insert(id, self.tracks.len());
        self.tracks.push(Track::new(a, kind, source));
    }

    fn bind(&mut self, id: u32, state: u32) -> Result<(), Error> {
        if id == 0 || state == 0 {
            return Ok(());
        }
        let player = self.players.entry(id).or_insert(Player {
            character_net_guid: id,
            player_state_net_guid: None,
        });
        if player
            .player_state_net_guid
            .is_some_and(|prior| prior != state)
        {
            return Err(Error::Evidence);
        }
        player.player_state_net_guid = Some(state);
        Ok(())
    }

    fn field(&mut self, row: &FieldRecord) -> Result<(), Error> {
        if let Some(binding) = spawned_character_observation(row).map_err(|_| Error::Evidence)? {
            // PossessedCharacter can simultaneously point at a camera or drone.
            self.bind(binding.character.net_guid, binding.player_state_net_guid)?;
        } else if row.handle == 14
            && row.compatible_checksum == Some(3_964_024_390)
            && row.field_name.as_deref() == Some("PlayerState")
            && row.object_net_guid.is_none()
            && Agent::from_character_class(&row.group_path).is_some()
        {
            self.bind(
                row.actor_net_guid,
                rpc::reference(row).ok_or(Error::Evidence)?,
            )?;
        }
        if let Some(&i) = self.by_actor.get(&row.actor_net_guid) {
            self.tracks[i].property(row)?;
        }
        Ok(())
    }

    fn command(
        &mut self,
        row: &FieldRecord,
        schema: PacketSchema<'_>,
        call: &MethodCall,
    ) -> Result<(), Error> {
        let actor = row.actor_net_guid;
        if let Some(&i) = self.by_actor.get(&actor) {
            let track = &mut self.tracks[i];
            match call.method.name {
                "MulticastStopProjectile" if matches!(track.kind, Kind::Flash(k) if !k.hush()) => {
                    track.stop.get_or_insert(Moment::field(row));
                }
                "Multicast Set Flash Duration" if track.source => {
                    if let Some(Scalar::F64(d)) = call.scalar_named("MaxFlashDuration") {
                        track.max_duration = Some(*d);
                    }
                }
                "MulticastPlayContinuousEffect" if matches!(track.kind, Kind::Flash(k) if k.hush()) =>
                {
                    let effect = call.effect().ok_or(Error::Evidence)?;
                    if effect
                        .container
                        .and_then(|id| schema.guid(id))
                        .is_some_and(|(name, _)| name == WINDUP)
                    {
                        track.windup = effect.id.map(|id| id.effect_id);
                    }
                }
                _ => {}
            }
        }
        if self.players.contains_key(&actor) {
            if let Some(effect) = Effect::command(row, schema, call) {
                if let Some(id) = effect.id.filter(|_| effect.near) {
                    self.active.insert((actor, id), self.effects.len());
                }
                self.effects.push(effect);
            }
        }
        Ok(())
    }

    fn packet(&mut self, b: ReplayRecords<'_>) -> Result<(), Error> {
        if !VisionEffectsObserver::WIRE_ROUTES
            .iter()
            .all(|&r| b.wire_routes.contains(r))
        {
            return Err(Error::Incomplete);
        }
        for a in b.actors {
            self.actor(a);
        }
        for row in b.fields {
            self.field(row)?;
        }
        for obs in b.wire_values.ok_or(Error::Incomplete)? {
            if !VisionEffectsObserver::WIRE_ROUTES.contains(&obs.route) {
                continue;
            }
            let rows = obs.source(b.fields).ok_or(Error::Incomplete)?;
            self.counts.get_mut(obs.route).observe(rows, &obs.value);
            let row = rows.first().ok_or(Error::Incomplete)?;
            let actor = row.actor_net_guid;
            match &obs.value {
                Ok(Value::DeclaredRpc(call)) => self.command(row, b.schema, call)?,
                Ok(Value::Hit(hit)) if obs.route == Route::ExitResults => {
                    if let Some(&i) = self.by_actor.get(&actor) {
                        if self.tracks[i].kind == Kind::Flash(FlashKind::BreachFlashpoint) {
                            self.tracks[i].exit = Some((**hit).clone());
                        }
                    }
                }
                Ok(Value::EffectStop(stop)) => {
                    if let Some(&i) = self.by_actor.get(&actor) {
                        let track = &mut self.tracks[i];
                        if track.windup == Some(stop.effect_id) {
                            track.stop.get_or_insert(Moment::field(row));
                            track.windup = None;
                        }
                    }
                    if let Some(i) = self.active.remove(&(actor, stop.effect_id)) {
                        self.effects[i].end = Some((Moment::field(row), stop.stop_movement_time));
                    }
                }
                Ok(Value::ActiveEffects(values)) if self.players.contains_key(&actor) => {
                    self.effects.extend(
                        values
                            .iter()
                            .filter_map(|v| Effect::active(row, b.schema, v)),
                    );
                }
                Err(_) if obs.route != Route::DeclaredRpc || self.by_actor.contains_key(&actor) => {
                    return Err(Error::Evidence);
                }
                _ => {}
            }
        }
        Ok(())
    }
}

/// A composable main-stream observer. Checkpoint records are independent
/// snapshots and never restart a projectile or repeat a player hit.
#[derive(Default)]
pub struct VisionEffectsObserver {
    blinds: blinds::Builder,
    capture: Capture,
    error: Option<Error>,
}

impl VisionEffectsObserver {
    pub const WIRE_ROUTES: &'static [Route] = &[
        Route::ActiveBlinds,
        Route::ExitResults,
        Route::ActiveEffects,
        Route::EffectStop,
        Route::DeclaredRpc,
    ];

    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        sticky!(self, {
            self.blinds.observe(event)?;
            if let ReplayEvent::Records(b) = event {
                self.capture.packet(*b)?;
            }
            Ok(())
        })
    }

    pub fn finish(self, replay: &ReplaySummary) -> Result<VisionEffectsHistory, Error> {
        if let Some(e) = self.error {
            return Err(e);
        }
        let counts = replay.wire_counts.as_ref().ok_or(Error::Incomplete)?;
        if !projection::ordered_registry(&replay.net_guids)
            || !Self::WIRE_ROUTES
                .iter()
                .all(|&r| counts.routes.contains(r) && self.capture.counts.get(r) == counts.get(r))
        {
            return Err(Error::Incomplete);
        }
        let blinds = self.blinds.finish(replay)?;
        Ok(super::correlate::finish(
            self.capture,
            &blinds,
            &replay.net_guids,
        ))
    }
}

#[cfg(test)]
mod tests;

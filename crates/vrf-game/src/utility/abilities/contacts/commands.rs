#![forbid(unsafe_code)]

//! Replay one-shot RPCs are evaluated in two stages. Their argument list
//! uses the live registry. Their context actor may open later that tick.
use super::{
    Cue, CueRole, HOOK, Issue, Lifetime, PROTOTYPE, Position, RECON, SHOCK, Status, sounds, values,
};
use crate::{
    abilities::tagged::{self, TAGS, bits, object, packed},
    actors::Actors,
    rpc,
};
use vrf_decode::{BuildId, EffectArrayKind, FRotator, wire::health};
use vrf_records::{FieldRecord, PacketSchema};

pub(super) const PREFIX: &str = "ReplayPlayOneShotEffectAtLocation.";
pub(super) const HEAD: &str = "ReplayPlayOneShotEffectAtLocation.EffectContainer";
const COMPONENT: &str = "/Script/ShooterGame.ReplayEffectComponent";
const PARAMS: &str = "/Script/ShooterGame.ReplayEffectComponent:ReplayPlayOneShotEffectAtLocation";
const NEON: &str = "/Game/Characters/Sprinter/S0/Ability_Q/Projectile_Sprinter_4_GroundStrike.Projectile_Sprinter_4_GroundStrike_C";
const AUDIO: &str = "/Game/Abilities/FXC_GrenadeAudioComponent_Location";

fn pairing(package: &str) -> Option<(CueRole, &'static [&'static str])> {
    use CueRole::{Bounce, Hit, LastBounce, Ricochet};
    Some(match package.strip_prefix("/Game/Characters/")? {
        "Hunter/S0/Ability_Q/FXC_Hunter_Q_SonarBoltRicochet" => (Ricochet, &[RECON]),
        "Hunter/S0/Ability_Q/FXC_Hunter_Q_SonarBoltHit" => (Hit, &[RECON]),
        "Hunter/S0/Ability_4/FXC_Hunter_4_MolotovBolt_Ricochet" => (Ricochet, &[SHOCK, PROTOTYPE]),
        "Hunter/S0/Ability_4/FXC_Hunter_4_MolotovBolt_Hit" => (Hit, &[SHOCK, PROTOTYPE]),
        "Sprinter/S0/Ability_Q/FXC_Sprinter_4_ProjectileBounce" => (Bounce, &[NEON]),
        "Sprinter/S0/Ability_Q/FXC_Sprinter_4_ProjectileLastBounce" => (LastBounce, &[NEON]),
        "Cable/S0/Ability_X/FXC_FishingHook_Bounce" => (Bounce, &[HOOK]),
        _ => return None,
    })
}
fn audio(s: PacketSchema<'_>, id: u32) -> Option<&str> {
    let (name, outer) = s.guid(id)?;
    let parent = outer?;
    let (path, outer) = s.guid(parent)?;
    ((id & parent & 1) != 0
        && outer.is_none()
        && path.starts_with("/Game/")
        && path.rsplit('/').next() == Some(name))
    .then_some(path)
}

pub(super) struct Pending {
    pub first: Position,
    last: Position,
    pub target: u32,
    package: String,
    sound: Option<String>,
    intensity: Option<f32>,
    location: [f64; 3],
    rotation: [f32; 3],
    start: f32,
}
impl Pending {
    fn role(&self, class: &str) -> Result<CueRole, Issue> {
        if let Some(sound) = &self.sound {
            let role = sounds::sound(class, sound).ok_or(Issue::Asset)?;
            return if role == CueRole::AudioBounce && self.intensity.is_none() {
                Err(Issue::Window)
            } else {
                Ok(role)
            };
        }
        let (role, paths) = pairing(&self.package).ok_or(Issue::Asset)?;
        paths.contains(&class).then_some(role).ok_or(Issue::Context)
    }
    pub fn resolve(self, life: &Lifetime) -> Result<Cue, Issue> {
        let role = self.role(&life.path)?;
        let from = self.first.source;
        let status = if life.includes(self.first) {
            Status::Live
        } else if from.time_ms == life.start_ms && from.packet_id < life.packet_id {
            Status::Later
        } else {
            return Err(Issue::Actor);
        };
        Ok(Cue {
            first: self.first,
            last: self.last,
            projectile: life.clone(),
            status,
            role,
            package: self.package,
            sound: self.sound,
            intensity: self.intensity,
            location: self.location,
            rotation: self.rotation,
            start_movement_time: self.start,
        })
    }
}
struct Context {
    event: Option<(u32, u32)>,
    tag: u32,
    target: u32,
}
fn objects(row: &FieldRecord) -> Option<Context> {
    let mut r = bits(row)?;
    let count = packed(&mut r)?;
    if !(1..=2).contains(&count) {
        return None;
    }
    let mut entry = |index: u32| {
        if packed(&mut r)? != index || packed(&mut r)? != 12 {
            return None;
        }
        let key = object(&mut r)?;
        if packed(&mut r)? != 13 {
            return None;
        }
        let value = object(&mut r)?;
        (packed(&mut r)? == 0).then_some((key, value))
    };
    let event = if count == 2 { Some(entry(1)?) } else { None };
    let (tag, target) = entry(count)?;
    (packed(&mut r)? == 0 && r.at_end()).then_some(Context { event, tag, target })
}
pub(super) fn rival(row: &FieldRecord) -> Option<u32> {
    if row.field_name.as_deref()? != "ReplayPlayOneShotEffectAtLocation.ObjectValues" {
        return None;
    }
    Some(objects(row)?.target)
}
fn rotation(row: &FieldRecord) -> Option<[f32; 3]> {
    let mut r = bits(row)?;
    let axes = r.read_compressed_rotator(16).ok()?;
    let set = axes.iter().filter(|&&n| n != 0.).count() as u32;
    if !r.at_end() || 3 + 16 * set != row.bit_count {
        return None;
    }
    if !row.value.is_none() && row.value_str()? != FRotator::from(axes).to_string() {
        return None;
    }
    Some(axes)
}

const SIGNATURE: [(u32, &str, u32); 8] = [
    (0, "EffectContainer", 2_464_220_081),
    (1, "WaitOnReplicationActor", 320_507_500),
    (2, "FloatValues", 1_776_347_100),
    (10, "ObjectValues", 2_603_685_570),
    (22, "248", 598_402_184),
    (23, "249", 2_526_428_638),
    (24, "AllianceFilter", 2_270_825_073),
    (25, "StartMovementTime", 2_613_419_017),
];
fn arguments(s: PacketSchema<'_>, rows: &[FieldRecord], is_audio: bool) -> Result<(), Issue> {
    if rows.len() != 7 && !(rows.len() == 8 && is_audio) {
        return Err(Issue::Window);
    }
    let expected = SIGNATURE
        .into_iter()
        .filter(|(h, _, _)| rows.len() == 8 || *h != 2);
    for (row, (h, name, crc)) in rows.iter().zip(expected) {
        if !rpc::same(&rows[0], row) || !rpc::argument(s, row, PARAMS, h, name, crc) {
            return Err(Issue::Declaration);
        }
    }
    if s.field(PARAMS, 11) != Some(("58", 1_012_937_640))
        || s.field(PARAMS, 12) != Some(("100", 2_873_024_973))
    {
        return Err(Issue::Declaration);
    }
    Ok(())
}

pub(super) fn read(
    actors: &Actors,
    s: PacketSchema<'_>,
    rows: &[FieldRecord],
    first: Position,
    version: &str,
) -> Result<Option<Pending>, Issue> {
    let f = rows
        .first()
        .filter(|f| f.field_name.as_deref() == Some(HEAD))
        .ok_or(Issue::Declaration)?;
    let id = health::field_guid(f).map_err(|_| Issue::Window)?;
    let asset = rpc::asset(s, id).ok_or(Issue::Asset)?;
    if asset != AUDIO && pairing(asset).is_none() {
        return Ok(None);
    }
    values::function(
        s,
        f,
        COMPONENT,
        1,
        "ReplayPlayOneShotEffectAtLocation",
        4_190_414_042,
    )?;
    values::owner(s, f, Some("ReplayEffect"))?;
    let build = BuildId::for_version(version).ok_or(Issue::Unmeasured)?;
    if actors.class_at(f) != Some(build.replay_controller()) {
        return Err(Issue::Actor);
    }
    arguments(s, rows, asset == AUDIO)?;
    let [_, wait, middle @ .., obj, point, angle, filter, clock] = rows else {
        return Err(Issue::Window);
    };
    if health::field_guid(wait).ok() != Some(0) || rpc::raw_byte(filter, 3) != Some(3) {
        return Err(Issue::Window);
    }
    let start = health::field_float(clock)
        .ok()
        .filter(|n| *n > 0.)
        .ok_or(Issue::Window)?;
    let Context { event, tag, target } = objects(obj).ok_or(Issue::Window)?;
    tagged::rendered(obj, EffectArrayKind::Object).ok_or(Issue::Projection)?;
    if target == 0 || target % 2 != 0 || s.field(TAGS, tag) != Some(("FXC.EffectContext", 0)) {
        return Err(Issue::Context);
    }
    let sound = match (asset, event) {
        (AUDIO, Some((tag, id))) if s.field(TAGS, tag) == Some(("FXC.StartEvent", 0)) => {
            Some(audio(s, id).ok_or(Issue::Asset)?.to_owned())
        }
        (_, None) if asset != AUDIO => None,
        _ => return Err(Issue::Context),
    };
    let intensity = middle
        .first()
        .map(|r| tagged::float(r, s, PARAMS, "FXC.Intensity").ok_or(Issue::Window))
        .transpose()?;
    Ok(Some(Pending {
        first,
        last: Position::new(clock, first.field_row_ordinal + rows.len() as u64 - 1),
        target,
        package: asset.to_owned(),
        sound,
        intensity,
        location: rpc::vector(point).ok_or(Issue::Window)?,
        rotation: rotation(angle).ok_or(Issue::Window)?,
        start,
    }))
}

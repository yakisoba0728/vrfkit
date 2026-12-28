//! Controller h1 one-shot requests. These have no continuous-effect ID.
//! A tag index is local to the replay. Match each declared name in order.
use super::{Cue, CueRole, HOOK, Issue, Lifetime, PROTOTYPE, RECON, SHOCK, Status, sounds, values};
use crate::{
    FieldRecord, PacketSchema,
    gameplay::{actors::Actors, counters::Position, review::rpc},
    wire::health,
};
use vrf_bitio::BitReader;
use vrf_decode::{DecodedValue, EffectArrayKind, FieldType, decode_effect_blob_json, decode_field};

pub(super) const PREFIX: &str = "ReplayPlayOneShotEffectAtLocation.";
pub(super) const HEAD: &str = "ReplayPlayOneShotEffectAtLocation.EffectContainer";
const NAME: &str = "ReplayPlayOneShotEffectAtLocation";
const COMPONENT: &str = "/Script/ShooterGame.ReplayEffectComponent";
const ARGS: &str = "/Script/ShooterGame.ReplayEffectComponent:ReplayPlayOneShotEffectAtLocation";
const JANUS: &str = "/Game/Characters/_Core/BaseJanusController.BaseJanusController_C";
const REPLAY: &str = "/Game/Characters/_Core/BaseReplayController.BaseReplayController_C";
const NEON: &str = "/Game/Characters/Sprinter/S0/Ability_Q/Projectile_Sprinter_4_GroundStrike.Projectile_Sprinter_4_GroundStrike_C";
const AUDIO: &str = "/Game/Abilities/FXC_GrenadeAudioComponent_Location";
const TAGS: &str = "NetworkGameplayTagNodeIndex";

fn pairing(package: &str) -> Option<(CueRole, &'static [&'static str])> {
    Some(match package {
        "/Game/Characters/Hunter/S0/Ability_Q/FXC_Hunter_Q_SonarBoltRicochet" => {
            (CueRole::Ricochet, &[RECON])
        }
        "/Game/Characters/Hunter/S0/Ability_Q/FXC_Hunter_Q_SonarBoltHit" => {
            (CueRole::Hit, &[RECON])
        }
        "/Game/Characters/Hunter/S0/Ability_4/FXC_Hunter_4_MolotovBolt_Ricochet" => {
            (CueRole::Ricochet, &[SHOCK, PROTOTYPE])
        }
        "/Game/Characters/Hunter/S0/Ability_4/FXC_Hunter_4_MolotovBolt_Hit" => {
            (CueRole::Hit, &[SHOCK, PROTOTYPE])
        }
        "/Game/Characters/Sprinter/S0/Ability_Q/FXC_Sprinter_4_ProjectileBounce" => {
            (CueRole::Bounce, &[NEON])
        }
        "/Game/Characters/Sprinter/S0/Ability_Q/FXC_Sprinter_4_ProjectileLastBounce" => {
            (CueRole::LastBounce, &[NEON])
        }
        "/Game/Characters/Cable/S0/Ability_X/FXC_FishingHook_Bounce" => (CueRole::Bounce, &[HOOK]),
        _ => return None,
    })
}

fn sound(s: PacketSchema<'_>, id: u32) -> Option<&str> {
    let (name, Some(parent)) = s.guid(id)? else {
        return None;
    };
    let (package, None) = s.guid(parent)? else {
        return None;
    };
    (id & 1 == 1
        && parent & 1 == 1
        && package.starts_with("/Game/")
        && package.rsplit('/').next()? == name)
        .then_some(package)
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
    pub fn resolve(self, p: &Lifetime) -> Result<Cue, Issue> {
        let class = p.path.as_ref();
        let role = if let Some(event) = &self.sound {
            let role = sounds::sound(class, event).ok_or(Issue::Asset)?;
            if role == CueRole::AudioBounce && self.intensity.is_none() {
                return Err(Issue::Window);
            }
            role
        } else {
            let (role, allowed) = pairing(&self.package).ok_or(Issue::Asset)?;
            if !allowed.contains(&class) {
                return Err(Issue::Context);
            }
            role
        };
        let at = self.first.source;
        let status = if p.includes(self.first) {
            Status::Live
        } else if at.time_ms == p.start_ms && at.packet_id < p.packet_id {
            Status::Later
        } else {
            return Err(Issue::Actor);
        };
        Ok(Cue {
            first: self.first,
            last: self.last,
            projectile: p.clone(),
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

fn window(f: &FieldRecord) -> Option<BitReader<'_>> {
    let raw = f.raw_bits.as_deref()?;
    if !vrf_decode::is_zero_padded(raw, f.bit_count) {
        return None;
    }
    BitReader::with_bit_len(raw, f.bit_count.into()).ok()
}

fn packed(r: &mut BitReader<'_>) -> Option<u32> {
    r.read_minimal_int_packed().ok()?
}

fn reference(r: &mut BitReader<'_>) -> Option<u32> {
    let width = packed(r)?;
    let mut child = r.sub_reader(width.into()).ok()?;
    let value = packed(&mut child)?;
    child.at_end().then_some(value)
}

fn rendered(f: &FieldRecord, kind: EffectArrayKind) -> Option<()> {
    if !f.value.is_none()
        && f.value_str()?
            != decode_effect_blob_json(kind, f.raw_bits.as_deref()?, f.bit_count).ok()?
    {
        return None;
    }
    Some(())
}

type TaggedObject = (u32, u32);

fn objects(f: &FieldRecord) -> Option<(Option<TaggedObject>, TaggedObject)> {
    let mut r = window(f)?;
    let count = packed(&mut r)?;
    if !matches!(count, 1 | 2) {
        return None;
    }
    let mut item = |i| {
        if packed(&mut r)? != i || packed(&mut r)? != 12 {
            return None;
        }
        let tag = reference(&mut r)?;
        if packed(&mut r)? != 13 {
            return None;
        }
        let id = reference(&mut r)?;
        (packed(&mut r)? == 0).then_some((tag, id))
    };
    let event = if count == 2 { Some(item(1)?) } else { None };
    let actor = item(count)?;
    (packed(&mut r)? == 0 && r.at_end()).then_some((event, actor))
}

/// Even a rejected call can compete with a checked one.
pub(super) fn rival(f: &FieldRecord) -> Option<u32> {
    (f.field_name.as_deref() == Some("ReplayPlayOneShotEffectAtLocation.ObjectValues"))
        .then(|| objects(f).map(|(_, (_, id))| id))
        .flatten()
}

fn intensity(s: PacketSchema<'_>, f: &FieldRecord) -> Option<f32> {
    if s.field(ARGS, 3) != Some(("58", 2145146086))
        || s.field(ARGS, 4) != Some(("Float", 3654548506))
    {
        return None;
    }
    let mut r = window(f)?;
    if packed(&mut r)? != 1
        || packed(&mut r)? != 1
        || packed(&mut r)? != 4
        || s.field(TAGS, reference(&mut r)?) != Some(("FXC.Intensity", 0))
        || packed(&mut r)? != 5
        || packed(&mut r)? != 32
    {
        return None;
    }
    let value = r.read_f32().ok()?;
    if !value.is_finite() || packed(&mut r)? != 0 || packed(&mut r)? != 0 || !r.at_end() {
        return None;
    }
    rendered(f, EffectArrayKind::Float)?;
    Some(value)
}

fn rotation(f: &FieldRecord) -> Option<[f32; 3]> {
    let mut r = window(f)?;
    let xyz = r.read_compressed_rotator(16).ok()?;
    if !r.at_end() || f.bit_count != 3 + 16 * xyz.iter().filter(|&&v| v != 0.).count() as u32 {
        return None;
    }
    if !f.value.is_none() {
        let DecodedValue::Str(text) = decode_field(
            FieldType::RotationShort,
            f.raw_bits.as_deref()?,
            f.bit_count,
        )
        .ok()?
        else {
            return None;
        };
        if f.value_str() != Some(text.as_str()) {
            return None;
        }
    }
    Some(xyz)
}

fn signature(h: u32) -> Option<(&'static str, u32)> {
    Some(match h {
        0 => ("EffectContainer", 2464220081),
        1 => ("WaitOnReplicationActor", 320507500),
        2 => ("FloatValues", 1776347100),
        10 => ("ObjectValues", 2603685570),
        22 => ("248", 598402184),
        23 => ("249", 2526428638),
        24 => ("AllianceFilter", 2270825073),
        25 => ("StartMovementTime", 2613419017),
        _ => return None,
    })
}

pub(super) fn read(
    actors: &Actors,
    s: PacketSchema<'_>,
    rows: &[FieldRecord],
    first: Position,
    version: &str,
) -> Result<Option<Pending>, Issue> {
    let f = &rows[0];
    if f.field_name.as_deref() != Some(HEAD) {
        return Err(Issue::Declaration);
    }
    let asset = health::field_guid(f).map_err(|_| Issue::Window)?;
    let package = rpc::asset(s, asset).ok_or(Issue::Asset)?;
    if package != AUDIO && pairing(package).is_none() {
        return Ok(None);
    }
    values::function(s, f, COMPONENT, 1, NAME, 4190414042)?;
    values::owner(s, f, Some("ReplayEffect"))?;
    let controller = if version.starts_with("11.")
        || matches!(
            version,
            "12.00" | "12.01" | "12.02" | "12.03" | "12.04" | "12.05" | "12.06"
        ) {
        JANUS
    } else {
        REPLAY
    };
    if actors.class_at(f) != Some(controller) {
        return Err(Issue::Actor);
    }
    let slots: &[u32] = match rows.len() {
        7 => &[0, 1, 10, 22, 23, 24, 25],
        8 if package == AUDIO => &[0, 1, 2, 10, 22, 23, 24, 25],
        _ => return Err(Issue::Window),
    };
    for (&h, row) in slots.iter().zip(rows) {
        let (name, crc) = signature(h).ok_or(Issue::Declaration)?;
        if !rpc::same(f, row) || !rpc::argument(s, row, ARGS, h, name, crc) {
            return Err(Issue::Declaration);
        }
    }
    let [.., obj, point, rot, alliance, clock] = rows else {
        return Err(Issue::Window);
    };
    if s.field(ARGS, 11) != Some(("58", 1012937640))
        || s.field(ARGS, 12) != Some(("100", 2873024973))
    {
        return Err(Issue::Declaration);
    }
    if health::field_guid(&rows[1]).ok() != Some(0) || rpc::raw_byte(alliance, 3) != Some(3) {
        return Err(Issue::Window);
    }
    let start = health::field_float(clock)
        .ok()
        .filter(|v| *v > 0.)
        .ok_or(Issue::Window)?;
    let (event, (tag, target)) = objects(obj).ok_or(Issue::Window)?;
    rendered(obj, EffectArrayKind::Object).ok_or(Issue::Projection)?;
    if s.field(TAGS, tag) != Some(("FXC.EffectContext", 0)) || target == 0 || target & 1 != 0 {
        return Err(Issue::Context);
    }
    let sound = match event {
        Some((t, id)) if package == AUDIO && s.field(TAGS, t) == Some(("FXC.StartEvent", 0)) => {
            Some(sound(s, id).ok_or(Issue::Asset)?.to_owned())
        }
        None if package != AUDIO => None,
        _ => return Err(Issue::Context),
    };
    let intensity = if slots.len() == 8 {
        Some(intensity(s, &rows[2]).ok_or(Issue::Window)?)
    } else {
        None
    };
    Ok(Some(Pending {
        first,
        last: Position::new(clock, first.field_row_ordinal + rows.len() as u64 - 1),
        target,
        package: package.to_owned(),
        sound,
        intensity,
        location: rpc::vector(point).ok_or(Issue::Window)?,
        rotation: rotation(rot).ok_or(Issue::Window)?,
        start,
    }))
}

#![forbid(unsafe_code)]

//! An allowlist, including for the hit result: never serialize text supplied
//! by the recording (even the bone name). Only closed enums produce strings.
use super::*;
use std::fmt::{self, Write};
use vrf_base::json::{finite, finite64};

trait Json {
    fn write_json(&self, out: &mut String) -> fmt::Result;
}

impl VisionEffectsHistory {
    /// Serialize the summary and all event streams. Player and object IDs
    /// are replay-local. No replay-provided strings are written.
    pub fn to_redacted_json(&self) -> String {
        let mut out = String::new();
        self.write_json(&mut out).expect("formatting into a String");
        out
    }
}

macro_rules! number {
    ($($t:ty),+) => {$(
        impl Json for $t {
            fn write_json(&self, out: &mut String) -> fmt::Result {
                write!(out, "{self}")
            }
        }
    )+}
}
number!(u8, u32, usize, i16, i32, i64, bool);

impl Json for f32 {
    fn write_json(&self, out: &mut String) -> fmt::Result {
        write!(out, "{}", finite(*self))
    }
}
impl Json for f64 {
    fn write_json(&self, out: &mut String) -> fmt::Result {
        write!(out, "{}", finite64(*self))
    }
}
impl<T: Json> Json for Option<T> {
    fn write_json(&self, out: &mut String) -> fmt::Result {
        match self {
            Some(v) => v.write_json(out),
            None => out.write_str("null"),
        }
    }
}
impl<T: Json> Json for [T; 3] {
    fn write_json(&self, out: &mut String) -> fmt::Result {
        self.as_slice().write_json(out)
    }
}
impl<T: Json> Json for [T] {
    fn write_json(&self, out: &mut String) -> fmt::Result {
        out.push('[');
        for (i, v) in self.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            v.write_json(out)?;
        }
        out.write_char(']')
    }
}

macro_rules! labels {
    ($($t:ty),+) => {$(
        impl Json for $t {
            fn write_json(&self, out: &mut String) -> fmt::Result {
                write!(out, "\"{self:?}\"")
            }
        }
    )+}
}
labels!(
    FlashKind,
    NearsightKind,
    PathSampleSource,
    FlashExplosionEvidence,
    FlashHitCorrelation,
    FlashDurationSource,
    NearsightHitCorrelation
);

macro_rules! fields {
    ($t:ty, $first:ident $(,$field:ident)* $(,)?) => {
        impl Json for $t {
            fn write_json(&self, out: &mut String) -> fmt::Result {
                out.push_str(concat!("{\"",stringify!($first),"\":"));
                self.$first.write_json(out)?;
                $(
                    out.push_str(concat!(",\"",stringify!($field),"\":"));
                    self.$field.write_json(out)?;
                )*
                out.write_char('}')
            }
        }
    };
}

impl Json for VisionEffectsHistory {
    fn write_json(&self, out: &mut String) -> fmt::Result {
        out.push_str("{\"summary\":");
        self.summary().write_json(out)?;
        out.push_str(",\"flashes\":");
        self.flashes.write_json(out)?;
        out.push_str(",\"nearsights\":");
        self.nearsights.write_json(out)?;
        out.write_char('}')
    }
}
fields!(
    VisionEffectsSummary,
    flash_casts,
    flash_path_samples,
    flash_explosions,
    breach_exit_hits,
    flash_hits,
    unresolved_flash_hits,
    nearsight_casts,
    nearsight_path_samples,
    nearsight_activations,
    nearsight_hits,
    nearsight_effect_ends
);
fields!(Flashes, casts, path_samples, explosions, hits);
fields!(
    Nearsights,
    casts,
    path_samples,
    activations,
    hits,
    effect_ends
);
fields!(Moment, time_ms, packet_id);
fields!(FVector, x, y, z);
fields!(FRotator, pitch, yaw, roll);
fields!(Player, character_net_guid, player_state_net_guid);
macro_rules! trajectory {
    ($cast:ty,$sample:ty) => {
        fields!(
            $cast,
            at,
            actor_net_guid,
            kind,
            caster,
            location,
            rotation,
            velocity
        );
        fields!(
            $sample,
            at,
            actor_net_guid,
            kind,
            sample_index,
            source,
            location,
            rotation,
            linear_velocity,
            angular_velocity,
            server_frame
        );
    };
}
trajectory!(FlashCast, FlashPathSample);
trajectory!(NearsightCast, NearsightPathSample);
fields!(
    FlashExplosion,
    at,
    actor_net_guid,
    kind,
    source_actor_net_guid,
    location,
    evidence,
    max_flash_duration_seconds,
    breach_exit_hit
);
fields!(
    BreachExitHit,
    flags,
    trace_fraction,
    location,
    normal,
    impact_point,
    impact_normal,
    trace_start,
    trace_end,
    penetration_depth,
    item,
    physical_material_net_guid,
    actor_net_guid,
    component_net_guid,
    face_index,
    element_index
);
fields!(
    FlashHit,
    at,
    actor_net_guid,
    kind,
    target,
    duration_seconds,
    blind_id,
    effect_id,
    blind_config_net_guid,
    causing_actor_net_guid,
    start_movement_time,
    correlation,
    duration_source
);
fields!(
    NearsightActivation,
    at,
    actor_net_guid,
    kind,
    source_actor_net_guid,
    location
);
fields!(
    NearsightHit,
    at,
    actor_net_guid,
    kind,
    target,
    duration_seconds,
    duration_until_removed,
    effect_id,
    effect_container_net_guid,
    effect_context_net_guid,
    start_movement_time,
    correlation,
    ended_at,
    observed_duration_seconds
);
fields!(
    NearsightEffectEnded,
    at,
    applied_at,
    actor_net_guid,
    kind,
    target,
    effect_id,
    start_movement_time,
    stop_movement_time,
    observed_duration_seconds
);

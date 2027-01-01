#![forbid(unsafe_code)]

//! Only numeric evidence and enum labels are shared. Never interpolate
//! either replay-supplied string, even for an apparently familiar path.

use super::{FootstepEvent, FootstepHistory, FootstepKind};
use std::fmt::{self, Write};
use vrf_base::json::Optional;

fn vector(out: &mut impl Write, value: Option<[f64; 3]>) -> fmt::Result {
    match value {
        Some([x, y, z]) if x.is_finite() && y.is_finite() && z.is_finite() => {
            write!(out, "[{x},{y},{z}]")
        }
        _ => out.write_str("null"),
    }
}

impl fmt::Debug for FootstepEvent {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.write_redacted(out)
    }
}

impl FootstepEvent {
    fn write_redacted(&self, out: &mut impl Write) -> fmt::Result {
        let kind = match self.kind {
            FootstepKind::Footstep => "Footstep",
            FootstepKind::JumpLaunch => "JumpLaunch",
            FootstepKind::JumpLand => "JumpLand",
        };
        write!(
            out,
            concat!(
                r#"{{"time_ms":{},"packet_index":{},"actor_net_guid":{},"object_net_guid":{},"#,
                r#""channel_index":{},"kind":"{}","character_net_guid":{},"#,
                r#""player_state_net_guid":{},"player_slot":{},"location":"#
            ),
            self.time_ms,
            self.packet_index,
            self.actor_net_guid,
            self.object_net_guid,
            self.channel_index,
            kind,
            Optional(self.character_net_guid),
            Optional(self.player_state_net_guid),
            Optional(self.player_slot)
        )?;
        vector(out, self.location)?;
        out.write_str(r#","rotation":"#)?;
        vector(out, self.rotation)?;
        let finite = |n: Option<f32>| Optional(n.filter(|v| v.is_finite()));
        write!(
            out,
            r#","surface":{},"intensity":{},"start_movement_time":{}}}"#,
            finite(self.surface),
            finite(self.intensity),
            finite(self.start_movement_time)
        )
    }
}

impl FootstepHistory {
    /// Deterministic JSON with no subjects or paths. Only replay-local
    /// numeric references, measurements and event labels are included.
    pub fn to_redacted_json(&self) -> String {
        let counts = self.counts();
        let mut out = format!(
            r#"{{"counts":{{"footsteps":{},"jump_launches":{},"jump_lands":{}}},"events":["#,
            counts.footsteps, counts.jump_launches, counts.jump_lands
        );
        for (i, event) in self.events.iter().enumerate() {
            if i != 0 {
                out.push(',');
            }
            event.write_redacted(&mut out).expect("writing to String");
        }
        out.push_str("]}\n");
        out
    }
}

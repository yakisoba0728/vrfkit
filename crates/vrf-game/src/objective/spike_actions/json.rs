#![forbid(unsafe_code)]

use super::SpikeActionsReport;
use std::fmt::Write;
use vrf_base::json::{Optional, ascii, finite64};

fn position(out: &mut String, location: Option<[f64; 3]>) {
    if let Some([x, y, z]) = location {
        write!(out, "[{},{},{}]", finite64(x), finite64(y), finite64(z)).unwrap();
    } else {
        out.push_str("null");
    }
}

macro_rules! context {
    ($out:ident,$row:ident) => {{
        write!(
            $out,
            concat!(
                "\"round_number\":{},\"actor_net_guid\":{},\"player_subject\":{},",
                "\"site\":{},\"location\":"
            ),
            Optional($row.round_number),
            Optional($row.actor_net_guid),
            Optional($row.player_subject),
            Optional($row.site.as_deref().map(ascii))
        )
        .unwrap();
        position(&mut $out, $row.location);
    }};
}

macro_rules! attempt {
    ($out:ident,$row:ident) => {{
        context!($out, $row);
        write!(
            $out,
            concat!(
                ",\"start_ms\":{},\"end_ms\":{},\"duration_ms\":{},",
                "\"outcome\":\"{:?}\",\"is_fake\":{},\"was_killed_mid_action\":{}"
            ),
            $row.start_ms,
            Optional($row.end_ms),
            Optional($row.duration_ms),
            $row.outcome,
            $row.is_fake,
            $row.was_killed_mid_action
        )
        .unwrap();
    }};
}

fn open(out: &mut String, index: usize) {
    if index > 0 {
        out.push(',');
    }
    out.push('{');
}

impl SpikeActionsReport {
    /// Compact JSON with a final LF. Kinds and outcomes use Rust variant names.
    pub fn to_json(&self) -> String {
        let mut out = String::from("{\"events\":[");
        for (i, row) in self.events.iter().enumerate() {
            open(&mut out, i);
            context!(out, row);
            write!(
                out,
                ",\"time_ms\":{},\"packet_id\":{},\"kind\":\"{:?}\"}}",
                row.time_ms, row.packet_id, row.kind
            )
            .unwrap();
        }
        out.push_str("],\"plant_attempts\":[");
        for (i, row) in self.plant_attempts.iter().enumerate() {
            open(&mut out, i);
            attempt!(out, row);
            out.push('}');
        }
        out.push_str("],\"defuse_attempts\":[");
        for (i, row) in self.defuse_attempts.iter().enumerate() {
            open(&mut out, i);
            attempt!(out, row);
            write!(
                out,
                ",\"reached_half_defuse\":{},\"half_defuse_ms\":{}}}",
                row.reached_half_defuse,
                Optional(row.half_defuse_ms)
            )
            .unwrap();
        }
        writeln!(
            out,
            concat!(
                "],\"fake_plants\":{},\"fake_defuses\":{},\"half_defuses\":{},",
                "\"planter_kills\":{},\"defuser_kills\":{},\"drops\":{}}}"
            ),
            self.fake_plants,
            self.fake_defuses,
            self.half_defuses,
            self.planter_kills,
            self.defuser_kills,
            self.drops
        )
        .unwrap();
        out
    }
}

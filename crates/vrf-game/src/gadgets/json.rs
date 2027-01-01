#![forbid(unsafe_code)]

use super::{GadgetLifecycle, GadgetsReport};
use std::fmt::{self, Debug, Write};
use vrf_base::json::{Optional, ascii};

fn counts(out: &mut String, rows: &std::collections::BTreeMap<impl Debug, usize>) {
    out.push('{');
    for (i, (key, n)) in rows.iter().enumerate() {
        if i != 0 {
            out.push(',');
        }
        write!(out, "\"{key:?}\":{n}").unwrap();
    }
    out.push('}');
}

struct Point([f64; 3]);

impl fmt::Display for Point {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [x, y, z] = self.0;
        if self.0.iter().all(|v| v.is_finite()) {
            write!(f, "[{x},{y},{z}]")
        } else {
            f.write_str("null")
        }
    }
}

impl GadgetLifecycle {
    fn write_json(&self, out: &mut String) {
        write!(
            out,
            concat!(
                "{{\"actor_net_guid\":{},\"class_path\":{},\"archetype_path\":{},",
                "\"kind\":\"{:?}\",\"agent_hint\":{},\"owner_player\":{},",
                "\"round_number\":{},\"spawn_ms\":{},\"end_ms\":{},\"duration_ms\":{},",
                "\"spawn_location\":{},\"last_location\":{},\"termination\":\"{:?}\",",
                "\"destroyed_by_player\":{},\"events\":["
            ),
            self.actor_net_guid,
            ascii(self.class_path),
            Optional(self.archetype_path.as_deref().map(ascii)),
            self.kind,
            Optional(self.agent_hint.as_deref().map(ascii)),
            Optional(self.owner_player.as_deref().map(ascii)),
            Optional(self.round_number),
            self.spawn_ms,
            Optional(self.end_ms),
            Optional(self.duration_ms),
            Optional(self.spawn_location.map(Point)),
            Optional(self.last_location.map(Point)),
            self.termination,
            Optional(self.destroyed_by_player.as_deref().map(ascii)),
        )
        .unwrap();
        for (i, e) in self.events.iter().enumerate() {
            if i != 0 {
                out.push(',');
            }
            write!(
                out,
                "{{\"time_ms\":{},\"kind\":\"{:?}\"}}",
                e.time_ms, e.kind
            )
            .unwrap();
        }
        out.push_str("]}");
    }
}

impl GadgetsReport {
    /// Deterministic ASCII JSON with a final newline. Counts omit zero entries.
    pub fn to_json(&self) -> String {
        let mut out = String::from("{\"by_kind\":");
        counts(&mut out, &self.by_kind);
        out.push_str(",\"by_termination\":");
        counts(&mut out, &self.by_termination);
        out.push_str(",\"gadgets\":[");
        for (i, g) in self.gadgets.iter().enumerate() {
            if i != 0 {
                out.push(',');
            }
            g.write_json(&mut out);
        }
        out.push_str("]}\n");
        out
    }
}

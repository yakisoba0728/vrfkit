#![forbid(unsafe_code)]

use super::StatusesReport;
use std::fmt::Write;
use vrf_base::json::{Optional as Opt, ascii};

impl StatusesReport {
    /// Deterministic JSON with replay-local numeric identities and a final LF.
    pub fn to_json(&self) -> String {
        let mut out = String::from("{\"counts\":{");
        for (i, (category, count)) in self.counts.iter().enumerate() {
            if i != 0 {
                out.push(',');
            }
            write!(out, "{}:{}", ascii(category.label()), count).unwrap();
        }
        out.push_str("},\"events\":[");
        for (i, e) in self.events.iter().enumerate() {
            if i != 0 {
                out.push(',');
            }
            write!(
                out,
                concat!(
                    "{{\"round_number\":{},\"time_ms\":{},\"packet_id\":{},",
                    "\"category\":{},\"kind_label\":{},\"phase\":{},",
                    "\"target_actor_guid\":{},\"target_player\":{},",
                    "\"source_actor_guid\":{},\"source_player\":{},",
                    "\"magnitude\":{},\"source_class\":{}}}"
                ),
                Opt(e.round_number),
                e.time_ms,
                e.packet_id,
                ascii(e.category.label()),
                ascii(e.kind_label),
                ascii(e.phase.label()),
                Opt(e.target_actor_guid),
                Opt(e.target_player),
                Opt(e.source_actor_guid),
                Opt(e.source_player),
                Opt(e.magnitude.filter(|n| n.is_finite())),
                Opt(e.source_class.as_deref().map(ascii))
            )
            .unwrap();
        }
        out.push_str("],\"intervals\":[");
        for (i, v) in self.intervals.iter().enumerate() {
            if i != 0 {
                out.push(',');
            }
            write!(out,concat!(
                "{{\"start_ms\":{},\"end_ms\":{},\"duration_ms\":{},\"category\":{},",
                "\"target_player\":{},\"source_player\":{},\"start_event\":{},\"end_event\":{}}}"),
                v.start_ms,v.end_ms,v.duration_ms,ascii(v.category.label()),
                Opt(v.target_player),Opt(v.source_player),v.start_event,v.end_event).unwrap();
        }
        out.push_str("]}\n");
        out
    }
}

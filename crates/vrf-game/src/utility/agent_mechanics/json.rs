#![forbid(unsafe_code)]

use super::{AgentMechanicEvent, AgentMechanicsReport};
use std::fmt::{self, Write};
use vrf_base::json::{Optional, ascii};

impl AgentMechanicsReport {
    /// Deterministic ASCII JSON with a final newline. Kinds use their Rust names.
    pub fn to_json(&self) -> String {
        let mut out = String::from("{\"by_agent\":{");
        for (i, (agent, n)) in self.by_agent.iter().enumerate() {
            if i != 0 {
                out.push(',');
            }
            write!(out, "{}:{n}", ascii(agent)).unwrap();
        }
        out.push_str("},\"by_kind\":{");
        for (i, (kind, n)) in self.by_kind.iter().enumerate() {
            if i != 0 {
                out.push(',');
            }
            write!(out, "\"{kind:?}\":{n}").unwrap();
        }
        out.push_str("},\"events\":[");
        for (i, event) in self.events.iter().enumerate() {
            if i != 0 {
                out.push(',');
            }
            event.write_json(&mut out).unwrap();
        }
        out.push_str("]}\n");
        out
    }
}

impl AgentMechanicEvent {
    fn write_json(&self, out: &mut String) -> fmt::Result {
        write!(
            out,
            concat!(
                "{{\"round_number\":{},\"time_ms\":{},\"packet_id\":{},",
                "\"agent_code\":{},\"kind\":\"{:?}\",\"detail_label\":{},",
                "\"actor_net_guid\":{},\"owner_player\":{},\"target_player\":{},",
                "\"location\":"
            ),
            Optional(self.round_number),
            self.time_ms,
            self.packet_id,
            ascii(self.agent_code),
            self.kind,
            ascii(self.detail_label),
            self.actor_net_guid,
            Optional(self.owner_player),
            Optional(self.target_player)
        )?;
        if let Some([x, y, z]) = self.location.filter(|p| p.iter().all(|v| v.is_finite())) {
            write!(out, "[{x},{y},{z}]")?;
        } else {
            out.push_str("null");
        }
        write!(out, ",\"source_class\":{}}}", ascii(self.source_class))
    }
}

//! Server timeline groups and the shared Event / Checkpoint envelope.
#![forbid(unsafe_code)]

use crate::{add_f32, add_fstring, add_i32, add_u32, chunk, size};

/// Raw envelope without a chunk tag. The times and metadata need not agree
/// with the payload, which lets tests isolate each validation rule.
pub fn event_body(
    id: &str,
    group: &str,
    metadata: &str,
    start: u32,
    end: u32,
    payload: &[u8],
) -> Vec<u8> {
    let mut out = Vec::new();
    envelope(&mut out, [id, group, metadata], start, end, payload.len());
    out.extend_from_slice(payload);
    out
}

pub(crate) fn envelope(out: &mut Vec<u8>, labels: [&str; 3], start: u32, end: u32, len: usize) {
    for text in labels {
        add_fstring(out, text);
    }
    add_u32(out, start);
    add_u32(out, end);
    add_i32(out, size(len));
}

/// Fixed-word payload, with the unqualified enum label supplied by the caller.
pub fn event_payload(tag: u32, words: &[u32], label: &str, seconds: f32) -> Vec<u8> {
    let mut out = Vec::new();
    add_u32(&mut out, tag);
    for &word in words {
        add_u32(&mut out, word);
    }
    add_label(&mut out, label, seconds);
    out
}

fn add_label(out: &mut Vec<u8>, label: &str, seconds: f32) {
    add_fstring(out, &format!("EReplayEventGroup::{label}"));
    add_f32(out, seconds);
}

/// Measured groups. Round and switch indices are zero-based. Character
/// references are dynamic network GUIDs, with zero for an absent instigator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventKind {
    RoundStarted(u32),
    SwitchTeams(u32),
    SpikePlanted,
    SpikeDefused,
    SpikeExploded,
    CharacterDeath { instigator: u32, victim: u32 },
    CharacterUltimateUsed(u32),
    Bookmark,
}

impl EventKind {
    pub fn at(self, time_ms: u32) -> Event {
        let seconds = time_ms as f32 / 1000.;
        let payload = |tag, words: &[u32], label| event_payload(tag, words, label, seconds);
        let (group, data) = match self {
            Self::RoundStarted(n) => ("roundStarted", payload(2, &[n], "RoundStart")),
            Self::SwitchTeams(n) => ("switchTeams", payload(3, &[n], "SwitchTeams")),
            Self::SpikePlanted => ("spikePlanted", payload(4, &[], "SpikePlanted")),
            Self::SpikeDefused => ("spikeDefused", payload(5, &[], "SpikeDefused")),
            Self::SpikeExploded => ("spikeExploded", payload(6, &[], "SpikeExploded")),
            Self::CharacterDeath { instigator, victim } => (
                "characterDeath",
                payload(8, &[instigator, victim], "CharacterDeath"),
            ),
            Self::CharacterUltimateUsed(id) => (
                "characterUltimateUsed",
                payload(11, &[id], "CharacterUltimateUsed"),
            ),
            Self::Bookmark => {
                let mut bytes = 12u32.to_le_bytes().to_vec();
                let synthetic = [8, 4, 4, 4, 12].map(|n| "0".repeat(n)).join("-");
                add_fstring(&mut bytes, &synthetic);
                add_label(&mut bytes, "Bookmark", seconds);
                ("bookmark", bytes)
            }
        };
        let metadata = match self {
            Self::RoundStarted(n) | Self::SwitchTeams(n) => n.to_string(),
            _ => String::new(),
        };
        Event {
            id: format!("test-{group}-{time_ms}"),
            group: group.to_owned(),
            metadata,
            time1: time_ms,
            time2: time_ms,
            payload: data,
        }
    }
}

/// Editable event. The fields stay public for custom groups and malformed cases.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Event {
    pub id: String,
    pub group: String,
    pub metadata: String,
    pub time1: u32,
    pub time2: u32,
    pub payload: Vec<u8>,
}

impl Event {
    pub fn body(&self) -> Vec<u8> {
        event_body(
            &self.id,
            &self.group,
            &self.metadata,
            self.time1,
            self.time2,
            &self.payload,
        )
    }

    pub fn chunk(&self) -> Vec<u8> {
        chunk(3, &self.body())
    }
}

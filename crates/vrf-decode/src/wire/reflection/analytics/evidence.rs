#![forbid(unsafe_code)]

//! Additional observations that support applying a label to a numeric code.
//! Count all observed combinations, even when the supporting evidence disagrees.

use super::{Decoder, FieldRecord, Metric, Numeric, PacketSchema, Result, Scope};
use crate::reflection::MethodCall;
use std::collections::BTreeMap;
use vrf_records::ActorRecord;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum WinnerWrites {
    Neither,
    StateOnly,
    ClientOnly,
    BothAgree,
    BothDisagree,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CompletionEvidence {
    pub winners: WinnerWrites,
    pub checkpoints: u32,
    pub round_starts: u32,
    pub played_rounds: Option<u32>,
    pub deciding_win: bool,
    pub surrender_awards: Option<bool>,
    pub tied: bool,
    pub draw_vote_passed: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct CompletionJoint {
    pub code: u8,
    pub winners: WinnerWrites,
    pub checkpoint_mismatch: bool,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CompletionCounts {
    pub observations: BTreeMap<CompletionJoint, u64>,
}

impl CompletionEvidence {
    fn supports(self, code: u8) -> bool {
        let complete = self.round_starts != 0 && self.played_rounds == Some(self.round_starts);
        let consistent = self.checkpoints == self.round_starts;
        match (code, self.winners, self.surrender_awards) {
            (1, WinnerWrites::BothAgree, Some(false)) => {
                complete && consistent && self.deciding_win && !self.tied && !self.draw_vote_passed
            }
            (5, WinnerWrites::BothAgree, Some(true)) => {
                consistent
                    && !self.draw_vote_passed
                    && self.played_rounds.and_then(|p| p.checked_add(1)) == Some(self.round_starts)
            }
            (6, WinnerWrites::Neither, Some(false)) => {
                complete
                    && !self.deciding_win
                    && self.tied
                    && self.draw_vote_passed
                    && self.round_starts.checked_add(1) == Some(self.checkpoints)
            }
            _ => false,
        }
    }
}

impl CompletionCounts {
    pub fn observe(&mut self, state: &Numeric, evidence: CompletionEvidence) -> Option<Numeric> {
        if state.metric != Metric::CompletionState || state.compatible_checksum != 1086860633 {
            return None;
        }
        let code = u8::try_from(state.raw).ok()?;
        let joint = CompletionJoint {
            code,
            winners: evidence.winners,
            checkpoint_mismatch: evidence.checkpoints != evidence.round_starts,
        };
        *self.observations.entry(joint).or_default() += 1;
        let mut sample = state.clone();
        sample.label = if evidence.supports(code) {
            sample.label(Scope::Main)
        } else {
            None
        };
        Some(sample)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ControllerEvidence {
    pub assignment_ms: u32,
    pub view_owner_write_ms: u32,
    pub view_actor_net_guid: u32,
    pub slot: u32,
    pub matching_nonzero_views: u32,
    pub prior_matches: u32,
}

impl ControllerEvidence {
    fn supports(self, row: &FieldRecord) -> bool {
        row.group_path.as_ref() == "/Script/ShooterGame.OwnerExclusivePlayerInfo"
            && self.assignment_ms != 0
            && row.time_ms == self.assignment_ms
            && self.view_owner_write_ms == row.time_ms
            && self.view_actor_net_guid != 0
            && self.view_actor_net_guid == row.actor_net_guid
            && self.matching_nonzero_views == 1
            && self.prior_matches == 0
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ReadyingEvidence<'a> {
    pub live_open: &'a ActorRecord,
    pub readying_net_guid: u32,
    pub readying_ms: u32,
    pub hand_ms: u32,
    pub idle_ms: u32,
    pub overridden: bool,
    pub shortest_one_ms: u32,
    pub longest_two_ms: u32,
}

impl ReadyingEvidence<'_> {
    fn supports(self, schema: PacketSchema<'_>, row: &FieldRecord, code: u32) -> bool {
        let open = self.live_open;
        let Some(duration) = self.idle_ms.checked_sub(row.time_ms) else {
            return false;
        };
        let ready = self.readying_net_guid;
        let timing = match code {
            1 => duration >= self.shortest_one_ms,
            2 => duration > 0 && duration <= self.longest_two_ms,
            _ => false,
        };
        timing
            && self.shortest_one_ms > self.longest_two_ms
            && self.longest_two_ms > 0
            && !self.overridden
            && self.readying_ms == row.time_ms
            && self.hand_ms == row.time_ms
            && open.event == "open"
            && open.packet_id <= row.packet_id
            && open.time_ms <= row.time_ms
            && open.channel_index == row.channel_index
            && open.actor_net_guid == row.actor_net_guid
            && open
                .class_path
                .as_deref()
                .is_some_and(|s| s.starts_with("/Game/Equippables/Guns/") && s.ends_with("_C"))
            && row.object_net_guid == Some(ready)
            && (ready | row.actor_net_guid) & 1 == 0
            && schema.guid(ready) == Some(("ReadyingState", Some(row.actor_net_guid)))
    }
}

impl Decoder {
    fn contextual(
        self,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        scope: Scope,
        crc: u32,
        accept: impl Fn(&Numeric) -> bool,
    ) -> Option<Result<Vec<Numeric>>> {
        if row.compatible_checksum != Some(crc) {
            return None;
        }
        let mut result = self.analytics(schema, row, scope)?;
        if let (Scope::Main, Ok(items)) = (scope, &mut result) {
            for item in items {
                if accept(item) {
                    item.label = item.label(scope)
                }
            }
        }
        Some(result)
    }
    pub fn controller_status(
        self,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        scope: Scope,
        evidence: ControllerEvidence,
    ) -> Option<Result<Vec<Numeric>>> {
        self.contextual(schema, row, scope, 1349268968, |n| {
            n.indices.as_slice() == [evidence.slot] && evidence.supports(row)
        })
    }
    pub fn readying_speed(
        self,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        scope: Scope,
        evidence: ReadyingEvidence<'_>,
    ) -> Option<Result<Vec<Numeric>>> {
        self.contextual(schema, row, scope, 3151779304, |n| {
            evidence.supports(schema, row, n.raw)
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum RequestMethod {
    Cancel,
    Fulfill,
    Make,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RequestState {
    pub method: RequestMethod,
    pub raw: u8,
    pub label: Option<&'static str>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RequestCounts {
    pub observations: BTreeMap<(RequestMethod, u8, bool, bool), u64>,
}

impl RequestCounts {
    pub fn observe(&mut self, call: &MethodCall) -> Option<RequestState> {
        let m = call.method;
        if m.receiver != "/Script/ShooterGame.GunRequestComponent_ClassNetCache" {
            return None;
        }
        let method = match (m.handle, m.name, m.compatible_checksum) {
            (0, "NetMulticastCancelGunRequest", 4271824674) => RequestMethod::Cancel,
            (1, "NetMulticastFulfillGunRequest", 1564672233) => RequestMethod::Fulfill,
            (2, "NetMulticastMakeGunRequest", 1542813171) => RequestMethod::Make,
            _ => return None,
        };
        let p = call.argument(1)?;
        if (p.compatible_checksum, p.bit_count) != (2305320373, 2) {
            return None;
        }
        let request = call.gun_request()?;
        let raw = request.request_state;
        let gun = request.requested_gun != 0;
        let payer = request.fulfilling_player.is_some_and(|p| p != 0);
        *self
            .observations
            .entry((method, raw, gun, payer))
            .or_default() += 1;
        let label = match (method, raw, gun, request.fulfilling_player) {
            (RequestMethod::Cancel, 0, false, None) => Some("requested_gun_cleared"),
            (RequestMethod::Make, 1, true, None) | (RequestMethod::Fulfill, 1, true, Some(1..)) => {
                Some("requested_gun_present")
            }
            _ => None,
        };
        Some(RequestState { method, raw, label })
    }
}

//! Aggregate only. Keep original identities and ordered observations with
//! the caller. Counters include contradictory and unknown numeric codes.

use super::{Decoder, Error, FieldRecord, Metric, Numeric, PacketSchema, Scope};
use crate::wire::reflection::MethodCall;
use std::collections::BTreeMap;

/// Presence and agreement of the checked GameState and client WinningTeam
/// writes, after resolving each to a registered team in this match.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum WinnerWrites {
    Neither,
    StateOnly,
    ClientOnly,
    BothAgree,
    BothDisagree,
}

/// Independent observations from a completed scan of one replay. Use
/// [None] for missing round evidence. A zero count must be observed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CompletionEvidence {
    pub winners: WinnerWrites,
    pub checkpoints: u32,
    pub round_starts: u32,
    pub played_rounds: Option<u32>,
    /// Final played round won by the leading team on both winner paths.
    pub deciding_win: bool,
    /// A nonempty terminal suffix of Surrendered awards, all to the winner.
    /// Some(false) means the complete round sequence contains no awards.
    pub surrender_awards: Option<bool>,
    pub tied: bool,
    /// The affirmative draw option reached its positive threshold.
    pub draw_vote_passed: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct CompletionJoint {
    pub code: u8,
    pub winners: WinnerWrites,
    /// Compare checkpoint count to roundStarted count, before any filtering.
    pub checkpoint_mismatch: bool,
}

/// Count one main-stream CompletionState and its independent evidence per
/// replay. Missing winner writes alone can never establish a draw.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CompletionCounts {
    pub observations: BTreeMap<CompletionJoint, u64>,
}

impl CompletionCounts {
    /// Return the same sample with a label only on a corroborated ending.
    /// Non-completion samples are unrelated. No match is excluded.
    pub fn observe(&mut self, state: &Numeric, e: CompletionEvidence) -> Option<Numeric> {
        if state.metric != Metric::CompletionState || state.compatible_checksum != 1086860633 {
            return None;
        }
        let code = u8::try_from(state.raw).ok()?;
        let key = CompletionJoint {
            code,
            winners: e.winners,
            checkpoint_mismatch: e.checkpoints != e.round_starts,
        };
        *self.observations.entry(key).or_default() += 1;
        let played = e.played_rounds == Some(e.round_starts) && e.round_starts > 0;
        let corroborated = match (code, e.winners, e.surrender_awards) {
            (1, WinnerWrites::BothAgree, Some(false)) => {
                played
                    && !key.checkpoint_mismatch
                    && e.deciding_win
                    && !e.tied
                    && !e.draw_vote_passed
            }
            (5, WinnerWrites::BothAgree, Some(true)) => {
                !key.checkpoint_mismatch
                    && !e.draw_vote_passed
                    && e.played_rounds
                        .is_some_and(|p| p.checked_add(1) == Some(e.round_starts))
            }
            (6, WinnerWrites::Neither, Some(false)) => {
                played
                    && !e.deciding_win
                    && e.tied
                    && e.draw_vote_passed
                    && e.round_starts.checked_add(1) == Some(e.checkpoints)
            }
            _ => false,
        };
        let mut result = state.clone();
        result.label = if corroborated {
            state.measured_label(Scope::Main)
        } else {
            None
        };
        Some(result)
    }
}

/// Evidence for one independently verified PlayerState.Owner assignment.
/// Count views of the same player whose nonzero owner matches that
/// controller, at the end of the indicated millisecond. Supply the original
/// status row and sparse slot from that vote, never a retained substitute.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ControllerEvidence {
    pub assignment_ms: u32,
    pub view_owner_write_ms: u32,
    /// Transient join key. It never enters the result.
    pub view_actor_net_guid: u32,
    pub slot: u32,
    pub matching_nonzero_views: u32,
    /// Same lookup one millisecond before the assignment.
    pub prior_matches: u32,
}

impl Decoder {
    /// Return all explicit status writes in this window. Only the indicated
    /// fresh, uniquely matched owner view can describe an assignment.
    /// The label makes no claim about AFK, connectivity or a reconnect.
    pub fn controller_status(
        self,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        scope: Scope,
        evidence: ControllerEvidence,
    ) -> Option<Result<Vec<Numeric>, Error>> {
        if row.compatible_checksum != Some(1349268968) {
            return None;
        }
        let mut samples = self.analytics(schema, row, scope)?;
        if scope == Scope::Main
            && row.group_path.as_ref() == crate::groups::OWNER_EXCLUSIVE_PLAYER_INFO
            && evidence.assignment_ms > 0
            && row.time_ms == evidence.assignment_ms
            && evidence.view_actor_net_guid != 0
            && row.actor_net_guid == evidence.view_actor_net_guid
            && evidence.view_owner_write_ms == evidence.assignment_ms
            && evidence.matching_nonzero_views == 1
            && evidence.prior_matches == 0
        {
            if let Ok(items) = &mut samples {
                for item in items {
                    if item.indices.as_slice() == [evidence.slot] {
                        item.label = item.measured_label(scope);
                    }
                }
            }
        }
        Some(samples)
    }
}

/// Independent observations for one uninterrupted gun transition.
/// Use the unique live open at the write. Require exactly one inventory
/// hand assignment for the item and its owner, an entry into ReadyingState,
/// and IdleState as the next state of the same primary machine. Compute both
/// duration bounds on that component, actor lifetime and inventory owner.
/// Discard ambiguous intervals and never pool different owners or streams.
#[derive(Clone, Copy)]
pub struct ReadyingEvidence<'a> {
    pub live_open: &'a crate::ActorRecord,
    pub readying_net_guid: u32,
    pub readying_ms: u32,
    pub hand_ms: u32,
    pub idle_ms: u32,
    /// Any nonzero speed override or always-fast flag in this lifetime.
    pub overridden: bool,
    /// Minimum completed code-1 duration, zero if absent.
    pub shortest_one_ms: u32,
    /// Maximum completed code-2 duration, zero if absent.
    pub longest_two_ms: u32,
}

impl ReadyingEvidence<'_> {
    fn supports(self, schema: PacketSchema<'_>, row: &FieldRecord, code: u32) -> bool {
        let open = self.live_open;
        let Some(duration) = self.idle_ms.checked_sub(row.time_ms) else {
            return false;
        };
        !self.overridden
            && open.event == "open"
            && open.packet_id <= row.packet_id
            && open.time_ms <= row.time_ms
            && open.channel_index == row.channel_index
            && open.actor_net_guid == row.actor_net_guid
            && row.actor_net_guid & 1 == 0
            && open.class_path.as_deref().is_some_and(|class| {
                class.starts_with("/Game/Equippables/Guns/") && class.ends_with("_C")
            })
            && row.object_net_guid == Some(self.readying_net_guid)
            && self.readying_net_guid & 1 == 0
            && schema.guid(self.readying_net_guid)
                == Some(("ReadyingState", Some(row.actor_net_guid)))
            && self.readying_ms == row.time_ms
            && self.hand_ms == row.time_ms
            && self.shortest_one_ms > self.longest_two_ms
            && self.longest_two_ms > 0
            && match code {
                1 => duration >= self.shortest_one_ms,
                2 => duration > 0 && duration <= self.longest_two_ms,
                _ => false,
            }
    }
}

impl Decoder {
    /// Compare an explicit AuthEquipSpeed with its paired readying times.
    /// A raw code by itself can also come from a non-gun or override path.
    pub fn readying_speed(
        self,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        scope: Scope,
        evidence: ReadyingEvidence<'_>,
    ) -> Option<Result<Vec<Numeric>, Error>> {
        if row.compatible_checksum != Some(3151779304) {
            return None;
        }
        let mut samples = self.analytics(schema, row, scope)?;
        if scope == Scope::Main {
            if let Ok(items) = &mut samples {
                for item in items {
                    if evidence.supports(schema, row, item.raw) {
                        item.label = item.measured_label(scope);
                    }
                }
            }
        }
        Some(samples)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum RequestMethod {
    Cancel,
    Fulfill,
    Make,
}

/// Invocation and raw state are independent. A non-null asset occurs on
/// both Make and Fulfill. This says nothing about continued availability.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RequestState {
    pub method: RequestMethod,
    pub raw: u8,
    pub label: Option<&'static str>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RequestCounts {
    /// Method, transmitted state, non-null requested gun, non-null payer.
    pub observations: BTreeMap<(RequestMethod, u8, bool, bool), u64>,
}

impl RequestCounts {
    /// Observe one checked [MethodCall]. Never assemble argument rows
    /// across boundaries. The checkpoint property has a different seed.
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
        let arg = call.argument(1)?;
        if arg.compatible_checksum != 2305320373 || arg.bit_count != 2 {
            return None;
        }
        let request = call.gun_request()?;
        let raw = request.request_state;
        let gun = request.requested_gun != 0;
        let payer = request.fulfilling_player.is_some_and(|id| id != 0);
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

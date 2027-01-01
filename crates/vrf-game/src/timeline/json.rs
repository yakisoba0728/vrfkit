#![forbid(unsafe_code)]

//! Explicit public projection. Do not serialize whole histories or metadata.
mod extended;

use super::{EventMask, Payload, TimelineReport};
use crate::{GameplayKind, buy_requests};
use std::fmt::{self, Display, Write};
use vrf_base::json::{Optional as Opt, ascii};

struct Point([f64; 3]);

impl Display for Point {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [x, y, z] = self.0;
        if self.0.iter().all(|v| v.is_finite()) {
            write!(f, "[{x},{y},{z}]")
        } else {
            f.write_str("null")
        }
    }
}

fn finite(value: Option<impl Into<f64>>) -> Opt<f64> {
    Opt(value.map(Into::into).filter(|v| v.is_finite()))
}

// Only closed game enums with numeric or boolean fields use this formatter.
struct Label<T>(T);
impl<T: fmt::Debug> Display for Label<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        ascii(&format!("{:?}", self.0)).fmt(f)
    }
}

impl TimelineReport {
    /// Deterministic ASCII JSON ending in LF. Payloads contain selected
    /// public fields. Use the typed rows for full evidence. Missing values
    /// are null, locations are in centimeters and identifiers are replay-local.
    /// Reports selecting any [EventMask::EXTENDED] bit use schema version 2.
    /// All other selections retain the original schema version 1 bytes.
    pub fn to_json(&self) -> String {
        let mut out = String::new();
        write!(
            out,
            "{{\"schema_version\":{},\"enabled_mask\":{},\"counts\":{{",
            if self.enabled.intersects(EventMask::EXTENDED) {
                2
            } else {
                1
            },
            self.enabled.bits()
        )
        .unwrap();
        for (i, (category, count)) in self.counts.iter().enumerate() {
            if i != 0 {
                out.push(',');
            }
            write!(out, "\"{}\":{count}", category.as_str()).unwrap();
        }
        out.push_str("},\"events\":[");
        for (i, event) in self.events.iter().enumerate() {
            if i != 0 {
                out.push(',');
            }
            write!(
                out,
                concat!(
                    "{{\"time_ms\":{},\"packet_id\":{},\"tag_order\":{},\"sequence\":{},",
                    "\"category\":\"{}\",\"tag\":\"{}\",\"payload\":"
                ),
                event.time_ms,
                event.packet_id,
                event.tag() as u8,
                event.sequence,
                event.category().as_str(),
                event.tag().as_str()
            )
            .unwrap();
            event.payload.write_json(&mut out);
            out.push('}');
        }
        out.push_str("]}\n");
        out
    }
}

impl Payload {
    fn write_json(&self, out: &mut String) {
        macro_rules! fields {
            ($key:ident = $v:expr $(, $other:ident = $value:expr)* $(,)?) => {
                write!(out, concat!("{{\"", stringify!($key), "\":{}" $(, ",\"", stringify!($other), "\":{}")*, "}}"),
                    $v $(, $value)*).unwrap()
            };
        }
        macro_rules! projectile {
            ($r:ident) => {
                fields!(
                    actor = $r.actor_net_guid,
                    kind = Label($r.kind),
                    location = Opt($r.location.map(|p| Point(p.to_array())))
                )
            };
        }
        use Payload::*;
        match self {
            Gameplay(r) => {
                let kind = ascii(r.kind.as_str());
                match r.kind {
                    GameplayKind::RoundStarted { round_number } => {
                        fields!(kind = kind, round = round_number)
                    }
                    GameplayKind::SwitchTeams { completed_round } => {
                        fields!(kind = kind, completed_round = completed_round)
                    }
                    GameplayKind::CharacterDeath { killer, victim } => fields!(
                        kind = kind,
                        killer = killer.net_guid,
                        victim = victim.net_guid
                    ),
                    GameplayKind::CharacterUltimateUsed { character } => {
                        fields!(kind = kind, character = character.net_guid)
                    }
                    GameplayKind::RoundPhaseObserved(p) => {
                        fields!(kind = kind, phase = p.wire_value())
                    }
                    _ => fields!(kind = kind),
                }
            }
            Damage(r) => fields!(
                damager = r.damage.damager_player_state,
                victim = r.victim_player_state,
                dealt = finite(Some(r.damage.damage_dealt)),
                taken = finite(Some(r.damage.damage_taken)),
                fatal = r.damage.killed_target
            ),
            Fatal(r) => fields!(
                round = Opt(r.round_number),
                victim = r.victim,
                dealer = r.dealer,
                verified_owner = Opt(r.verified_owner)
            ),
            Shot(r) => fields!(
                player = r.parameters.player_state_net_guid,
                weapon = ascii(r.weapon),
                location = Point(r.location.to_array()),
                projectiles = r.vectors.len()
            ),
            SpikeWrite(r) => fields!(bomb = r.bomb.net_guid, value = Label(r.value)),
            SpikeCall(r) => fields!(
                actor = r.first.source.actor_net_guid,
                event = Label(r.event)
            ),
            SpikeClock(r) => fields!(
                bomb = r.bomb.net_guid,
                remaining_s = finite(Some(r.remaining_s))
            ),
            SpikeBeep(r) => fields!(bomb = r.bomb.net_guid, state = Opt(r.state_code)),
            Credit(r) => fields!(
                actor = r.source.actor_net_guid,
                credit = Label(r.credit),
                value = r.value,
                reset = Opt(r.reset.map(Label))
            ),
            Purchase(r) => fields!(
                round = Opt(r.round.map(|v| v.round_number)),
                buyer = Opt(r.buyer_player_state_net_guid),
                owner = Opt(r.owner_player_state_net_guid),
                item = Opt(r.purchaseable_net_guid)
            ),
            SpikeAction(r) => fields!(
                round = Opt(r.round_number),
                kind = Label(r.kind),
                actor = Opt(r.actor_net_guid),
                player = Opt(r.player_subject),
                location = Opt(r.location.map(Point))
            ),
            Footstep(r) => fields!(
                kind = Label(r.kind),
                actor = r.actor_net_guid,
                player = Opt(r.player_state_net_guid),
                location = Opt(r.location.map(Point)),
                surface = finite(r.surface),
                intensity = finite(r.intensity)
            ),
            FlashCast(r) => projectile!(r),
            FlashPath(r) => projectile!(r),
            FlashExplosion(r) => projectile!(r),
            FlashHit(r) => fields!(
                kind = Opt(r.kind.map(Label)),
                actor = Opt(r.actor_net_guid),
                target = r.target.character_net_guid,
                duration_s = finite(Some(r.duration_seconds))
            ),
            NearsightCast(r) => projectile!(r),
            NearsightPath(r) => projectile!(r),
            NearsightActivation(r) => projectile!(r),
            NearsightHit(r) => fields!(
                kind = Label(r.kind),
                actor = r.actor_net_guid,
                target = r.target.character_net_guid,
                duration_s = finite(r.duration_seconds)
            ),
            NearsightEnd(r) => fields!(
                kind = Label(r.kind),
                actor = r.actor_net_guid,
                target = r.target.character_net_guid,
                applied_ms = r.applied_at.time_ms,
                duration_s = finite(Some(r.observed_duration_seconds))
            ),
            Crosshair(r) => fields!(
                player = r.player_state_net_guid,
                partial = r.is_partial,
                layout = ascii(r.wire_layout.as_str()),
                share_code = ascii(&r.settings.to_share_code())
            ),
            Ping(r) => fields!(
                round = Opt(r.round_number),
                actor = r.actor_net_guid,
                player = Opt(r.player_state_net_guid),
                kind = Opt(r.kind)
            ),
            Zoom(r) => fields!(
                round = Opt(r.round_number),
                actor = r.actor_net_guid,
                player = Opt(r.player_state_net_guid),
                from = Opt(r.source_zoom_level),
                to = Opt(r.target_zoom_level),
                fov = finite(r.target_fov),
                duration_s = finite(r.total_transition_time_duration)
            ),
            AbilityCast(r) => fields!(
                round = r.round_number,
                actor = r.actor_net_guid,
                slot = r.slot,
                cast_offset_ms = r.cast_time_ms,
                location = Point(r.cast_location.to_array())
            ),
            Interactable(r) => fields!(
                actor = r.actor_net_guid,
                kind = Label(r.kind),
                action = Label(r.action)
            ),
            Door(r) => fields!(
                actor = r.actor_net_guid,
                map = Label(r.map),
                kind = Label(r.kind)
            ),
            Status(r) => fields!(
                round = Opt(r.round_number),
                category = ascii(r.category.label()),
                kind = ascii(r.kind_label),
                phase = ascii(r.phase.label()),
                target = Opt(r.target_actor_guid),
                source = Opt(r.source_actor_guid),
                magnitude = finite(r.magnitude)
            ),
            Gadget(r) => fields!(
                round = Opt(r.round_number),
                actor = r.actor_net_guid,
                kind = Label(r.kind),
                location = Opt(r.spawn_location.map(Point)),
                end_ms = Opt(r.end_ms),
                termination = Label(r.termination)
            ),
            Flow(r) => fields!(
                round = Opt(r.round),
                actor = r.actor_net_guid,
                kind = Label(r.kind)
            ),
            Orb(r) => fields!(
                round = Opt(r.round),
                player = Opt(r.player_state_net_guid),
                orb = Opt(r.orb_net_guid),
                location = Opt(r.location.map(|p| Point(p.map(f64::from))))
            ),
            Posture(r) => fields!(
                round = Opt(r.round),
                character = r.character_net_guid,
                player = Opt(r.player_state_net_guid),
                from = Label(r.from_state),
                to = Label(r.to_state)
            ),
            Weapon(r) => fields!(
                round = Opt(r.round),
                actor = r.actor_net_guid,
                player = Opt(r.player_state_net_guid),
                weapon = Opt(r.weapon_net_guid),
                action = Label(r.action)
            ),
            Snapshot(r) => fields!(
                round = Opt(r.round_number),
                actor = r.subject_actor_guid,
                player = Opt(r.subject_player),
                location = Opt(r.snapshot_location.map(Point)),
                yaw = finite(r.snapshot_facing)
            ),
            Pulse(r) => fields!(
                round = Opt(r.round_number),
                actor = r.source_actor_guid,
                owner = Opt(r.owner_player),
                pulsate = Opt(r.pulsate),
                location = Opt(r.location.map(Point))
            ),
            BuyRequest(r) => {
                use buy_requests::Action::*;
                let (action, item, payer) = match r.action {
                    Make { asset, .. } => ("make", Some(asset), None),
                    Cancel => ("cancel", None, None),
                    Fulfill { asset, payer, .. } => ("fulfill", Some(asset), Some(payer)),
                    BuyPhaseEnd => ("buy_phase_end", None, None),
                };
                fields!(
                    round = Opt(r.round_number),
                    action = ascii(action),
                    requester = Opt(r.requester()),
                    item = Opt(item),
                    payer = Opt(payer)
                )
            }
            Pickup(r) => fields!(
                round = Opt(r.round_number),
                player = Opt(r.player_state_net_guid),
                item = r.item_net_guid,
                sender = Opt(r.transfer.map(|t| t.sender_player_state_net_guid))
            ),
            Drop(r) => fields!(
                round = Opt(r.round_number),
                player = r.player_state_net_guid,
                item = r.item_net_guid
            ),
            Storage(r) => fields!(
                round = Opt(r.round_number),
                actor = r.position.source.actor_net_guid,
                previous_player = Opt(r.previous_player_state_net_guid)
            ),
            Custody(r) => fields!(
                round = Opt(r.round_number),
                bomb = r.bomb_net_guid,
                owner = r.owner_net_guid,
                end_ms = Opt(r.to_ms)
            ),
            Voice(r) => fields!(
                round = Opt(r.round_number),
                actor = r.speaker_actor_guid,
                player = Opt(r.speaker_player),
                audience = Label(r.audience),
                cue = r.event_guid
            ),
            Notification(r) => fields!(
                round = Opt(r.round_number),
                actor = r.actor_guid,
                player = Opt(r.player),
                kind = Label(r.kind)
            ),
            Cosmetic(r) => fields!(
                round = Opt(r.round_number),
                actor = r.actor_guid,
                owner = Opt(r.owner_player),
                category = Label(r.category),
                source = Label(r.source)
            ),
            RegionObservation(r) => extended::region(out, r),
            MeleeImpact(r) => extended::melee(out, r),
            PerformanceReading(r) => extended::performance(out, r),
            RuleObservation(r) => extended::rule(out, r),
            SavedStateObservation(r) => extended::saved(out, r),
            WorldClockEvent(r) => extended::clock(out, r),
            InteractionEvent(r) => extended::interaction(out, r),
            PhysicsForceEvent(r) => extended::force(out, r),
            RecognitionObservation(r) => extended::recognition(out, r),
            LoadoutWrite(r) => extended::loadout(out, r),
            RandomStateChange(r) => extended::random(out, r),
            AgentMechanic(r) => fields!(
                round = Opt(r.round_number),
                actor = r.actor_net_guid,
                owner = Opt(r.owner_player),
                target = Opt(r.target_player),
                agent = ascii(r.agent_code),
                kind = Label(r.kind),
                detail = ascii(r.detail_label),
                location = Opt(r.location.map(Point))
            ),
        }
    }
}

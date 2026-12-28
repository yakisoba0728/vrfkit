//! Order events by the replay clock. Carry physical field order across
//! independent sources of state changes at equal timestamps.

use super::{
    Players, count,
    model::{Change, Event, Round, Timeline},
    motion::spatial,
};
use crate::{
    FieldRecord, PacketSchema,
    gameplay::{
        AresRoundOutcome, PlantSite, RoundTable, SpikeCustody, SpikeHolder, Team, abilities,
        blinds, economy, firing, lives, scores, ultimates,
    },
    wire::health::{field_guid, field_int},
};

const BOMB: &str = "/Game/GameModes/Bomb/TimedBomb.TimedBomb_C";
const EVENTS: &str = "/Game/GameModes/Components/Comp_BombEvents.Comp_BombEvents_C_ClassNetCache";
const START: &str =
    "/Game/GameModes/Components/Comp_BombEvents.Comp_BombEvents_C:BombPlantStartRPC";

pub(super) struct Action {
    event: Event,
    actor: u32,
}

pub(super) fn actor_number(
    schema: PacketSchema<'_>,
    row: &FieldRecord,
    name: &str,
    crc: u32,
) -> Option<f64> {
    let v = f64::from_le_bytes(row.raw_bits.as_deref()?.try_into().ok()?);
    (v.is_finite()
        && v >= 0.
        && row.actor_net_guid != 0
        && row.actor_net_guid & 1 == 0
        && row.bit_count == 64
        && row.object_net_guid.is_none()
        && row.value_f64().map(f64::to_bits) == Some(v.to_bits())
        && row.field_name.as_deref() == Some(name)
        && row.compatible_checksum == Some(crc)
        && schema.field(&row.group_path, row.handle) == Some((name, crc)))
    .then_some(v)
}

impl Timeline {
    pub fn observe(
        &mut self,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        ordinal: u64,
        actions: &mut Vec<Action>,
    ) {
        let Some(crc) = row.compatible_checksum else {
            return;
        };
        let path = row.group_path.as_ref();
        let t = row.time_ms;
        let kind = match (crc, path, row.handle) {
            (513_457_490, BOMB, 15) | (195_753_536, BOMB, 20) => {
                let (name, kind) = if row.handle == 15 {
                    ("TimeRemainingToExplode", "fuse")
                } else {
                    ("DefuseProgress", "progress")
                };
                if let Some(s) = actor_number(schema, row, name, crc) {
                    self.events.push(Event {
                        kind,
                        t,
                        ordinal,
                        seconds: Some(s),
                        ..Default::default()
                    });
                } else {
                    count(&mut self.diagnostics, "invalidTimer", 1);
                    let reason = if kind == "fuse" {
                        "invalidFuse"
                    } else {
                        "invalidProgress"
                    };
                    count(&mut self.diagnostics, reason, 1);
                }
                return;
            }
            (899_085_191, BOMB, 22)
                if row.actor_net_guid != 0
                    && row.actor_net_guid & 1 == 0
                    && row.object_net_guid.is_none()
                    && row.field_name.as_deref() == Some("CurrentDefuseSection")
                    && schema.field(BOMB, 22) == Some(("CurrentDefuseSection", crc)) =>
            {
                let section = field_int(row)
                    .ok()
                    .filter(|&v| (0..=2).contains(&v) && row.value_i64() == Some(v.into()))
                    .map(|v| v as u8);
                if section.is_none() {
                    count(&mut self.diagnostics, "invalidDefuseSection", 1);
                }
                self.events.push(Event {
                    kind: "progress",
                    t,
                    ordinal,
                    section: Some(section),
                    ..Default::default()
                });
                return;
            }
            (199_454_979, BOMB, 19)
                if row.object_net_guid.is_none()
                    && row.field_name.as_deref() == Some("CurrentDefuser")
                    && schema.field(BOMB, 19) == Some(("CurrentDefuser", crc)) =>
            {
                "defusing"
            }
            (3_204_108_415, EVENTS, 12)
                if row.object_net_guid.and_then(|id| schema.guid(id))
                    == Some(("Comp_BombEvents", Some(row.actor_net_guid)))
                    && schema.field(path, 12) == Some(("BombPlantStartRPC", 4_239_199_107))
                    && schema.declaration(row).is_some_and(|d| {
                        d.group_path == START && d.handle == 0 && d.name == "Planter"
                    }) =>
            {
                "planting"
            }
            _ => return,
        };
        let actor = field_guid(row).ok().filter(|&id| {
            id & 1 == 0 && (id != 0 || kind == "defusing") && row.value_i64() == Some(id.into())
        });
        let Some(actor) = actor else {
            count(&mut self.diagnostics, "invalidAction", 1);
            return;
        };
        actions.push(Action {
            event: Event {
                kind,
                t,
                ordinal,
                ..Default::default()
            },
            actor,
        });
    }

    pub fn rounds(
        &mut self,
        table: &RoundTable,
        first: u32,
        final_end: u64,
        players: &Players,
    ) -> Result<(), super::Error> {
        if table.played.is_empty() && table.starts.is_empty() {
            count(&mut self.diagnostics, "unsegmented", 1);
            self.rounds.push(Round {
                number: 1,
                start: first,
                end: final_end.max(u64::from(first) + 1),
                ..Default::default()
            });
            return Ok(());
        }
        let fallback;
        let played = if table.played.is_empty() {
            count(&mut self.diagnostics, "missingRoundPhases", 1);
            fallback = table
                .starts
                .iter()
                .map(|&d| crate::gameplay::PlayedRound {
                    open_ms: d.time_ms,
                    declaration: Some(d),
                    ..Default::default()
                })
                .collect::<Vec<_>>();
            &fallback
        } else {
            &table.played
        };
        let start = |r: &crate::gameplay::PlayedRound| {
            let native = r.declaration.map(|d| d.time_ms).or(r.start_ms);
            r.reset_ms
                .filter(|&t| native.is_none_or(|ms| t <= ms))
                .or(native)
                .unwrap_or(r.open_ms)
        };
        for (i, r) in played.iter().enumerate() {
            let t = start(r);
            let end = played
                .get(i + 1)
                .map(|r| u64::from(start(r)))
                .unwrap_or_else(|| final_end.max(u64::from(t) + 1));
            if end <= u64::from(t) || r.declaration.is_some_and(|d| u64::from(d.time_ms) >= end) {
                return Err(super::Error::Rounds);
            }
            let within = |v: &u32| *v >= t && u64::from(*v) < end;
            let live = r.buy_end_ms.filter(within);
            let post = r
                .post_round_ms
                .filter(|v| within(v) && *v >= live.unwrap_or(t));
            if live != r.buy_end_ms || post != r.post_round_ms {
                count(&mut self.diagnostics, "invalidPhaseOrder", 1);
            }
            let win = r.win.as_ref();
            let score_award = win.map(|w| w.result == AresRoundOutcome::Surrendered);
            self.rounds.push(Round {
                number: i + 1,
                source_number: r.round_number(),
                native_start: r.declaration.map(|d| d.time_ms),
                start: t,
                end,
                live,
                post,
                attack: win.and_then(|w| w.attacker_team()).map(Team::as_str),
                winner: win.map(|w| w.winning_team.as_str()),
                result: win.map(|w| match w.result {
                    AresRoundOutcome::Detonate => "detonation",
                    n => n.as_str(),
                }),
                score_award,
                has_played_result: score_award.map(|award| !award),
                loadouts: Vec::new(),
            });
            let s = &r.spike;
            if let Some(t) = s.plant_ms {
                let at = s.location.filter(|v| v.iter().copied().all(spatial));
                let site = s.site.map(|(n, _)| match n {
                    PlantSite::A => "A",
                    PlantSite::B => "B",
                    PlantSite::C => "C",
                });
                self.events.push(Event {
                    kind: "plant",
                    t,
                    at,
                    site,
                    p: s.planter_guid.and_then(|v| players.body(v)),
                    ..Default::default()
                });
            }
            if let Some(t) = s.defuse_ms {
                self.events.push(Event {
                    kind: "defuse",
                    t,
                    p: s.defuser_guid.and_then(|v| players.body(v)),
                    ..Default::default()
                });
            }
            if let Some(t) = s.explode_ms {
                self.events.push(Event {
                    kind: "explode",
                    t,
                    ..Default::default()
                });
            }
        }
        count(
            &mut self.diagnostics,
            "unplayedAwards",
            table.awarded.len() as u64,
        );
        Ok(())
    }

    pub fn lives(&mut self, players: &Players, history: &lives::History) {
        for &route in lives::Builder::WIRE_ROUTES {
            let n = history.wire.get(route);
            if n.decoded < n.observed {
                let key = if route == crate::wire::Route::Resurrect {
                    "unknownRevive"
                } else {
                    "unknownReset"
                };
                count(&mut self.diagnostics, key, n.observed - n.decoded);
            }
        }
        for call in history.calls() {
            let lives::Event::Resurrect { caster, .. } = call.event else {
                continue;
            };
            let Some(p) = call.target.and_then(|b| players.bound(b)) else {
                self.uncertain_lives.push(call.position.source.time_ms);
                count(&mut self.diagnostics, "unknownRevive", 1);
                continue;
            };
            let caster = caster.and_then(|b| players.bound(b));
            if caster.is_none() {
                count(&mut self.diagnostics, "unknownReviver", 1);
            }
            self.events.push(Event {
                kind: "revive",
                t: call.position.source.time_ms,
                ordinal: call.position.field_row_ordinal,
                p: Some(p),
                caster,
                ..Default::default()
            });
        }
    }

    pub fn objective(&mut self, players: &Players, custody: &SpikeCustody, actions: Vec<Action>) {
        for Action { mut event, actor } in actions {
            event.p = players.body(actor);
            if event.kind == "defusing" {
                event.active = Some(actor != 0);
            }
            self.events.push(event);
        }
        for interval in &custody.intervals {
            let p = interval
                .holder
                .carrier()
                .and_then(|c| players.state(c.player_state_net_guid));
            let kind = if p.is_some() {
                "carry"
            } else if interval.holder == SpikeHolder::Loose {
                "drop"
            } else {
                count(&mut self.diagnostics, "unresolvedCarrier", 1);
                continue;
            };
            self.events.push(Event {
                t: interval.from_ms,
                ordinal: interval.owner_field_row,
                p,
                kind,
                end: interval.to_ms.filter(|&end| end >= interval.from_ms),
                ..Default::default()
            });
        }
    }

    pub fn counters(
        &mut self,
        players: &Players,
        score: &scores::History,
        money: &economy::History,
        ultimate: &ultimates::History,
    ) {
        for w in money
            .writes()
            .filter(|w| w.credit == economy::Credit::Money)
        {
            if let Some(p) = players.state(w.source.actor_net_guid) {
                self.state(
                    w.source.time_ms,
                    w.field_row_ordinal,
                    p,
                    Change::Credits(w.value),
                );
            }
        }
        for i in &score.intervals {
            if i.counter == scores::Counter::Assists {
                if let Some(p) = players.state(i.player_state_net_guid()) {
                    let w = i.write;
                    self.state(
                        w.position.source.time_ms,
                        w.position.field_row_ordinal,
                        p,
                        Change::Assists(w.value),
                    );
                }
            }
        }
        count(
            &mut self.diagnostics,
            "ultimateMarkers",
            ultimate.uses.len() as u64,
        );
        for (&id, history) in &ultimate.players {
            let Some(p) = players.state(id) else { continue };
            for step in history.steps() {
                if let Some(w) = step.held {
                    self.state(
                        step.time_ms,
                        w.position.field_row_ordinal,
                        p,
                        Change::Ult(w.value),
                    );
                }
            }
            let mut open: Option<usize> = None;
            for f in history.flags() {
                let t = f.position.source.time_ms;
                if f.active && open.is_none() {
                    open = Some(self.events.len());
                    self.events.push(Event {
                        kind: "ultimate",
                        p: Some(p),
                        t,
                        ordinal: f.position.field_row_ordinal,
                        ..Default::default()
                    });
                } else if !f.active {
                    if let Some(i) = open.take() {
                        self.events[i].end = Some(t);
                    }
                }
            }
        }
    }

    pub fn blinds(&mut self, players: &Players, history: &blinds::History) {
        if history.updates().is_empty() {
            count(&mut self.diagnostics, "missingBlindUpdates", 1);
        }
        for e in history.lifetimes() {
            let Some(target) = players.body(e.first.source.actor_net_guid) else {
                count(&mut self.diagnostics, "unassignedBlind", 1);
                continue;
            };
            let agent = e
                .causing_class
                .and_then(|c| c.ability)
                .map(|a| a.agent.codename());
            if agent.is_none() {
                count(&mut self.diagnostics, "unknownBlindClass", 1);
            }
            if e.end.is_none() {
                count(&mut self.diagnostics, "openBlind", 1);
            }
            self.events.push(Event {
                ordinal: e.first.field_row_ordinal,
                t: e.first.source.time_ms,
                kind: "blind",
                target: Some(target),
                end: e.end.map(|p| p.source.time_ms),
                effect_agent: agent,
                ..Default::default()
            });
        }
    }

    pub fn firing(&mut self, players: &Players, history: &firing::History) {
        if !history.supported || history.plays.observed == 0 {
            count(&mut self.diagnostics, "missingLocationPlays", 1);
        }
        for refusal in history.refusals() {
            let reason = match refusal.reason {
                firing::Reason::Actor => "unresolvedShooter",
                firing::Reason::Wire(crate::wire::Error::ContinuousEffect(
                    crate::wire::EffectError::LocationProfile,
                )) => "unmeasuredLocationProfile",
                firing::Reason::Wire(_) => "refusedLocationPlay",
            };
            count(&mut self.diagnostics, reason, 1);
        }
        for shot in history.shots() {
            let params = shot.parameters;
            let Some(p) = players
                .state(params.player_state_net_guid)
                .filter(|&p| Some(p) == players.body(params.character_net_guid))
            else {
                count(&mut self.diagnostics, "unresolvedShooter", 1);
                continue;
            };
            let at = shot.location.to_array();
            count(
                &mut self.diagnostics,
                "projectiles",
                shot.vectors.len() as u64,
            );
            self.events.push(Event {
                ordinal: shot.position.field_row_ordinal,
                t: shot.position.source.time_ms,
                kind: "shot",
                p: Some(p),
                at: at.into_iter().all(spatial).then_some(at),
                weapon: Some(shot.weapon),
                vector: shot.vectors.first().copied(),
                extra_vectors: shot.vectors.iter().skip(1).copied().collect(),
                projectile_count: Some(params.projectile_count),
                ammo: params.ammo_remaining,
                burst: params.burst_shot_number,
                ..Default::default()
            });
        }
    }

    pub fn casts(&mut self, players: &Players, history: &abilities::History, table: &RoundTable) {
        for (index, cast) in history.casts().iter().enumerate() {
            let frame = &history.frames()[cast.first];
            let v = &frame.values;
            let placed = (|| {
                let p = players.state(frame.source?.player_state_net_guid)?;
                let clock = history.cast_clock(index, table)?;
                let Some(ms) = clock.agreed_ms() else {
                    let reason = match (clock.reported, clock.buy_end) {
                        (Some(a), Some(b)) if a.origin_ms != b.origin_ms => "ambiguousCastClock",
                        (Some(_), Some(_)) => "invalidCastOffset",
                        _ => "missingCastTransition",
                    };
                    count(&mut self.diagnostics, reason, 1);
                    return None;
                };
                let segment = self.rounds.get(clock.round_ordinal)?;
                if segment.source_number != Some(clock.round_number)
                    || segment.live != Some(clock.buy_end?.origin_ms)
                    || ms < segment.start
                    || u64::from(ms) >= segment.end
                {
                    return None;
                }
                let at = v.location.value.to_array();
                Some(Event {
                    kind: "ability",
                    t: ms,
                    ordinal: v.cast_time.ordinal,
                    p: Some(p),
                    slot: Some(v.slot.value),
                    at: at.into_iter().all(spatial).then_some(at),
                    ..Default::default()
                })
            })();
            if let Some(e) = placed {
                count(&mut self.diagnostics, "estimatedCastTime", 1);
                self.events.push(e);
            } else {
                count(&mut self.diagnostics, "unplacedCast", 1);
            }
        }
    }
}

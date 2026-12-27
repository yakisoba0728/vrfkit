//! Order events by the replay clock. Carry physical field order across
//! independent sources of state changes at equal timestamps.

use super::{
    Classes, Players, count,
    model::{Change, Event, Round, Timeline},
    motion::spatial,
};
use crate::{
    FieldRecord, PacketSchema,
    gameplay::{
        AresRoundOutcome, DeathLedger, PlantSite, RoundTable, SpikeCustody, SpikeHolder, Team,
        abilities, blinds, economy, firing, scores, ultimates,
    },
    groups::{BOMB_STATE_CNC, SWIFT_STATE_CNC},
    wire::health::field_guid,
};
use std::collections::BTreeMap;

const BOMB: &str = "/Game/GameModes/Bomb/TimedBomb.TimedBomb_C";
const EVENTS: &str = "/Game/GameModes/Components/Comp_BombEvents.Comp_BombEvents_C_ClassNetCache";
const START: &str =
    "/Game/GameModes/Components/Comp_BombEvents.Comp_BombEvents_C:BombPlantStartRPC";
const REVIVE: &str = "/Script/ShooterGame.ShooterGameState:MulticastReceivePlayerResurrectEvent";

pub(super) struct Action {
    event: Event,
    actor: u32,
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
                let seconds = row
                    .raw_bits
                    .as_deref()
                    .and_then(|v| v.try_into().ok())
                    .map(f64::from_le_bytes);
                if let Some(s) = seconds.filter(|v| {
                    v.is_finite()
                        && *v >= 0.
                        && row.actor_net_guid != 0
                        && row.bit_count == 64
                        && row.object_net_guid.is_none()
                        && row.value_f64().map(f64::to_bits) == Some(v.to_bits())
                        && row.field_name.as_deref() == Some(name)
                        && schema.field(path, row.handle) == Some((name, crc))
                }) {
                    self.events.push(Event {
                        kind,
                        t,
                        ordinal,
                        seconds: Some(s),
                        ..Default::default()
                    });
                } else {
                    count(&mut self.diagnostics, "invalidTimer", 1);
                }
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
            (2_839_967_083, BOMB_STATE_CNC | SWIFT_STATE_CNC, 19)
                if row.object_net_guid.is_none()
                    && schema.field(path, 19)
                        == Some(("MulticastReceivePlayerResurrectEvent", 677_580_070))
                    && schema.declaration(row).is_some_and(|d| {
                        d.group_path == REVIVE && d.handle == 1 && d.name == "ResurrectedPlayer"
                    }) =>
            {
                "revive"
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
        last: u32,
        players: &Players,
    ) -> Result<(), super::Error> {
        if table.played.is_empty() {
            count(&mut self.diagnostics, "unsegmented", 1);
            self.rounds.push(Round {
                number: 1,
                start: first,
                end: u64::from(last).max(u64::from(first) + 1),
                ..Default::default()
            });
            return Ok(());
        }
        let start = |r: &crate::gameplay::PlayedRound| {
            r.declaration
                .map(|d| d.time_ms)
                .unwrap_or_else(|| r.start_ms.unwrap_or(r.open_ms))
        };
        for (i, r) in table.played.iter().enumerate() {
            let t = start(r);
            let end = table
                .played
                .get(i + 1)
                .map(|r| u64::from(start(r)))
                .unwrap_or_else(|| u64::from(last).max(u64::from(t) + 1));
            if end <= u64::from(t) {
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
            self.rounds.push(Round {
                number: i + 1,
                source_number: r.round_number(),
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

    pub fn objective(&mut self, players: &Players, custody: &SpikeCustody, actions: Vec<Action>) {
        for Action { mut event, actor } in actions {
            if event.kind == "revive" {
                event.p = players.state(actor);
                if event.p.is_none() {
                    count(&mut self.diagnostics, "unknownRevive", 1);
                    continue;
                }
            } else {
                event.p = players.body(actor);
                if event.kind == "defusing" {
                    event.active = Some(actor != 0);
                }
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
        if history.plays.decoded == 0 {
            count(&mut self.diagnostics, "missingLocationPlays", 1);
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
                // v1 displays a single direction even for multi-projectile shots.
                vector: shot.vectors.first().copied(),
                ammo: params.ammo_remaining,
                burst: params.burst_shot_number,
                ..Default::default()
            });
        }
    }

    pub fn casts(&mut self, players: &Players, history: &abilities::History) {
        let rounds: BTreeMap<_, _> = self
            .rounds
            .iter()
            .filter_map(|r| Some((r.source_number?, r)))
            .collect();
        for c in history.casts() {
            let v = &history.frames()[c.first].values;
            let placed = (|| {
                let p = players.state(v.player.value?.player_state_net_guid)?;
                let segment = rounds.get(&u32::try_from(v.round.value).ok()?)?;
                let ms = f64::from(segment.live?)
                    + (f64::from(v.cast_time.value) * 1000.).round_ties_even();
                if !(f64::from(segment.start)..segment.end as f64).contains(&ms)
                    || ms > u32::MAX.into()
                {
                    return None;
                }
                let at = v.location.value.to_array();
                Some(Event {
                    kind: "ability",
                    t: ms as u32,
                    ordinal: v.cast_time.ordinal,
                    p: Some(p),
                    slot: Some(v.slot.value),
                    at: at.into_iter().all(spatial).then_some(at),
                    ..Default::default()
                })
            })();
            if let Some(e) = placed {
                self.events.push(e);
            } else {
                count(&mut self.diagnostics, "unplacedCast", 1);
            }
        }
    }

    pub fn combat(
        &mut self,
        players: &Players,
        classes: &Classes,
        score: &scores::History,
        ledger: &DeathLedger,
    ) {
        let segment = |t| self.rounds.partition_point(|r| r.start <= t);
        let mut lethal = BTreeMap::<u32, Vec<usize>>::new();
        for hit in &score.hits {
            let d = &hit.damage;
            let Some(target) = players
                .body(d.character)
                .filter(|&p| Some(p) == players.state(hit.victim_player_state))
            else {
                count(&mut self.diagnostics, "unresolvedVictim", 1);
                continue;
            };
            let point = d.point.as_ref();
            if d.killed_target {
                lethal.entry(target).or_default().push(self.events.len());
            }
            self.events.push(Event {
                kind: "damage",
                p: players.state(d.damager_player_state),
                target: Some(target),
                ordinal: hit.fields.start,
                t: hit.position.source.time_ms,
                weapon: classes.weapon(d.equippable_used),
                amount: Some(d.damage_dealt.into()),
                lethal: Some(d.killed_target),
                at: point
                    .map(|p| p.impact_location.to_array())
                    .filter(|a| a.iter().copied().all(spatial)),
                wallbang: point.map(|p| p.wall_penetration),
                head: point
                    .and_then(|p| p.damaged_bone.as_deref())
                    .map(|s| s.eq_ignore_ascii_case("head")),
                ..Default::default()
            });
        }
        for d in &ledger.deaths {
            let resolve = |who: &crate::gameplay::DeathIdentity| {
                players.body(who.pawn.net_guid).filter(|&p| {
                    who.player_state_net_guid
                        .is_none_or(|s| players.state(s) == Some(p))
                })
            };
            let mut kill = Event {
                kind: "kill",
                p: resolve(&d.killer),
                target: resolve(&d.victim),
                t: d.time_ms,
                ordinal: d.event_row_ordinal,
                ..Default::default()
            };
            let mut hits = kill
                .target
                .and_then(|p| lethal.get(&p))
                .into_iter()
                .flatten()
                .map(|&i| &self.events[i])
                .filter(|e| e.t.abs_diff(d.time_ms) <= 100 && segment(e.t) == segment(d.time_ms));
            if let Some(hit) = hits.next().filter(|hit| {
                hits.next().is_none() && (hit.p.is_none() || kill.p.is_none() || hit.p == kill.p)
            }) {
                kill.weapon = hit.weapon;
                kill.at = hit.at;
                kill.head = hit.head;
                kill.wallbang = hit.wallbang;
            } else {
                count(&mut self.diagnostics, "unmatchedKillDamage", 1);
            }
            self.events.push(kill);
        }
    }
}

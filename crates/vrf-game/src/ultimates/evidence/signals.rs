#![forbid(unsafe_code)]

//! Join local field evidence to uses and objectives. Each independent
//! pass uses an ordered binding cursor, so later writes never leak back.
mod capture;
use super::*;
use crate::{
    GameplayKind, association::associate, health::EvidenceKind, native_event_with_activity,
    ownership::Source, projection::one,
};
use std::collections::BTreeMap;

pub(super) struct Switch {
    pub event: u64,
    pub time_ms: u32,
    pub completed: u32,
}
struct Control {
    at: Position,
    value: Option<u32>,
    form: bool,
}
struct Objective {
    role: Role,
    at: Position,
    last: u64,
    pawn: u32,
    bot: bool,
}
type Native = (Role, u32, u64);

#[derive(Default)]
pub(super) struct Reader {
    events: u64,
    switches: Vec<Switch>,
    native: Vec<Native>,
    payloads: BTreeMap<u64, Box<[u8]>>,
    calls: Vec<Objective>,
    modes: Vec<Mode>,
    rules: Vec<AbilityRule>,
    markers: Vec<Marker>,
    control: Vec<Control>,
    previous: BTreeMap<(u32, u32), i32>,
    refusals: Vec<u64>,
}
impl Reader {
    pub fn mode(&self) -> Option<Mode> {
        one(self.modes.iter().copied())
    }
    pub fn observe(&mut self, event: &ReplayEvent<'_>, first: Option<u64>, ctx: &Context) {
        match event {
            ReplayEvent::ContainerEvent(e) => {
                let event = self.events;
                self.events += 1;
                let Ok(Some(observation)) = native_event_with_activity(e) else {
                    return;
                };
                let time_ms = e.time1;
                match observation.kind {
                    GameplayKind::SwitchTeams { completed_round } => self.switches.push(Switch {
                        event,
                        time_ms,
                        completed: completed_round,
                    }),
                    GameplayKind::SpikePlanted => self.native.push((Role::Plant, time_ms, event)),
                    GameplayKind::SpikeDefused => self.native.push((Role::Defuse, time_ms, event)),
                    GameplayKind::CharacterUltimateUsed { .. } => {
                        self.payloads.insert(event, e.payload.into());
                    }
                    _ => {}
                }
            }
            ReplayEvent::Records(batch) => {
                let Some(base) = first else { return };
                let version = ctx
                    .stream
                    .branch
                    .as_deref()
                    .and_then(vrf_decode::measured_version)
                    .unwrap_or_default();
                self.packet(ctx.actors(), *batch, base, version);
            }
            _ => {}
        }
    }
    pub fn finish(
        self,
        ctx: &Context,
        h: &mut History,
        game: Option<&MatchSummary>,
        combat: Option<&combat::History>,
        orbs: &orbs::History,
    ) -> Vec<Switch> {
        h.refused = self.refusals;
        for rule in self.rules {
            if ctx.actors().consistent(rule.at.source) {
                h.ability_rules.push(rule);
            } else {
                h.refused.push(rule.at.field_row_ordinal);
            }
        }
        h.refused.sort_unstable();
        h.record_uses(&self.payloads);
        h.record_markers(ctx, self.markers);
        h.record_control(ctx, self.control);
        h.record_objectives(ctx, &self.native, &self.calls);
        if let Some((game, combat)) = game.zip(combat) {
            h.record_combat(game, combat);
        }
        h.actions.extend(orbs.receipts.iter().map(|pair| {
            let start = orbs.calls[pair.first];
            Action {
                role: Role::Orb,
                player: start.player,
                time_ms: start.first.source.time_ms,
                native_event: None,
                witness: start.first,
                last_row: orbs.calls[pair.second].last_row(),
                indirect: false,
            }
        }));
        // Stable sort keeps objective, combat and orb priority on a tie.
        h.actions.sort_by_key(|v| v.time_ms);
        self.switches
    }
}

impl History {
    fn record_objectives(&mut self, ctx: &Context, native: &[Native], calls: &[Objective]) {
        let joined = associate(
            native.iter().map(|&(r, t, _)| Some((r, t))),
            calls.iter().map(|c| Some((c.role, c.at.source.time_ms))),
            50,
        );
        let mut cursor = ctx.cursor();
        self.actions
            .extend(calls.iter().zip(joined.reverse).filter_map(|(call, m)| {
                let (role, time_ms, event) = native[m.index()?];
                let at = call.at.source;
                cursor.before(call.at.field_row_ordinal);
                let pawn = if call.bot {
                    cursor
                        .prior
                        .reference(call.pawn, EvidenceKind::Instigator, at)?
                        .0
                } else {
                    call.pawn
                };
                let player = cursor.prior.body(pawn, at)?.player_state_net_guid;
                Some(Action {
                    player,
                    role,
                    time_ms,
                    native_event: Some(event),
                    witness: call.at,
                    last_row: call.last,
                    indirect: call.bot,
                })
            }));
    }
    fn record_combat(&mut self, game: &MatchSummary, combat: &combat::History) {
        for entry in &combat.deaths {
            if entry.checks.contains(&combat::Issue::Native) {
                continue;
            }
            let Some(index) = entry.native.index() else {
                continue;
            };
            let Some((witness, last)) = combat.scores.hits[entry.hit].call_bounds() else {
                continue;
            };
            let event = &game.ledger.deaths[index];
            let death = Action {
                player: entry.victim,
                role: Role::Death,
                time_ms: event.time_ms,
                native_event: Some(event.event_row_ordinal),
                witness,
                last_row: last.field_row_ordinal,
                indirect: false,
            };
            self.actions.push(death);
            if let Some((player, obs)) = entry.verified_owner.zip(entry.victim_join.index()) {
                let row = &game.ledger.observations[obs];
                let witness = Position {
                    source: row.update.source,
                    field_row_ordinal: row.parent_row_ordinal,
                };
                self.actions.push(Action {
                    player,
                    role: Role::Kill,
                    witness,
                    last_row: row.parent_row_ordinal,
                    ..death
                });
            }
        }
    }
    fn record_markers(&mut self, ctx: &Context, values: Vec<Marker>) {
        let mut cursor = ctx.cursor();
        for mut marker in values {
            let at = marker.position.source;
            let actor = at.actor_net_guid;
            cursor.before(marker.position.field_row_ordinal);
            match marker.signal {
                Signal::Respawn { .. } => {
                    if ctx
                        .actors()
                        .get(actor)
                        .and_then(|a| Agent::from_character_class(&a.class))
                        .is_none()
                    {
                        continue;
                    }
                    let Some(body) = cursor.prior.body(actor, at) else {
                        continue;
                    };
                    marker.player = Some(body.player_state_net_guid);
                }
                Signal::TemporaryCharge(_) | Signal::CooldownStart => {
                    let reference =
                        |kind| cursor.prior.reference(actor, kind, at).map(|(id, _)| id);
                    marker.player = reference(EvidenceKind::Owner)
                        .filter(|&id| id != 0 && Some(id) == reference(EvidenceKind::Instigator))
                        .and_then(|id| cursor.prior.body(id, at))
                        .map(|b| b.player_state_net_guid);
                }
                _ => {}
            }
            self.markers.push(marker);
        }
    }
    fn record_control(&mut self, ctx: &Context, values: Vec<Control>) {
        let mut cursor = ctx.cursor();
        let mut prior = BTreeMap::new();
        let mut forms = BTreeMap::new();
        for Control { at, value, form } in values {
            let actor = at.source.actor_net_guid;
            let Some(controller) = value else {
                prior.remove(&actor);
                forms.clear();
                continue;
            };
            let old = prior.insert(actor, controller);
            if controller == 0 {
                continue;
            }
            cursor.before(at.field_row_ordinal);
            if form {
                let Source::Controlled { body, proof } = cursor.source(actor, at.source) else {
                    continue;
                };
                if proof.shared_owner.controller_net_guid == controller {
                    forms.insert(
                        body.character_net_guid,
                        (at, controller, body.player_state_net_guid),
                    );
                }
                continue;
            }
            let Some((form, owner, player)) = forms.remove(&actor) else {
                continue;
            };
            if old == Some(0)
                && owner == controller
                && form.precedes(at)
                && cursor
                    .prior
                    .body(actor, at.source)
                    .is_some_and(|b| b.player_state_net_guid == player)
            {
                self.returns.push(Return {
                    player,
                    controller,
                    form,
                    body: at,
                });
            }
        }
    }

    fn record_uses(&mut self, bytes: &BTreeMap<u64, Box<[u8]>>) {
        let Ok(history) = &self.balances else { return };
        let mut groups = BTreeMap::new();
        for record in &history.uses {
            let Some(link) = record.link else { continue };
            let Some(raw) = bytes.get(&record.event_row_ordinal) else {
                continue;
            };
            let id = groups.entry((record.time_ms, raw)).or_insert_with(|| {
                let index = self.use_groups.len();
                self.use_groups.push(UseGroup {
                    player: link.player_state_net_guid,
                    time_ms: record.time_ms,
                    events: Vec::new(),
                });
                index
            });
            self.use_groups[*id].events.push(record.event_row_ordinal);
        }
        for (&player, track) in &history.players {
            let mut open = None;
            for write in track.flags() {
                if write.active {
                    open.get_or_insert(write.position);
                } else if let Some(start) = open.take() {
                    self.spans.push(Active {
                        player,
                        start,
                        end: Some(write.position),
                        uses: Vec::new(),
                    });
                }
            }
            if let Some(start) = open {
                self.spans.push(Active {
                    player,
                    start,
                    end: None,
                    uses: Vec::new(),
                });
            }
        }
        self.spans.sort_by_key(|v| v.start.field_row_ordinal);
        for span in &mut self.spans {
            let min = span.start.source.time_ms.saturating_sub(50);
            let max = span.end.map_or(u32::MAX, |p| p.source.time_ms);
            span.uses
                .extend(self.use_groups.iter().enumerate().filter_map(|(i, g)| {
                    (g.player == span.player && (min..=max).contains(&g.time_ms)).then_some(i)
                }));
        }
    }
    pub(super) fn collect_life(
        &mut self,
        life: Option<&lives::History>,
        casts: Option<&abilities::History>,
    ) {
        if let Some(life) = life {
            self.life.extend(life.calls().iter().filter_map(|call| {
                let target = call.target?;
                let (caster, rows) = match call.event {
                    lives::Event::Reset(_) => (None, 4),
                    lives::Event::Resurrect {
                        caster: Some(c),
                        value,
                    } => (
                        Some(c.player_state_net_guid),
                        value.parameter_count() as u64,
                    ),
                    _ => return None,
                };
                Some(Life {
                    body: target.character_net_guid,
                    player: target.player_state_net_guid,
                    position: call.position,
                    last_row: call.position.field_row_ordinal + rows - 1,
                    caster,
                })
            }));
        }
        let Some(history) = casts else { return };
        self.casts.extend(history.casts().iter().filter_map(|cast| {
            let frame = &history.frames()[cast.first];
            if frame.values.slot.value != 9 {
                return None;
            }
            let update = &history.updates()[frame.update];
            let first = Position {
                source: update.source,
                field_row_ordinal: update.fields.end - 1,
            };
            Some(Cast {
                player: frame.source?.player_state_net_guid,
                round_number: u32::try_from(frame.values.round.value).ok()?,
                first,
            })
        }));
    }
}

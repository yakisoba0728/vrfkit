//! Packet-local declarations are checked before retaining any marker.
//! Resolve body and controller links through independent prior cursors.
use super::*;
use crate::{
    FieldRecord, ReplayRecords,
    gameplay::{
        GameplayKind, abilities::lineage::Source, actors::Actors, checked_location, counters,
        health::EvidenceKind, native_event_with_activity, review::rpc, spike,
        summary::association::associate,
    },
    groups::{BOMB_GAME_STATE, SWIFT_STATE_CNC},
    wire::health,
};

const BOMB: &str = "/Game/GameModes/Components/Comp_BombEvents.Comp_BombEvents_C_ClassNetCache";
const PLANT: &str = "/Game/GameModes/Components/Comp_BombEvents.Comp_BombEvents_C:BombPlantedRPC";
const BOT: &str =
    "/Game/Characters/AggroBot/S0/Ability_Q/Pawn_Aggrobot_SeekerNade.Pawn_Aggrobot_SeekerNade_C";
const GEKKO: &str = "/Game/Characters/AggroBot/S0/Ability_X/Ability_Aggrobot_X_RollyExplosion.Ability_Aggrobot_X_RollyExplosion_C";
const TEMP: &str =
    "/Game/Characters/AggroBot/S0/Ability_X/Comp_Aggrobot_X_Cooldown.Comp_Aggrobot_X_Cooldown_C";
const FORM: &str = "/Game/Characters/Smonk/Smonk_PostDeath_PC.Smonk_PostDeath_PC_C";
const INFINITE: &str = "bIsInfiniteAbilitiesEnabled";
const SCORES: &str = "/Script/ShooterGame.BasicCombatStatsComponent";
const INVENTORY: &str = "/Script/ShooterGame.AresInventory";
const AFK_PERCENTAGE: &str = "/Game/GameModes/Components/Comp_AFKDetection_RoundPercentage.Comp_AFKDetection_RoundPercentage_C";
const AFK: &str = "/Script/ShooterGame.RoundBasedAFKDetectionComponent";

pub(super) struct Switch {
    pub event: u64,
    pub time_ms: u32,
    pub completed: u32,
}

struct Objective {
    role: Role,
    at: Position,
    last: u64,
    pawn: u32,
    bot: bool,
}

#[derive(Default)]
pub(super) struct Reader {
    events: u64,
    payloads: BTreeMap<u64, Vec<u8>>,
    switches: Vec<Switch>,
    native: Vec<(Role, u32, u64)>,
    calls: Vec<Objective>,
    modes: Vec<Mode>,
    markers: Vec<Marker>,
    rules: Vec<AbilityRule>,
    controllers: Vec<(Position, Option<u32>, bool)>,
    last: BTreeMap<(u32, u32), i32>,
    refused: Vec<u64>,
}

fn rule(
    actors: &Actors,
    batch: ReplayRecords<'_>,
    row: &FieldRecord,
    version: &str,
) -> Option<bool> {
    (version == "13.01"
        && row.group_path.as_ref() == BOMB_GAME_STATE
        && actors.class_at(row) == Some(BOMB_GAME_STATE)
        && row.object_net_guid.is_none()
        && counters::declared(batch.schema, row, 77, INFINITE, 3590220532))
    .then(|| health::field_bool(row).ok())
    .flatten()
}

fn objective(
    actors: &Actors,
    batch: ReplayRecords<'_>,
    i: usize,
    at: Position,
) -> Option<Objective> {
    let row = &batch.fields[i];
    let (role, last, pawn) = if row.handle == 2 {
        let call = spike::call(actors, batch, i, at.field_row_ordinal)?;
        let spike::Event::Defused(who) = call.event else {
            return None;
        };
        (Role::Defuse, call.last_row, who)
    } else {
        let obj = row.object_net_guid?;
        if obj == 0
            || obj & 1 != 0
            || obj == row.actor_net_guid
            || vrf_decode::canonical_group(actors.class_at(row)?) != BOMB_GAME_STATE
            || batch.schema.guid(obj) != Some(("Comp_BombEvents", Some(row.actor_net_guid)))
            || batch.schema.field(BOMB, 10) != Some(("BombPlantedRPC", 3683940085))
            || !rpc::argument(batch.schema, row, PLANT, 0, "PlantLocation", 2873175244)
        {
            return None;
        }
        checked_location(row)?;
        let arg = batch.fields.get(i + 1)?;
        if !rpc::same(row, arg)
            || !rpc::argument(batch.schema, arg, PLANT, 1, "BombPlanter", 2737763130)
        {
            return None;
        }
        let mut end = at.field_row_ordinal + 1;
        if let Some(site) = batch.fields.get(i + 2).filter(|f| rpc::same(row, f)) {
            if !rpc::argument(batch.schema, site, PLANT, 2, "PlantSite", 2721616182)
                || rpc::byte(site, 2)? > 2
            {
                return None;
            }
            end += 1;
        }
        (Role::Plant, end, health::field_guid(arg).ok()?)
    };
    let opened = actors.get(pawn)?;
    let bot = opened.class.as_ref() == BOT;
    if !opened.active(at.source) || !bot && Agent::from_character_class(&opened.class).is_none() {
        return None;
    }
    Some(Objective {
        role,
        at,
        last,
        pawn,
        bot,
    })
}

impl Reader {
    pub fn mode(&self) -> Option<Mode> {
        match self.modes.as_slice() {
            [m] => Some(*m),
            _ => None,
        }
    }

    pub fn observe(&mut self, event: &ReplayEvent<'_>, first: Option<u64>, context: &Context) {
        match event {
            ReplayEvent::ContainerEvent(e) => {
                let index = self.events;
                self.events += 1;
                match native_event_with_activity(e).ok().flatten().map(|e| e.kind) {
                    Some(GameplayKind::SwitchTeams { completed_round }) => {
                        self.switches.push(Switch {
                            event: index,
                            time_ms: e.time1,
                            completed: completed_round,
                        })
                    }
                    Some(GameplayKind::SpikePlanted) => {
                        self.native.push((Role::Plant, e.time1, index))
                    }
                    Some(GameplayKind::SpikeDefused) => {
                        self.native.push((Role::Defuse, e.time1, index))
                    }
                    Some(GameplayKind::CharacterUltimateUsed { .. }) => {
                        self.payloads.insert(index, e.payload.to_vec());
                    }
                    _ => {}
                }
            }
            ReplayEvent::Records(batch) => {
                let Some(first) = first else {
                    return;
                };
                let version = context
                    .stream
                    .branch
                    .as_deref()
                    .and_then(vrf_decode::measured_version)
                    .unwrap_or("");
                let respawn = if version >= "13.09" { 25 } else { 24 };
                for actor in batch.actors {
                    if actor.event != "open" {
                        continue;
                    }
                    if let Some(class) = actor.class_path.as_deref() {
                        if class == BOMB_GAME_STATE {
                            self.modes.push(Mode::Bomb);
                        } else if Some(class) == SWIFT_STATE_CNC.strip_suffix("_ClassNetCache") {
                            self.modes.push(Mode::Swiftplay);
                        }
                    }
                }
                for (i, row) in batch.fields.iter().enumerate() {
                    let group = row.group_path.as_ref();
                    let name = row.field_name.as_deref().unwrap_or_default();
                    let at = Position::new(row, first + i as u64);
                    let actors = context.actors();
                    if name == INFINITE
                        || (group == BOMB_GAME_STATE && version == "13.01" && row.handle == 77)
                    {
                        if let Some(enabled) = rule(actors, *batch, row, version) {
                            self.rules.push(AbilityRule { at, enabled });
                        } else {
                            self.refused.push(at.field_row_ordinal);
                        }
                    } else if group == BOMB
                        && (row.handle == 2
                            || row.handle == 10
                                && name != "BombPlantedRPC.BombPlanter"
                                && name != "BombPlantedRPC.PlantSite")
                    {
                        if let Some(call) = objective(actors, *batch, i, at) {
                            self.calls.push(call);
                        } else {
                            self.refused.push(at.field_row_ordinal);
                        }
                    } else if (group == FORM || group == Agent::Smonk.character_class())
                        && (row.handle == 15 || name == "Controller")
                    {
                        let controller = (actors.class_at(row) == Some(group)
                            && row.object_net_guid.is_none()
                            && counters::declared(batch.schema, row, 15, "Controller", 1134544246))
                        .then(|| health::field_guid(row).ok())
                        .flatten()
                        .filter(|c| c & 1 == 0);
                        if controller.is_none() {
                            self.refused.push(at.field_row_ordinal);
                        }
                        self.controllers.push((at, controller, group == FORM));
                    } else if (group == SCORES && matches!(row.handle, 2 | 3))
                        || (matches!(group, AFK | AFK_PERCENTAGE) && row.handle == 2)
                        || (group == INVENTORY && row.handle == respawn)
                        || group == TEMP && row.handle == 2
                        || row.handle == 0 && group.strip_suffix("_ClassNetCache") == Some(TEMP)
                    {
                        if let Some(marker) = self.marker(actors, *batch, row, at, respawn) {
                            self.markers.push(marker);
                        } else {
                            self.last.remove(&(row.actor_net_guid, row.handle));
                            self.refused.push(at.field_row_ordinal);
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn marker(
        &mut self,
        actors: &Actors,
        batch: ReplayRecords<'_>,
        row: &FieldRecord,
        at: Position,
        respawn: u32,
    ) -> Option<Marker> {
        let schema = batch.schema;
        let class = actors.class_at(row)?;
        let actor = row.actor_net_guid;
        let obj = row.object_net_guid?;
        if obj == 0 || obj & 1 != 0 || obj == actor {
            return None;
        }
        let mut player = None;
        let signal = match row.group_path.as_ref() {
            SCORES => {
                let (name, crc, role) = match row.handle {
                    2 => ("AggregateKills", 1809942570, Role::Kill),
                    3 => ("AggregateDeaths", 2265733878, Role::Death),
                    _ => return None,
                };
                if !counters::player(class)
                    || schema.guid(obj) != Some(("BasicCombatStatsComponent", Some(actor)))
                    || !counters::declared(schema, row, row.handle, name, crc)
                {
                    return None;
                }
                player = Some(actor);
                let value = health::field_int(row).ok().filter(|v| *v >= 0)?;
                let previous = self.last.insert((actor, row.handle), value);
                Signal::Statistic {
                    role,
                    value,
                    previous,
                }
            }
            AFK | AFK_PERCENTAGE => {
                if !counters::player(class)
                    || schema
                        .guid(obj)
                        .is_some_and(|(_, outer)| outer != Some(actor))
                    || !counters::declared(schema, row, 2, "bIsPenalizedForBeingAway", 3910849007)
                {
                    return None;
                }
                player = Some(actor);
                Signal::Penalty(health::field_bool(row).ok()?)
            }
            INVENTORY => {
                if schema.guid(obj) != Some(("InventoryComponent", Some(actor)))
                    || !counters::declared(schema, row, respawn, "RespawnNumber", 1835148649)
                {
                    return None;
                }
                let value = health::field_int(row).ok().filter(|v| *v >= 0)?;
                let previous = self.last.insert((actor, row.handle), value);
                Signal::Respawn { value, previous }
            }
            _ => {
                if class != GEKKO
                    || schema.guid(obj) != Some(("Comp_Aggrobot_X_Cooldown", Some(actor)))
                {
                    return None;
                }
                if row.handle == 2 {
                    if !counters::declared(schema, row, 2, "HasTempCharge", 4207021365) {
                        return None;
                    }
                    Signal::TemporaryCharge(health::field_bool(row).ok()?)
                } else {
                    if schema.field(&row.group_path, 0)
                        != Some(("MulticastCooldownStart", 1295824238))
                        || row.field_name.as_deref() != Some("MulticastCooldownStart")
                        || row.compatible_checksum.is_some()
                        || !row.value.is_none()
                        || row.bit_count != 0
                        || row.raw_bits.as_deref().is_some_and(|r| !r.is_empty())
                    {
                        return None;
                    }
                    Signal::CooldownStart
                }
            }
        };
        Some(Marker {
            player,
            position: at,
            signal,
        })
    }

    pub fn finish(
        self,
        context: &Context,
        h: &mut History,
        game: Option<&MatchSummary>,
        combat: Option<&combat::History>,
        orbs: &orbs::History,
    ) -> Vec<Switch> {
        h.refused = self.refused;
        for row in self.rules {
            if context.actors().consistent(row.at.source) {
                h.ability_rules.push(row);
            } else {
                h.refused.push(row.at.field_row_ordinal);
            }
        }
        h.refused.sort_unstable();
        h.uses(self.payloads);
        h.bind(context, self.markers, self.controllers);
        h.objectives(context, &self.native, &self.calls);
        if let Some((game, combat)) = game.zip(combat) {
            h.deaths(game, combat);
        }
        for r in &orbs.receipts {
            let (a, b) = (orbs.calls[r.first], orbs.calls[r.second]);
            h.actions.push(Action {
                player: a.player,
                role: Role::Orb,
                time_ms: a.first.source.time_ms,
                native_event: None,
                witness: a.first,
                last_row: b.last_row(),
                indirect: false,
            });
        }
        h.actions.sort_by_key(|a| a.time_ms);
        self.switches
    }
}

impl History {
    fn objectives(&mut self, context: &Context, events: &[(Role, u32, u64)], calls: &[Objective]) {
        let mut cursor = context.cursor();
        let association = associate(
            events.iter().map(|&(role, ms, _)| Some((role, ms))),
            calls.iter().map(|c| Some((c.role, c.at.source.time_ms))),
            50,
        );
        for (c, m) in calls.iter().zip(association.reverse) {
            let Some(index) = m.index() else {
                continue;
            };
            cursor.before(c.at.field_row_ordinal);
            let pawn = if c.bot {
                let Some((id, _)) =
                    cursor
                        .prior
                        .reference(c.pawn, EvidenceKind::Instigator, c.at.source)
                else {
                    continue;
                };
                id
            } else {
                c.pawn
            };
            let Some(body) = cursor.prior.body(pawn, c.at.source) else {
                continue;
            };
            let (role, time_ms, event) = events[index];
            self.actions.push(Action {
                player: body.player_state_net_guid,
                role,
                time_ms,
                native_event: Some(event),
                witness: c.at,
                last_row: c.last,
                indirect: c.bot,
            });
        }
    }

    fn deaths(&mut self, game: &MatchSummary, combat: &combat::History) {
        for hit in &combat.deaths {
            let Some(index) = hit.native.index() else {
                continue;
            };
            if hit.checks.contains(&combat::Issue::Native) {
                continue;
            }
            let Some((first, last)) = combat.scores.hits[hit.hit].call_bounds() else {
                continue;
            };
            let d = &game.ledger.deaths[index];
            let death = Action {
                player: hit.victim,
                role: Role::Death,
                time_ms: d.time_ms,
                native_event: Some(d.event_row_ordinal),
                witness: first,
                last_row: last.field_row_ordinal,
                indirect: false,
            };
            self.actions.push(death);
            if let (Some(player), Some(i)) = (hit.verified_owner, hit.victim_join.index()) {
                let kill = &game.ledger.observations[i];
                let at = Position {
                    field_row_ordinal: kill.parent_row_ordinal,
                    source: kill.update.source,
                };
                self.actions.push(Action {
                    player,
                    role: Role::Kill,
                    witness: at,
                    last_row: at.field_row_ordinal,
                    ..death
                });
            }
        }
    }

    fn bind(
        &mut self,
        context: &Context,
        markers: Vec<Marker>,
        controllers: Vec<(Position, Option<u32>, bool)>,
    ) {
        let mut cursor = context.cursor();
        for mut marker in markers {
            let at = marker.position;
            cursor.before(at.field_row_ordinal);
            let actor = at.source.actor_net_guid;
            match marker.signal {
                Signal::Respawn { .. } => {
                    if context
                        .actors()
                        .get(actor)
                        .and_then(|a| Agent::from_character_class(&a.class))
                        .is_none()
                    {
                        continue;
                    }
                    let Some(body) = cursor.prior.body(actor, at.source) else {
                        continue;
                    };
                    marker.player = Some(body.player_state_net_guid);
                }
                Signal::TemporaryCharge(_) | Signal::CooldownStart => {
                    let owner = cursor
                        .prior
                        .reference(actor, EvidenceKind::Owner, at.source);
                    let instigator =
                        cursor
                            .prior
                            .reference(actor, EvidenceKind::Instigator, at.source);
                    marker.player = owner
                        .zip(instigator)
                        .filter(|((o, _), (i, _))| o == i && *o != 0)
                        .and_then(|((o, _), _)| cursor.prior.body(o, at.source))
                        .map(|b| b.player_state_net_guid);
                }
                _ => {}
            }
            self.markers.push(marker);
        }
        let mut cursor = context.cursor();
        let mut forms = BTreeMap::new();
        let mut prior = BTreeMap::new();
        for (at, controller, form) in controllers {
            let actor = at.source.actor_net_guid;
            let Some(controller) = controller else {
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
                if let Source::Controlled { body, proof } = cursor.source(actor, at.source) {
                    if proof.shared_owner.controller_net_guid == controller {
                        forms.insert(
                            body.character_net_guid,
                            (at, controller, body.player_state_net_guid),
                        );
                    }
                }
            } else if let Some((form, owner, player)) = forms.remove(&actor) {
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
                        form,
                        body: at,
                        controller,
                    });
                }
            }
        }
    }

    fn uses(&mut self, payloads: BTreeMap<u64, Vec<u8>>) {
        let Ok(balances) = &self.balances else {
            return;
        };
        let mut seen = BTreeMap::new();
        for u in &balances.uses {
            let (Some(link), Some(bytes)) = (u.link, payloads.get(&u.event_row_ordinal)) else {
                continue;
            };
            let index = seen.entry((u.time_ms, bytes)).or_insert_with(|| {
                let i = self.use_groups.len();
                self.use_groups.push(UseGroup {
                    player: link.player_state_net_guid,
                    time_ms: u.time_ms,
                    events: Vec::new(),
                });
                i
            });
            self.use_groups[*index].events.push(u.event_row_ordinal);
        }
        for (&player, state) in &balances.players {
            let mut current = None;
            for flag in state.flags() {
                if flag.active {
                    current.get_or_insert(flag.position);
                } else if let Some(start) = current.take() {
                    self.spans.push(Active {
                        player,
                        start,
                        end: Some(flag.position),
                        uses: vec![],
                    });
                }
            }
            if let Some(start) = current {
                self.spans.push(Active {
                    player,
                    start,
                    end: None,
                    uses: vec![],
                });
            }
        }
        self.spans.sort_by_key(|s| s.start.field_row_ordinal);
        for span in &mut self.spans {
            span.uses = self
                .use_groups
                .iter()
                .enumerate()
                .filter_map(|(i, u)| {
                    (u.player == span.player
                        && u.time_ms >= span.start.source.time_ms.saturating_sub(50)
                        && span.end.is_none_or(|p| u.time_ms <= p.source.time_ms))
                    .then_some(i)
                })
                .collect();
        }
    }

    pub(super) fn collect_life(
        &mut self,
        life: Option<&lives::History>,
        casts: Option<&abilities::History>,
    ) {
        for call in life.into_iter().flat_map(lives::History::calls) {
            let Some(target) = call.target else {
                continue;
            };
            let (caster, len) = match call.event {
                lives::Event::Reset(_) => (None, 4),
                lives::Event::Resurrect {
                    caster: Some(body),
                    value,
                } => (
                    Some(body.player_state_net_guid),
                    value.parameter_count() as u64,
                ),
                _ => continue,
            };
            self.life.push(Life {
                position: call.position,
                body: target.character_net_guid,
                player: target.player_state_net_guid,
                caster,
                last_row: call.position.field_row_ordinal + len - 1,
            });
        }
        if let Some(history) = casts {
            for c in history.casts() {
                let frame = &history.frames()[c.first];
                let (Some(body), Ok(round_number), 9) = (
                    frame.source,
                    u32::try_from(frame.values.round.value),
                    frame.values.slot.value,
                ) else {
                    continue;
                };
                let update = &history.updates()[frame.update];
                self.casts.push(Cast {
                    player: body.player_state_net_guid,
                    round_number,
                    first: Position {
                        source: update.source,
                        field_row_ordinal: update.fields.end - 1,
                    },
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        FieldValue,
        gameplay::tests::{declaration, group, open, packet},
        groups::BOMB_PLAYER_STATE,
    };
    use vrf_schema::NetGuidCache;

    #[test]
    fn infinite_abilities_requires_the_measured_actor_and_one_bit() {
        let op = open(2, BOMB_GAME_STATE);
        let mut actors = Actors::default();
        actors.observe(&op, |_| true);
        let mut cache = NetGuidCache::default();
        group(
            &mut cache,
            1,
            BOMB_GAME_STATE,
            &[(77, INFINITE, 3590220532)],
        );
        let mut f = FieldRecord {
            group_path: BOMB_GAME_STATE.into(),
            handle: 77,
            field_name: Some(INFINITE.into()),
            compatible_checksum: Some(3590220532),
            raw_bits: Some(vec![1].into()),
            bit_count: 1,
            value: FieldValue::None,
            ..declaration(1, 2, 4)
        };
        let read = |f: &FieldRecord, v: &str| rule(&actors, packet(&cache, &[], &[]), f, v);
        assert_eq!(read(&f, "13.01"), Some(true));
        assert_eq!(read(&f, "13.02"), None);
        f.value = FieldValue::Bool(false);
        assert!(read(&f, "13.01").is_none());
        f.raw_bits = Some(vec![0].into());
        assert_eq!(read(&f, "13.01"), Some(false));
        f.bit_count = 2;
        assert!(read(&f, "13.01").is_none());
        f.bit_count = 1;
        f.channel_index = 8;
        assert!(read(&f, "13.01").is_none());
        f.channel_index = 2;
        f.object_net_guid = Some(8);
        assert!(read(&f, "13.01").is_none());
    }

    #[test]
    fn away_flag_can_be_raw_on_the_percentage_component() {
        let state = open(2, BOMB_PLAYER_STATE);
        let mut actors = Actors::default();
        actors.observe(&state, |_| true);
        let mut cache = NetGuidCache::default();
        for (index, path) in [(1, AFK), (2, AFK_PERCENTAGE)] {
            group(
                &mut cache,
                index,
                path,
                &[(2, "bIsPenalizedForBeingAway", 3910849007)],
            );
            let mut f = FieldRecord {
                object_net_guid: Some(8),
                group_path: path.into(),
                handle: 2,
                field_name: Some("bIsPenalizedForBeingAway".into()),
                compatible_checksum: Some(3910849007),
                raw_bits: Some(vec![1].into()),
                bit_count: 1,
                value: FieldValue::None,
                ..declaration(1, 2, 4)
            };
            let read = |f: &FieldRecord| {
                Reader::default().marker(
                    &actors,
                    packet(&cache, &[], &[]),
                    f,
                    Position::new(f, 0),
                    0,
                )
            };
            assert!(matches!(
                read(&f).map(|m| m.signal),
                Some(Signal::Penalty(true))
            ));
            f.value = FieldValue::Bool(false);
            assert!(read(&f).is_none());
            f.value = FieldValue::None;
            f.object_net_guid = Some(2);
            assert!(read(&f).is_none());
        }
    }
}

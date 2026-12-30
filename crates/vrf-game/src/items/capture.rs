#![forbid(unsafe_code)]

//! Retain only ownership evidence, purchase requests, and the two inputs
//! that can inform a release. Shared account and spawn joins run at finish.
use super::{book::Book, declarations::*, requests, *};
use crate::{
    InputAssociation, InputTimeline, MatchSummary, RecordedInput,
    actors::Actors,
    classes::Agent,
    combat,
    context::Context,
    counters::{declared, player},
    groups::INVENTORY,
    inputs::SINGLE,
    rpc,
};
use vrf_decode::{input_event::InputEvent, wire::health};
use vrf_engine::{ReplayEvent, ReplayRecords, ReplaySummary};
use vrf_records::{FieldRecord, PacketSchema};

const PICKUP: &str = "MulticastItemPickedUp";
const ITEM: &str = "MulticastItemPickedUp.Item";
const DROPPED: &str = "MulticastItemPickedUp.bCurrentWasDropped";
const PARAMS: &str = "/Script/ShooterGame.ShooterCharacter:MulticastItemPickedUp";
const STORE: &str = "MulticastOnItemMovedToPersistentData";
const CONTROLLER: &str = "/Game/Characters/_Core/BaseReplayController.BaseReplayController_C";

fn pickup(
    actors: &Actors,
    schema: PacketSchema<'_>,
    fields: &[FieldRecord],
    position: Position,
) -> Option<Pickup> {
    let row = fields.first()?;
    let class = rpc::route(actors, schema, row, PICKUP, 2_414_716_831)?;
    Agent::from_character_class(class)?;
    if !(matches!(row.handle, 8 | 9) || row.handle == 10 && class.ends_with("/Mage_PC.Mage_PC_C"))
        || row.field_name.as_deref() != Some(ITEM)
        || !rpc::argument(schema, row, PARAMS, 0, "Item", 605_665_233)
    {
        return None;
    }
    let id = health::field_guid(row)
        .ok()
        .filter(|&v| v != 0 && v & 1 == 0)?;
    let dropped = match fields {
        [_] => None,
        [_, flag]
            if rpc::same(row, flag)
                && flag.field_name.as_deref() == Some(DROPPED)
                && rpc::argument(schema, flag, PARAMS, 1, "bCurrentWasDropped", 2_730_324_422) =>
        {
            Some(health::field_bool(flag).ok()?)
        }
        _ => return None,
    };
    let first = Write {
        position,
        member: Member::Pickup,
        value: Some(id),
    };
    Some(Pickup {
        first,
        last_row: first.row() + fields.len() as u64 - 1,
        dropped,
        player: None,
    })
}

fn input(actors: &Actors, call: &RecordedInput) -> Option<Input> {
    let action = match call.capture.event {
        InputEvent::Relinquish { item_net_guid } => InputAction::Relinquish(item_net_guid),
        InputEvent::TimedButton {
            pressed: true,
            code: 6,
            ..
        } => InputAction::ButtonSixPressed,
        _ => return None,
    };
    let InputAssociation::PlayerState {
        player_state_net_guid: player,
        spawn: Some(pawn),
        ..
    } = call.association
    else {
        return None;
    };
    let position = Position {
        field_row_ordinal: call.player_row_ordinal,
        source: call.source,
    };
    let actor = actors.get(call.source.actor_net_guid)?;
    (call.source.object_net_guid.is_none()
        && actor.class.as_ref() == CONTROLLER
        && actor.current(call.source))
    .then_some(Input {
        position,
        player,
        body: pawn.character_net_guid,
        action,
    })
}

#[derive(Default)]
pub(crate) struct Builder {
    book: Book,
    lives: lives::Builder,
    inputs: Option<InputTimeline>,
}
impl Builder {
    pub fn new(input: bool) -> Self {
        Self {
            inputs: input.then(InputTimeline::default),
            ..Self::default()
        }
    }
    pub fn observe(&mut self, event: &ReplayEvent<'_>, first: Option<u64>, ctx: &Context) {
        let _ = self.lives.observe(event);
        if let Some(calls) = self
            .inputs
            .as_mut()
            .and_then(|tracker| tracker.observe(event).ok())
        {
            self.book
                .output
                .inputs
                .extend(calls.iter().filter_map(|c| input(ctx.actors(), c)));
        }
        let (ReplayEvent::Records(rows), Some(base)) = (event, first) else {
            return;
        };
        if let Some(v) = ctx
            .stream
            .branch
            .as_deref()
            .and_then(vrf_decode::measured_version)
        {
            self.book
                .capture(ctx.actors(), *rows, base, v.trim_start_matches("china-"));
        }
    }
    pub fn finish(
        mut self,
        replay: &ReplaySummary,
        ctx: &Context,
        game: Option<&MatchSummary>,
        combat: Option<&combat::History>,
    ) -> History {
        let output = &mut self.book.output;
        output.input_coverage = self.inputs.map(|t| t.finish(replay));
        if !matches!(&output.input_coverage, Some(Ok(c)) if c.supported) {
            output.inputs.clear();
        }
        match self.lives.finish(replay) {
            Err(e) => output.life_error = Some(e),
            Ok(history) => {
                for call in history.calls() {
                    if let (lives::Event::Resurrect { .. }, Some(target)) =
                        (call.event, call.target)
                    {
                        self.book
                            .raised
                            .entry(target.character_net_guid)
                            .or_default()
                            .push(call.position.field_row_ordinal);
                    }
                }
            }
        }
        self.book.finish(ctx, game, combat)
    }
}

impl Book {
    fn capture(&mut self, actors: &Actors, rows: ReplayRecords<'_>, base: u64, version: &str) {
        self.guns.extend(
            rows.actors
                .iter()
                .filter(|a| a.event == "open")
                .filter_map(|a| Some((a.actor_net_guid, gun(a.class_path.as_deref()?)?))),
        );
        let schema = rows.schema;
        let mut fields = rows.fields;
        while let Some((row, rest)) = fields.split_first() {
            let position = Position::new(row, base + (rows.fields.len() - fields.len()) as u64);
            let name = row.field_name.as_deref().unwrap_or_default();
            let group = row.group_path.as_ref();
            if name.starts_with(PICKUP) {
                let count = 1 + rest
                    .iter()
                    .take_while(|f| {
                        f.field_name
                            .as_deref()
                            .is_some_and(|n| n.starts_with(PICKUP) && n != ITEM)
                    })
                    .count();
                match pickup(actors, schema, &fields[..count], position) {
                    Some(p) => self.output.pickups.push(p),
                    None => self.output.refused.push(position.field_row_ordinal),
                }
                fields = &fields[count..];
            } else if group == requests::CACHE {
                let count = 1 + rest
                    .iter()
                    .take_while(|f| {
                        f.group_path.as_ref() == requests::CACHE
                            && !f
                                .field_name
                                .as_deref()
                                .is_some_and(|n| n.ends_with(".RequestedGun"))
                    })
                    .count();
                self.requests
                    .push(requests::decode(actors, schema, &fields[..count], position));
                fields = &fields[count..];
            } else {
                fields = rest;
                if name.ends_with(".ChangedComponent") {
                    let actor = row.actor_net_guid;
                    if let Ok(id) = health::field_guid(row) {
                        if id != 0
                            && id & 1 == 0
                            && schema.guid(id) == Some(("HealthDamageSection", Some(actor)))
                        {
                            self.health.insert((row.packet_id, actor, id));
                        }
                    }
                } else if matches!(
                    group,
                    INVENTORY | SINGLE | PURCHASE | MONEY | TEAM | PASSIVE | FLIGHT | GROUND
                ) || self.guns.contains_key(&row.actor_net_guid)
                {
                    self.field(actors, schema, row, position, version);
                }
            }
        }
    }

    fn field(
        &mut self,
        actors: &Actors,
        schema: PacketSchema<'_>,
        row: &FieldRecord,
        position: Position,
        version: &str,
    ) {
        let id = row.actor_net_guid;
        let Some(actor) = actors.get(id) else { return };
        let path = actor.class.as_ref();
        let valid = actors.class_at(row) == Some(path);
        let name = row.field_name.as_deref();
        let h = row.handle;
        let (spec, scope) = match row.group_path.as_ref() {
            TEAM if player(path) => {
                let key = 2 + u32::from(matches!(version, "12.10" | "12.11"));
                if key != h && name != Some("241") {
                    return;
                }
                (
                    Some(Field(Member::Team, key, "241", 965_928_656)),
                    owned(schema, row, "BombTeam"),
                )
            }
            MONEY if player(path) && (h == 2 || name == Some("Money")) => {
                let ok = valid
                    && owned(schema, row, "MoneyManagementComponent")
                    && declared(schema, row, 2, "Money", 2_437_143_533);
                self.money(position, ok.then(|| health::field_int(row).ok()).flatten());
                return;
            }
            INVENTORY if Agent::from_character_class(path).is_some() => (
                Field::inventory(h, version),
                owned(schema, row, "InventoryComponent"),
            ),
            SINGLE
                if (h == 0 || name == Some("Contents"))
                    && Agent::from_character_class(path).is_some() =>
            {
                (
                    Some(Field(Member::Contents, 0, "Contents", 914_122_246)),
                    component(actors, schema, row, "ItemSlot"),
                )
            }
            PURCHASE if self.guns.contains_key(&id) => (
                Field::purchase(h),
                component(actors, schema, row, "PurchasedItemComponent"),
            ),
            PASSIVE if path == PASSIVE && h == 60 => {
                let ok = valid
                    && row.object_net_guid.is_none()
                    && declared(
                        schema,
                        row,
                        60,
                        "LevitateTargetStart Location",
                        2_714_477_478,
                    );
                let key = (id, row.time_ms);
                if let Some(location) = ok.then(|| rpc::vector(row)).flatten() {
                    self.origins
                        .entry(key)
                        .or_default()
                        .push(Origin { position, location });
                } else {
                    self.invalid_origins.insert(key);
                    self.output.refused.push(position.field_row_ordinal);
                }
                return;
            }
            _ if name == Some(STORE) && self.guns.contains_key(&id) => {
                let marker = h <= 1
                    && rpc::route(actors, schema, row, STORE, 1_442_559_848).is_some()
                    && row.compatible_checksum.is_none()
                    && row.bit_count == 0
                    && row.raw_bits.is_none()
                    && row.value.is_none();
                self.push(Write {
                    position,
                    member: Member::MoveToStorage,
                    value: marker.then_some(1),
                });
                return;
            }
            group if group == path => (
                Field::actor(path, h, version),
                row.object_net_guid.is_none(),
            ),
            _ => return,
        };
        let Some(spec) = spec else { return };
        if spec.0 == Member::Buyer && owned(schema, row, "PurchasedItemComponent") {
            if let Some(component) = row.object_net_guid {
                self.registered.insert((id, component));
            }
        }
        let value = if valid && scope {
            spec.value(schema, row)
        } else {
            None
        };
        self.push(Write {
            position,
            member: spec.0,
            value,
        });
    }
}

/// Snapshot observations live in their own index space and are never
/// used to complete a main-stream transfer.
#[derive(Default)]
pub(crate) struct TargetCollector(Book);
impl TargetCollector {
    pub fn observe(&mut self, actors: &Actors, rows: ReplayRecords<'_>, base: u64, version: &str) {
        for (i, row) in rows.fields.iter().enumerate() {
            if row.group_path.as_ref() != PASSIVE || !(59..=61).contains(&row.handle) {
                continue;
            }
            let at = Position::new(row, base + i as u64);
            if actors.class_at(row) == Some(PASSIVE) {
                self.0.field(actors, rows.schema, row, at, version);
            } else {
                self.0.output.refused.push(at.field_row_ordinal);
            }
        }
    }
    pub fn finish(self, actors: &Actors) -> SavedTargets {
        let out = self.0.output;
        let mut refused = out.refused;
        let mut check = |p: Position| {
            let ok = actors.consistent(p.source);
            if !ok {
                refused.push(p.field_row_ordinal);
            }
            ok
        };
        let mut usable_targets = out.usable_targets;
        let mut pulled_writes = out.pulled_writes;
        for rows in [&mut usable_targets, &mut pulled_writes] {
            rows.retain(|w| w.value.is_some() && check(w.position));
        }
        let mut origins = self
            .0
            .origins
            .into_values()
            .flatten()
            .filter(|o| check(o.position))
            .collect::<Vec<_>>();
        origins.sort_unstable_by_key(|o| o.position.field_row_ordinal);
        refused.sort_unstable();
        refused.dedup();
        SavedTargets {
            usable_targets,
            pulled_writes,
            origins,
            refused,
        }
    }
}

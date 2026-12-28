//! Only retain the selected actor and inventory properties. Reject a write
//! in place so a malformed update cannot resurrect the previous value.
use super::{index::Book, requests, *};
use crate::{
    FieldRecord, PacketSchema, ReplayEvent, ReplayRecords, ReplaySummary,
    gameplay::{
        InputAssociation, InputTimeline, MatchSummary,
        actors::Actors,
        classes::{Agent, Asset},
        combat,
        counters::{declared, player},
        review::{Context, rpc},
    },
    wire::{InputEvent, health},
};

pub(super) const FLIGHT: &str =
    "/Game/Weapons/WeaponPickups/EquippablePickupProjectile.EquippablePickupProjectile_C";
pub(super) const GROUND: &str =
    "/Game/Weapons/WeaponPickups/EquippableGroundPickup.EquippableGroundPickup_C";
pub(super) const DECOY: &str =
    "/Game/Characters/Stealth/S0/Ability_4/Pawn_Stealth_4_Decoy_V2.Pawn_Stealth_4_Decoy_V2_C";
pub(super) const PASSIVE: &str = "/Game/Characters/Paprika/S0/Passive/Ability_Paprika_Passive_Telekinesis.Ability_Paprika_Passive_Telekinesis_C";
const INVENTORY: &str = "/Script/ShooterGame.AresInventory";
const SINGLE: &str = "/Script/ShooterGame.ItemSlot";
const PURCHASE: &str = "/Script/ShooterGame.PurchasedItemComponent";
const MONEY: &str = "/Script/ShooterGame.MoneyManagementComponent";
const TEAM: &str = "/Script/ShooterGame.BombTeamComponent";
const PICKUP: &str = "MulticastItemPickedUp";
const ITEM: &str = "MulticastItemPickedUp.Item";
const DROPPED: &str = "MulticastItemPickedUp.bCurrentWasDropped";
const PARAMS: &str = "/Script/ShooterGame.ShooterCharacter:MulticastItemPickedUp";
const STORE: &str = "MulticastOnItemMovedToPersistentData";
const CONTROLLER: &str = "/Game/Characters/_Core/BaseReplayController.BaseReplayController_C";

pub(super) fn gun(path: &str) -> Option<(&'static str, u8)> {
    match Asset::identify(path)? {
        Asset::Primary(name) => Some((name, 0)),
        Asset::Sidearm(name) => Some((name, 1)),
        _ => None,
    }
}

pub(super) fn owned(schema: PacketSchema<'_>, f: &FieldRecord, label: &str) -> bool {
    f.object_net_guid.is_some_and(|id| {
        id != 0
            && id != f.actor_net_guid
            && id & 1 == 0
            && schema.guid(id) == Some((label, Some(f.actor_net_guid)))
    })
}

fn component(actors: &Actors, schema: PacketSchema<'_>, f: &FieldRecord, label: &str) -> bool {
    f.object_net_guid.is_some_and(|id| {
        id != 0
            && id != f.actor_net_guid
            && id & 1 == 0
            && actors.get(id).is_none()
            && schema.guid(id).is_none_or(|(name, outer)| {
                name == label && outer.is_none_or(|id| id == f.actor_net_guid)
            })
    })
}

fn restrict(version: &str) -> u32 {
    if version <= "11.08" {
        57
    } else if version <= "11.11" {
        58
    } else if version <= "12.08" {
        57
    } else {
        55
    }
}

#[derive(Clone, Copy)]
struct Spec(Member, u32, &'static str, u32);

fn actor_spec(path: &str, h: u32, version: &str) -> Option<Spec> {
    use Member::*;
    let flight = if version <= "11.10" { 15 } else { 16 };
    Some(match (path, h) {
        (FLIGHT, n) if flight == n => Spec(FlightItem, flight, "MyEquippable_0", 3_821_026_743),
        (FLIGHT, 14 | 15) => Spec(Silent, h, "bIsSilentDrop", 3_219_112_714),
        (GROUND, 15) => Spec(GroundItem, h, "MyEquippable", 1_963_593_980),
        (GROUND, 16) => Spec(LastOwner, h, "LastOwner", 1_947_103_186),
        (GROUND, 17) => Spec(Silent, h, "bIsSilentDrop", 3_219_112_714),
        (PASSIVE, 58) => Spec(Creator, h, "CreatedByCharacter", 2_035_145_197),
        (PASSIVE, 59) => Spec(UsableTarget, h, "UsableTarget", 3_870_250_942),
        (PASSIVE, 61) => Spec(Pulled, h, "PulledEquippable", 3_530_381_729),
        (PASSIVE, 11 | 13) => role(h)?,
        _ if gun(path).is_some() => match h {
            4 => Spec(Attachment, h, "AttachParent", 3_846_863_854),
            11 | 13 => role(h)?,
            14 => Spec(Persistent, h, "bInPersistentData", 4_104_327_948),
            h if h == restrict(version) => {
                Spec(Restriction, h, "PreventPickupCharacter", 1_492_247_966)
            }
            _ => return None,
        },
        _ => return None,
    })
}

fn role(handle: u32) -> Option<Spec> {
    match handle {
        11 => Some(Spec(Member::Owner, 11, "Owner", 1_022_089_157)),
        13 => Some(Spec(Member::Instigator, 13, "Instigator", 220_456_479)),
        _ => None,
    }
}

fn inventory_spec(h: u32, version: &str) -> Option<Spec> {
    use Member::*;
    let hand = if version >= "13.09" { 22 } else { 21 };
    let old = if version <= "12.03" {
        28
    } else if version >= "13.09" {
        30
    } else {
        29
    };
    match h {
        2 => Some(Spec(ItemSlot(0), 2, "ItemSlots", 3_092_365_079)),
        3 => Some(Spec(ItemSlot(1), 3, "ItemSlots", 15_587_442)),
        n if n == hand => Some(Spec(Hand, hand, "NewCurrentEquippable", 3_387_035_138)),
        n if n == old => Some(Spec(LegacyHand, old, "CurrentEquippable", 1_729_235_497)),
        _ => None,
    }
}

fn purchase_spec(h: u32) -> Option<Spec> {
    use Member::*;
    Some(match h {
        2 => Spec(Purchaseable, 2, "Purchaseable", 1_335_589_074),
        3 => Spec(Session, 3, "bIsCurrentSessionPurchase", 813_917_227),
        4 => Spec(Buyer, 4, "PurchasingPlayerState", 1_171_100_612),
        5 => Spec(
            TransactionSource,
            5,
            "PurchasableTransactionSource",
            2_048_697_847,
        ),
        _ => return None,
    })
}

fn usable(schema: PacketSchema<'_>, id: u32) -> Option<u32> {
    if id & 1 == 0 {
        return Some(id);
    }
    let (name, Some(level)) = schema.guid(id)? else {
        return None;
    };
    let ("PersistentLevel", Some(world)) = schema.guid(level)? else {
        return None;
    };
    let (map, Some(package)) = schema.guid(world)? else {
        return None;
    };
    let (path, None) = schema.guid(package)? else {
        return None;
    };
    (!name.is_empty()
        && !map.is_empty()
        && [level, world, package].into_iter().all(|x| x & 1 == 1)
        && path.starts_with("/Game/Maps/")
        && path.rsplit('/').next() == Some(map))
    .then_some(id)
}

fn decode(spec: Spec, schema: PacketSchema<'_>, f: &FieldRecord) -> Option<u32> {
    use Member::*;
    let Spec(key, h, name, crc) = spec;
    if !declared(schema, f, h, name, crc) {
        return None;
    }
    match key {
        Persistent | Silent | Session => health::field_bool(f).ok().map(u32::from),
        TransactionSource => rpc::raw_byte(f, 5).map(u32::from),
        Team => rpc::raw_byte(f, 8).filter(|&v| v <= 1).map(u32::from),
        UsableTarget => usable(schema, health::field_guid(f).ok()?),
        Purchaseable => {
            let id = health::field_guid(f).ok()?;
            requests::asset(schema, id).then_some(id)
        }
        _ => health::field_guid(f).ok().filter(|v| v & 1 == 0),
    }
}

fn pickup(
    actors: &Actors,
    schema: PacketSchema<'_>,
    rows: &[FieldRecord],
    row: u64,
) -> Option<Pickup> {
    let head = rows.first()?;
    let path = rpc::route(actors, schema, head, PICKUP, 2_414_716_831)?;
    if Agent::from_character_class(path).is_none()
        || !(matches!(head.handle, 8 | 9)
            || head.handle == 10 && path.ends_with("/Mage_PC.Mage_PC_C"))
        || head.field_name.as_deref() != Some(ITEM)
        || !rpc::argument(schema, head, PARAMS, 0, "Item", 605_665_233)
    {
        return None;
    }
    let id = health::field_guid(head)
        .ok()
        .filter(|&v| v != 0 && v & 1 == 0)?;
    let dropped = match rows {
        [_] => None,
        [_, flag]
            if rpc::same(head, flag)
                && flag.field_name.as_deref() == Some(DROPPED)
                && rpc::argument(schema, flag, PARAMS, 1, "bCurrentWasDropped", 2_730_324_422) =>
        {
            Some(health::field_bool(flag).ok()?)
        }
        _ => return None,
    };
    Some(Pickup {
        first: Write {
            position: Position::new(head, row),
            member: Member::Pickup,
            value: Some(id),
        },
        last_row: row + rows.len() as u64 - 1,
        dropped,
        player: None,
    })
}

#[derive(Default)]
pub(in crate::gameplay) struct Builder {
    book: Book,
    lives: lives::Builder,
    timeline: Option<InputTimeline>,
}

impl Builder {
    pub fn new(input: bool) -> Self {
        Self {
            timeline: input.then(InputTimeline::default),
            ..Self::default()
        }
    }

    pub fn observe(&mut self, event: &ReplayEvent<'_>, first: Option<u64>, context: &Context) {
        let _ = self.lives.observe(event);
        let actors = context.actors();
        if let Some(timeline) = &mut self.timeline {
            if let Ok(calls) = timeline.observe(event) {
                for call in calls {
                    let action = match call.capture.event {
                        InputEvent::Relinquish { item_net_guid } => {
                            InputAction::Relinquish(item_net_guid)
                        }
                        InputEvent::TimedButton {
                            pressed: true,
                            code: 6,
                            ..
                        } => InputAction::ButtonSixPressed,
                        _ => continue,
                    };
                    let InputAssociation::PlayerState {
                        player_state_net_guid: player,
                        spawn: Some(spawn),
                        ..
                    } = call.association
                    else {
                        continue;
                    };
                    if call.source.object_net_guid.is_none()
                        && actors.get(call.source.actor_net_guid).is_some_and(|a| {
                            a.class.as_ref() == CONTROLLER && a.current(call.source)
                        })
                    {
                        self.book.output.inputs.push(Input {
                            position: Position {
                                field_row_ordinal: call.player_row_ordinal,
                                source: call.source,
                            },
                            player,
                            body: spawn.character_net_guid,
                            action,
                        });
                    }
                }
            }
        }
        if let (ReplayEvent::Records(batch), Some(first)) = (event, first) {
            if let Some(version) = context
                .stream
                .branch
                .as_deref()
                .and_then(vrf_decode::measured_version)
            {
                self.book
                    .capture(actors, *batch, first, version.trim_start_matches("china-"));
            }
        }
    }

    pub fn finish(
        mut self,
        replay: &ReplaySummary,
        context: &Context,
        game: Option<&MatchSummary>,
        combat: Option<&combat::History>,
    ) -> History {
        self.book.output.input_coverage = self.timeline.map(|t| t.finish(replay));
        if !matches!(self.book.output.input_coverage, Some(Ok(ref c)) if c.supported) {
            self.book.output.inputs.clear();
        }
        match self.lives.finish(replay) {
            Ok(ledger) => {
                for call in ledger.calls() {
                    if let (lives::Event::Resurrect { .. }, Some(target)) =
                        (&call.event, call.target)
                    {
                        self.book
                            .raised
                            .entry(target.character_net_guid)
                            .or_default()
                            .push(call.position.field_row_ordinal);
                    }
                }
            }
            Err(e) => self.book.output.life_error = Some(e),
        }
        self.book.finish(context, game, combat)
    }
}

impl Book {
    fn capture(&mut self, actors: &Actors, batch: ReplayRecords<'_>, first: u64, version: &str) {
        for actor in batch.actors {
            if actor.event == "open" {
                if let Some(asset) = actor.class_path.as_deref().and_then(gun) {
                    self.guns.insert(actor.actor_net_guid, asset);
                }
            }
        }
        let schema = batch.schema;
        let mut i = 0;
        while let Some(f) = batch.fields.get(i) {
            let at = Position::new(f, first + i as u64);
            let name = f.field_name.as_deref().unwrap_or_default();
            if name.starts_with(PICKUP) {
                let mut end = i + 1;
                while batch.fields.get(end).is_some_and(|f| {
                    f.field_name
                        .as_deref()
                        .is_some_and(|n| n.starts_with(PICKUP) && n != ITEM)
                }) {
                    end += 1;
                }
                if let Some(call) =
                    pickup(actors, schema, &batch.fields[i..end], at.field_row_ordinal)
                {
                    self.output.pickups.push(call);
                } else {
                    self.output.refused.push(at.field_row_ordinal);
                }
                i = end;
                continue;
            }
            if f.group_path.as_ref() == requests::CACHE {
                let mut end = i + 1;
                while batch.fields.get(end).is_some_and(|f| {
                    f.group_path.as_ref() == requests::CACHE
                        && !f
                            .field_name
                            .as_deref()
                            .is_some_and(|n| n.ends_with(".RequestedGun"))
                }) {
                    end += 1;
                }
                self.requests
                    .push(requests::decode(actors, schema, &batch.fields[i..end], at));
                i = end;
                continue;
            }
            i += 1;
            if name.ends_with(".ChangedComponent") {
                if let Ok(id) = health::field_guid(f) {
                    if id != 0
                        && id & 1 == 0
                        && schema.guid(id) == Some(("HealthDamageSection", Some(f.actor_net_guid)))
                    {
                        self.health.insert((f.packet_id, f.actor_net_guid, id));
                    }
                }
                continue;
            }
            if !matches!(
                f.group_path.as_ref(),
                INVENTORY | SINGLE | PURCHASE | MONEY | TEAM
            ) && !self.guns.contains_key(&f.actor_net_guid)
                && !matches!(f.group_path.as_ref(), PASSIVE | FLIGHT | GROUND)
            {
                continue;
            }
            self.field(actors, schema, f, at, version);
        }
    }

    fn field(
        &mut self,
        actors: &Actors,
        schema: PacketSchema<'_>,
        f: &FieldRecord,
        at: Position,
        version: &str,
    ) {
        let id = f.actor_net_guid;
        let Some(actor) = actors.get(id) else {
            return;
        };
        let path = actor.class.as_ref();
        let valid = actors.class_at(f) == Some(path);
        let name = f.field_name.as_deref();
        let h = f.handle;
        let (spec, scope) = match f.group_path.as_ref() {
            TEAM if player(path) => {
                let team = if matches!(version, "12.10" | "12.11") {
                    3
                } else {
                    2
                };
                if h != team && name != Some("241") {
                    return;
                }
                (
                    Some(Spec(Member::Team, team, "241", 965_928_656)),
                    owned(schema, f, "BombTeam"),
                )
            }
            MONEY if player(path) && (h == 2 || name == Some("Money")) => {
                let value = (valid
                    && owned(schema, f, "MoneyManagementComponent")
                    && declared(schema, f, 2, "Money", 2_437_143_533))
                .then(|| health::field_int(f).ok())
                .flatten();
                self.money(at, value);
                return;
            }
            INVENTORY if Agent::from_character_class(path).is_some() => (
                inventory_spec(h, version),
                owned(schema, f, "InventoryComponent"),
            ),
            SINGLE
                if Agent::from_character_class(path).is_some()
                    && (h == 0 || name == Some("Contents")) =>
            {
                (
                    Some(Spec(Member::Contents, 0, "Contents", 914_122_246)),
                    component(actors, schema, f, "ItemSlot"),
                )
            }
            PURCHASE if self.guns.contains_key(&id) => (
                purchase_spec(h),
                component(actors, schema, f, "PurchasedItemComponent"),
            ),
            PASSIVE if h == 60 && path == PASSIVE => {
                let point = (valid
                    && f.object_net_guid.is_none()
                    && declared(schema, f, 60, "LevitateTargetStart Location", 2_714_477_478))
                .then(|| {
                    vrf_decode::FVector::from_finite_doubles(f.raw_bits.as_deref()?, f.bit_count)
                })
                .flatten()
                .filter(|p| f.value.is_none() || f.value_str().is_some_and(|s| s == p.to_string()));
                if let Some(point) = point {
                    self.origins
                        .entry((id, f.time_ms))
                        .or_default()
                        .push(Origin {
                            position: at,
                            location: point.to_array(),
                        });
                } else {
                    self.invalid_origins.insert((id, f.time_ms));
                    self.output.refused.push(at.field_row_ordinal);
                }
                return;
            }
            _ if name == Some(STORE) && self.guns.contains_key(&id) => {
                let value = (matches!(h, 0 | 1)
                    && rpc::route(actors, schema, f, STORE, 1_442_559_848).is_some()
                    && f.compatible_checksum.is_none()
                    && f.bit_count == 0
                    && f.raw_bits.is_none()
                    && f.value.is_none())
                .then_some(1);
                self.push(Write {
                    position: at,
                    member: Member::MoveToStorage,
                    value,
                });
                return;
            }
            group if group == path => (actor_spec(path, h, version), f.object_net_guid.is_none()),
            _ => return,
        };
        let Some(spec) = spec else {
            return;
        };
        if spec.0 == Member::Buyer && owned(schema, f, "PurchasedItemComponent") {
            if let Some(obj) = f.object_net_guid {
                self.registered.insert((id, obj));
            }
        }
        let value = (valid && scope).then(|| decode(spec, schema, f)).flatten();
        self.push(Write {
            position: at,
            member: spec.0,
            value,
        });
    }
}

/// Restrict checkpoints to the three passive fields. A saved last location
/// is not a new throw, trajectory or proof of a body interval.
#[derive(Default)]
pub(in crate::gameplay) struct TargetCollector(Book);

impl TargetCollector {
    pub fn observe(
        &mut self,
        actors: &Actors,
        batch: ReplayRecords<'_>,
        first: u64,
        version: &str,
    ) {
        for (i, f) in batch.fields.iter().enumerate() {
            if f.group_path.as_ref() == PASSIVE && matches!(f.handle, 59..=61) {
                let at = Position::new(f, first + i as u64);
                if actors.class_at(f) != Some(PASSIVE) {
                    self.0.output.refused.push(at.field_row_ordinal);
                } else {
                    self.0.field(actors, batch.schema, f, at, version);
                }
            }
        }
    }

    pub fn finish(self, actors: &Actors) -> SavedTargets {
        let history = self.0.output;
        let mut refused = history.refused;
        let mut check = |position: Position| {
            if actors.consistent(position.source) {
                return true;
            }
            refused.push(position.field_row_ordinal);
            false
        };
        let mut usable_targets = history.usable_targets;
        usable_targets.retain(|w| w.value.is_some() && check(w.position));
        let mut pulled_writes = history.pulled_writes;
        pulled_writes.retain(|w| w.value.is_some() && check(w.position));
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
            origins,
            pulled_writes,
            refused,
        }
    }
}

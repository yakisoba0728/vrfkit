#![forbid(unsafe_code)]

use super::{
    Action, Agent, Builder, FieldRecord, FxHashMap, PacketSchema, ReplayRecords, WeaponEvent,
    component, field_guid, rpc,
};
use crate::{classes::Asset, counters, custody, groups, kill_events, records::KILLS};

#[derive(Default)]
pub(super) struct Inventory {
    owners: FxHashMap<u32, u32>,
    hands: FxHashMap<u32, u32>,
    reloading: FxHashMap<u32, u32>,
    instigators: FxHashMap<u32, u32>,
}

fn weapon(path: &str) -> bool {
    Asset::identify(path)
        .is_some_and(|asset| asset.firearm().is_some() || asset == Asset::Other("Melee"))
}

fn proxy(class: Option<&str>) -> bool {
    matches!(class, Some(custody::GROUND | custody::PROJECTILE))
}

impl Builder {
    pub(super) fn action(
        &mut self,
        row: &FieldRecord,
        action: Action,
        source: u32,
        item: Option<u32>,
    ) {
        self.history.weapons.push(WeaponEvent {
            time_ms: row.time_ms,
            round: None,
            action,
            actor_net_guid: row.actor_net_guid,
            player_state_net_guid: self.timeline.player(source, row.packet_id),
            weapon_net_guid: item,
        });
    }

    fn equip(&mut self, row: &FieldRecord) {
        let pawn = row.actor_net_guid;
        let Some(item) = field_guid(row).ok() else {
            self.weapons.hands.remove(&pawn);
            return;
        };
        let previous = self.weapons.hands.insert(pawn, item);
        if previous == Some(item) {
            return;
        }
        if let Some(old) =
            previous.filter(|&old| self.timeline.class(old, row.packet_id).is_some_and(weapon))
        {
            self.action(row, Action::Holstered, pawn, Some(old));
        }
        if self.timeline.class(item, row.packet_id).is_some_and(weapon) {
            self.action(row, Action::Equipped, pawn, Some(item));
        }
    }

    fn owner(&mut self, row: &FieldRecord) {
        let item = row.actor_net_guid;
        let Ok(owner) = field_guid(row) else {
            self.weapons.owners.remove(&item);
            self.weapons.reloading.remove(&item);
            return;
        };
        let Some(previous) = self.weapons.owners.insert(item, owner) else {
            return;
        };
        if previous == owner {
            return;
        }
        self.interrupt(row);
        // The proxy typically closes in an earlier packet of the same frame.
        // Never carry a transfer across a close in an earlier frame.
        let before = self
            .timeline
            .stream
            .actors
            .get(previous)
            .filter(|a| a.closed.is_none_or(|end| end.time >= row.time_ms))
            .map(|a| a.class.as_ref());
        let after = self.timeline.class(owner, row.packet_id);
        if before.and_then(Agent::from_character_class).is_some() && proxy(after) {
            self.action(row, Action::Dropped, previous, Some(item));
        } else if proxy(before) && after.and_then(Agent::from_character_class).is_some() {
            self.action(row, Action::PickedUp, owner, Some(item));
        }
    }

    fn interrupt(&mut self, row: &FieldRecord) {
        let item = row.actor_net_guid;
        if let Some(pawn) = self.weapons.reloading.remove(&item) {
            self.action(row, Action::ReloadInterrupted, pawn, Some(item));
        }
    }

    fn reload(&mut self, schema: PacketSchema<'_>, row: &FieldRecord) {
        let gun = row.actor_net_guid;
        let state = field_guid(row).ok().and_then(|id| schema.guid(id));
        match state {
            Some((name, Some(owner))) if owner == gun => match name {
                "ReloadState" | "ReloadStateEmpty" => {
                    if let Some(&pawn) = self.weapons.owners.get(&gun) {
                        if self
                            .timeline
                            .class(pawn, row.packet_id)
                            .and_then(Agent::from_character_class)
                            .is_some()
                            && self.weapons.reloading.insert(gun, pawn).is_none()
                        {
                            self.action(row, Action::ReloadStarted, pawn, Some(gun));
                        }
                    }
                }
                "IdleState" | "FiringState" => {
                    if let Some(pawn) = self.weapons.reloading.remove(&gun) {
                        self.action(row, Action::ReloadCompleted, pawn, Some(gun));
                    }
                }
                _ => self.interrupt(row),
            },
            _ => self.interrupt(row),
        }
    }

    pub(super) fn inspect(&mut self, row: &FieldRecord, action: Action) {
        let pawn = row.actor_net_guid;
        if self
            .timeline
            .class(pawn, row.packet_id)
            .and_then(Agent::from_character_class)
            .is_none()
        {
            return;
        }
        let item = self
            .weapons
            .hands
            .get(&pawn)
            .copied()
            .filter(|&id| self.timeline.class(id, row.packet_id).is_some_and(weapon));
        self.action(row, action, pawn, item);
    }

    pub(super) fn weapon(&mut self, schema: PacketSchema<'_>, row: &FieldRecord) {
        let Some(class) = self.timeline.stream.actors.class_at(row) else {
            return;
        };
        let group = row.group_path.as_ref();
        let id = row.actor_net_guid;
        match (row.field_name.as_deref(), group) {
            (Some("Owner"), _)
                if row.object_net_guid.is_none()
                    && group == class
                    && weapon(class)
                    && counters::declared(schema, row, 11, "Owner", 1_022_089_157) =>
            {
                self.owner(row)
            }
            (Some("NewCurrentEquippable"), groups::INVENTORY)
                if Agent::from_character_class(class).is_some()
                    && component(schema, row) == Some("InventoryComponent")
                    && counters::declared(
                        schema,
                        row,
                        row.handle,
                        "NewCurrentEquippable",
                        3_387_035_138,
                    ) =>
            {
                self.equip(row)
            }
            (Some("CurrentState"), "/Script/ShooterGame.EquippableStateMachineComponent")
                if component(schema, row) == Some("EquippableStateMachine")
                    && weapon(class)
                    && counters::declared(schema, row, 2, "CurrentState", 4_056_670_932) =>
            {
                self.reload(schema, row)
            }
            (
                Some("CancelInspect_Multicast"),
                "/Game/Characters/_Core/Emotes/CosmeticActionsComponent.CosmeticActionsComponent_C_ClassNetCache",
            ) if component(schema, row) == Some("CosmeticActionsComponent")
                && schema.field(group, row.handle)
                    == Some(("CancelInspect_Multicast", 3_504_468_115))
                && row.bit_count == 9
                && row.raw_bits.as_deref() == Some(&[0, 0]) =>
            {
                self.inspect(row, Action::InspectCancelled)
            }
            (Some("Instigator"), _)
                if group == class
                    && row.object_net_guid.is_none()
                    && (finisher(class) || class.starts_with("/Game/Characters/Paprika/"))
                    && counters::declared(schema, row, 13, "Instigator", 220_456_479) =>
            {
                if let Ok(pawn) = field_guid(row) {
                    self.weapons.instigators.insert(id, pawn);
                }
            }
            (Some("MulticastUnhideFromHolster"), _)
                if class.starts_with("/Game/Characters/Paprika/")
                    && row.bit_count == 0
                    && rpc::route(
                        &self.timeline.stream.actors,
                        schema,
                        row,
                        "MulticastUnhideFromHolster",
                        2_685_513_090,
                    )
                    .is_some() =>
            {
                self.action(
                    row,
                    Action::UnhiddenFromHolster,
                    self.weapons
                        .instigators
                        .get(&id)
                        .copied()
                        .unwrap_or_default(),
                    None,
                );
            }
            (
                Some("MulticastSetTimerDuration.NewDuration"),
                "/Script/ShooterGame.SyncedTimerComponent_ClassNetCache",
            )
            | (Some(vrf_records::UNRESOLVED_CLASS_NET_CACHE_PAYLOAD_FIELD_NAME), "DropGunsTimer")
                if class.ends_with(".GameObject_Paprika_X_LevitateZone_C")
                    && drop_duration(schema, row).is_some() =>
            {
                self.action(
                    row,
                    Action::DropTimer,
                    self.weapons
                        .instigators
                        .get(&id)
                        .copied()
                        .unwrap_or_default(),
                    None,
                );
            }
            _ => {}
        }
    }

    pub(super) fn finishers(&mut self, rows: ReplayRecords<'_>) {
        if rows.fields.iter().any(|f| {
            f.group_path.as_ref() == KILLS
                && f.field_name
                    .as_deref()
                    .is_some_and(|n| n.ends_with(".bDidKillTriggerFinisher"))
                && f.value_bool() == Some(true)
        }) {
            for kill in kill_events(rows.fields).items {
                if kill.triggered_finisher != Some(true) {
                    continue;
                }
                let source = kill.source;
                let id = source.actor_net_guid;
                let Some(player) = self.timeline.player(id, source.packet_id) else {
                    continue;
                };
                let gun = self
                    .timeline
                    .pawn(id, source.packet_id)
                    .and_then(|pawn| self.weapons.hands.get(&pawn))
                    .copied()
                    .filter(|&gun| {
                        self.timeline
                            .class(gun, source.packet_id)
                            .is_some_and(weapon)
                    });
                self.history.weapons.push(WeaponEvent {
                    round: None,
                    time_ms: source.time_ms,
                    action: Action::Finisher,
                    actor_net_guid: id,
                    player_state_net_guid: Some(player),
                    weapon_net_guid: gun,
                });
            }
        }
        for a in rows.actors {
            if a.event != "open" || !a.class_path.as_deref().is_some_and(finisher) {
                continue;
            }
            let id = a.actor_net_guid;
            if self
                .timeline
                .stream
                .actors
                .get(id)
                .is_none_or(|v| v.opened.packet != a.packet_id)
            {
                continue;
            }
            let player = self
                .weapons
                .instigators
                .get(&id)
                .and_then(|&pawn| self.timeline.player(pawn, a.packet_id));
            self.history.weapons.push(WeaponEvent {
                round: None,
                time_ms: a.time_ms,
                action: Action::FinisherSpawned,
                actor_net_guid: id,
                player_state_net_guid: player,
                weapon_net_guid: None,
            });
        }
    }
}

fn finisher(class: &str) -> bool {
    class.starts_with("/Game/Equippables/Finishers/")
        && class.rsplit_once('.').is_some_and(|(_, leaf)| {
            leaf.starts_with("Finisher_")
                || (leaf.starts_with("FXC_") && leaf.contains("_Finisher"))
        })
}

// DropGunsTimer is normally a component alias. Only a duration call arms
// this observation. The paired expiry and stop are not extra drops.
fn drop_duration(schema: PacketSchema<'_>, row: &FieldRecord) -> Option<f32> {
    use vrf_base::Cursor;
    const TIMER: &str = "/Script/ShooterGame.SyncedTimerComponent_ClassNetCache";
    const PARAMS: &str = "/Script/ShooterGame.SyncedTimerComponent:MulticastSetTimerDuration";
    if component(schema, row) != Some("DropGunsTimer")
        || schema.field(TIMER, 1) != Some(("MulticastSetTimerDuration", 223_095_281))
        || schema.field(PARAMS, 0) != Some(("NewDuration", 4_069_010_149))
    {
        return None;
    }
    let seconds = match row.group_path.as_ref() {
        TIMER if rpc::argument(schema, row, PARAMS, 0, "NewDuration", 4_069_010_149) => {
            vrf_decode::wire::health::field_float(row).ok()?
        }
        "DropGunsTimer"
            if row.handle == u32::MAX
                && row.bit_count == 66
                && row.compatible_checksum.is_none()
                && row.value.is_none() =>
        {
            let raw = row.raw_bits.as_deref()?;
            if !vrf_decode::is_zero_padded(raw, row.bit_count) {
                return None;
            }
            let mut cursor = Cursor::with_bit_len(raw, row.bit_count.into()).ok()?;
            if cursor.read_serialized_int(3).ok()? != 1
                || u64::from(cursor.read_minimal_int_packed().ok()??) != cursor.bits_remaining()
                || cursor.read_bit().ok()?
                || cursor.read_minimal_int_packed().ok()?? != 1
                || cursor.read_minimal_int_packed().ok()?? != 32
            {
                return None;
            }
            let duration = f32::from_bits(cursor.read_bits(32).ok()? as u32);
            if cursor.read_minimal_int_packed().ok()?? != 0 || !cursor.at_end() {
                return None;
            }
            duration
        }
        _ => return None,
    };
    (seconds.is_finite() && seconds > 0.).then_some(seconds)
}

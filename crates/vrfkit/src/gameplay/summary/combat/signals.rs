//! A sighting concerns a caller's own visibility list. It is never a join
//! condition for a kill or assist, including when the list was omitted.
use crate::gameplay::{
    Association, RecordProvenance,
    abilities::lineage::{self, Source},
    actors::Actors,
    classes::Agent,
    counters::Position,
    health::Body,
    records::parent,
    review::{Context, Cursor, array, rpc},
    scores::Hit,
    summary::association::associate,
};
use crate::{FieldRecord, PacketSchema, ReplayRecords, groups::BOMB_GAME_STATE, wire::health};
use std::{collections::BTreeSet, ops::Range};

const ALARM: &str = "SoundTheAlarm";
const ARRAY: &str = "SoundTheAlarm.SpottedCharactersOnDeath";
const CALLER: &str = "SoundTheAlarm.CallingCharacter";
const ALARM_PARAMS: &str = "/Game/GameModes/Bomb/BombGameState.BombGameState_C:SoundTheAlarm";
const KILL: &str = "MulticastNotifyKilledEnemy";
const KILL_PARAMS: &str = "/Script/ShooterGame.ShooterCharacter:MulticastNotifyKilledEnemy";

#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct Sighting {
    pub character_net_guid: u32,
    /// Earlier reciprocal writes at the start of the alarm, when available.
    pub body: Option<Body>,
    pub character_row: u64,
    pub position_row: u64,
    pub position: [f64; 3],
}

#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Spotting {
    pub fields: Range<u64>,
    pub caller: Position,
    pub caller_net_guid: u32,
    pub caller_body: Option<Body>,
    /// None for an omitted list. An explicit empty list is Some(empty).
    pub sightings: Option<Vec<Sighting>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Notification {
    pub fields: Range<u64>,
    pub position: Position,
    pub victim_net_guid: u32,
    pub victim_body: Option<Body>,
    pub multikill_level: Option<i32>,
    /// Resolved on the notification's first row, separately from damage.
    pub source: Source,
}

fn character(actors: &Actors, row: &FieldRecord) -> Option<u32> {
    let id = rpc::reference(row)?;
    let a = actors.get(id)?;
    Agent::from_character_class(&a.class)?;
    a.active(RecordProvenance::of(row)).then_some(id)
}

fn sightings(
    actors: &Actors,
    schema: PacketSchema<'_>,
    rows: &[FieldRecord],
    ordinal: u64,
) -> Option<Vec<Sighting>> {
    let root = rows.last()?;
    if !rpc::argument(
        schema,
        root,
        ALARM_PARAMS,
        0,
        "SpottedCharactersOnDeath",
        3592556648,
    ) {
        return None;
    }
    for (h, name, crc) in [
        (1, "SpottedCharacter", 2283422916),
        (2, "CharacterPosition", 18986202),
    ] {
        let (rendered, checksum) = schema.field(ALARM_PARAMS, h)?;
        if checksum != crc || !rpc::member(rendered, name) {
            return None;
        }
    }
    let patch = array::decode(rows, ordinal, 0, true, |_, h| match h {
        1 => Some((1, "SpottedCharacter", false)),
        2 => Some((2, "CharacterPosition", false)),
        _ => None,
    })?;
    if patch.items.len() != patch.size as usize {
        return None;
    }
    let mut seen = BTreeSet::new();
    let mut points = Vec::new();
    for (index, item) in patch.items.iter().enumerate() {
        let (character_row, who) = item.child(1)?;
        let character_net_guid = character(actors, who)?;
        let (position_row, location) = item.child(2)?;
        if index != item.index as usize
            || position_row != character_row + 1
            || !seen.insert(character_net_guid)
        {
            return None;
        }
        let vrf_decode::FVector { x, y, z } = crate::gameplay::checked_location(location)?;
        points.push(Sighting {
            character_net_guid,
            body: None,
            character_row,
            position_row,
            position: [x, y, z],
        });
    }
    Some(points)
}

fn alarm(actors: &Actors, batch: ReplayRecords<'_>, i: usize, first: u64) -> Option<Spotting> {
    let row = &batch.fields[i];
    let class = rpc::route(actors, batch.schema, row, ALARM, 2360888472)?;
    if row.handle != 4
        || vrf_decode::canonical_group(class) != BOMB_GAME_STATE
        || !rpc::argument(
            batch.schema,
            row,
            ALARM_PARAMS,
            4,
            "CallingCharacter",
            2073560626,
        )
    {
        return None;
    }
    let caller_net_guid = character(actors, row)?;
    let mut start = first + i as u64;
    let spots = if let Some(prev) = i.checked_sub(1).map(|j| &batch.fields[j]).filter(|p| {
        rpc::same(row, p)
            && p.field_name
                .as_deref()
                .is_some_and(|n| n.starts_with(ARRAY))
    }) {
        if prev.field_name.as_deref() != Some(ARRAY) {
            return None;
        }
        let rows = parent(batch.fields, i - 1, ARRAY);
        let list = sightings(actors, batch.schema, rows, start - 1)?;
        start -= rows.len() as u64;
        Some(list)
    } else {
        None
    };
    Some(Spotting {
        fields: start..first + i as u64 + 1,
        caller: Position::new(row, first + i as u64),
        caller_net_guid,
        caller_body: None,
        sightings: spots,
    })
}

fn notification(
    actors: &Actors,
    batch: ReplayRecords<'_>,
    i: usize,
    first: u64,
) -> Option<Notification> {
    let row = &batch.fields[i];
    let class = rpc::route(actors, batch.schema, row, KILL, 3815993089)?;
    let target = batch.fields.get(i + 1)?;
    if !(8..=11).contains(&row.handle)
        || (Agent::from_character_class(class).is_none() && lineage::original(class).is_none())
        || !rpc::same(row, target)
        || !rpc::argument(
            batch.schema,
            row,
            KILL_PARAMS,
            0,
            "KillerCharacter",
            2200017198,
        )
        || !rpc::argument(
            batch.schema,
            target,
            KILL_PARAMS,
            1,
            "KilledCharacter",
            2683740638,
        )
        || rpc::reference(row)? != row.actor_net_guid
    {
        return None;
    }
    let victim_net_guid = character(actors, target)?;
    let mut end = i + 2;
    let level = if let Some(extra) = batch
        .fields
        .get(end)
        .filter(|r| rpc::same(row, r) && r.field_name.as_deref() != row.field_name.as_deref())
    {
        if !rpc::argument(
            batch.schema,
            extra,
            KILL_PARAMS,
            2,
            "MultikillLevel",
            3473214547,
        ) || extra.value_i64()? < 0
        {
            return None;
        }
        end += 1;
        Some(health::field_int(extra).ok()?)
    } else {
        None
    };
    Some(Notification {
        fields: first + i as u64..first + end as u64,
        position: Position::new(row, first + i as u64),
        victim_net_guid,
        victim_body: None,
        multikill_level: level,
        source: Source::Unresolved {
            pawn_net_guid: row.actor_net_guid,
        },
    })
}

#[derive(Default)]
pub(super) struct Signals {
    pub alarms: Vec<Spotting>,
    pub calls: Vec<Notification>,
    pub refused: u64,
}

impl Signals {
    pub fn observe(&mut self, actors: &Actors, batch: ReplayRecords<'_>, i: usize, first: u64) {
        match batch.fields[i].field_name.as_deref() {
            Some(CALLER) => match alarm(actors, batch, i, first) {
                Some(a) => self.alarms.push(a),
                None => self.refused += 1,
            },
            Some("MulticastNotifyKilledEnemy.KillerCharacter") => {
                match notification(actors, batch, i, first) {
                    Some(n) => self.calls.push(n),
                    None => self.refused += 1,
                }
            }
            _ => {}
        }
    }

    pub fn resolve(&mut self, context: &Context) {
        let mut cursor = context.cursor();
        for alarm in &mut self.alarms {
            cursor.before(alarm.fields.start);
            let at = alarm.caller.source;
            alarm.caller_body = cursor.prior.body(alarm.caller_net_guid, at);
            for sight in alarm.sightings.iter_mut().flatten() {
                sight.body = cursor.prior.body(sight.character_net_guid, at);
            }
        }
        let mut cursor = context.cursor();
        for call in &mut self.calls {
            cursor.before(call.fields.start);
            call.source = cursor.source(call.position.source.actor_net_guid, call.position.source);
            call.victim_body = cursor
                .prior
                .body(call.victim_net_guid, call.position.source);
        }
    }
}

/// Count candidates before testing packet order, sender or list size. No
/// attribute of a notification or an alarm participates in kill credit.
pub(super) struct Links {
    alarms: Vec<Association>,
    notifications: Vec<Association>,
}

fn precedes(hit: &Hit, at: Position, end: u64, body: Option<Body>) -> bool {
    let Some(body) = body else { return false };
    end <= hit.fields.start
        && at.source.packet_id < hit.position.source.packet_id
        && at.source.time_ms == hit.position.source.time_ms
        && body.character_net_guid == hit.damage.character
        && body.player_state_net_guid == hit.victim_player_state
        && body.player_state_row_ordinal == hit.player_state_link.field_row_ordinal
        && hit
            .victim_spawn
            .is_some_and(|p| p.field_row_ordinal == body.spawned_row_ordinal)
}

impl Spotting {
    fn corroborates(&self, hit: &Hit) -> bool {
        self.sightings
            .as_ref()
            .is_none_or(|s| (1..=5).contains(&s.len()))
            && precedes(hit, self.caller, self.fields.end, self.caller_body)
    }
}

impl Notification {
    fn corroborates(&self, hit: &Hit, source: &Source) -> bool {
        precedes(hit, self.position, self.fields.end, self.victim_body)
            && source == &self.source
            && source.player() == Some(hit.damage.damager_player_state)
    }
}

impl Links {
    pub fn new(h: &super::History, eligible: impl Fn(&Hit) -> bool) -> Self {
        let hits = || {
            h.scores.hits.iter().map(|hit| {
                eligible(hit).then_some((hit.damage.character, hit.position.source.time_ms))
            })
        };
        let alarms = h
            .spotting
            .iter()
            .map(|a| Some((a.caller_net_guid, a.caller.source.time_ms)));
        let calls = h
            .notifications
            .iter()
            .map(|n| Some((n.victim_net_guid, n.position.source.time_ms)));
        Self {
            alarms: associate(hits(), alarms, 0).forward,
            notifications: associate(hits(), calls, 0).forward,
        }
    }

    pub fn alarm(&self, h: &super::History, i: usize, hit: &Hit) -> Option<usize> {
        let j = self.alarms[i].index()?;
        h.spotting[j].corroborates(hit).then_some(j)
    }

    pub fn notification(
        &self,
        h: &super::History,
        i: usize,
        hit: &Hit,
        cursor: &Cursor<'_>,
    ) -> Option<usize> {
        let j = self.notifications[i].index()?;
        let call = &h.notifications[j];
        let source = cursor.source(call.position.source.actor_net_guid, hit.position.source);
        call.corroborates(hit, &source).then_some(j)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(hit: &Hit) -> Body {
        Body {
            character_net_guid: hit.damage.character,
            player_state_net_guid: hit.victim_player_state,
            player_state_row_ordinal: hit.player_state_link.field_row_ordinal,
            spawned_row_ordinal: hit.victim_spawn.unwrap().field_row_ordinal,
        }
    }

    fn example() -> (Hit, Spotting) {
        let mut hit = crate::gameplay::scores::example_hit(4, 10., 1, 31);
        hit.position.source.packet_id = 9;
        let mut caller = hit.position;
        caller.source.packet_id = 8;
        caller.field_row_ordinal = 30;
        let alarm = Spotting {
            fields: 30..31,
            caller,
            caller_net_guid: hit.damage.character,
            caller_body: Some(target(&hit)),
            sightings: None,
        };
        (hit, alarm)
    }

    #[test]
    fn a_marker_must_precede_the_call_in_a_distinct_packet_with_the_same_body() {
        let (hit, alarm) = example();
        assert!(alarm.corroborates(&hit));
        let mut other = alarm.clone();
        other.caller.source.time_ms -= 1;
        assert!(!other.corroborates(&hit));
        let mut other = alarm.clone();
        other.fields.end += 1;
        assert!(!other.corroborates(&hit));
        let mut other = alarm.clone();
        other.caller.source.packet_id += 1;
        assert!(!other.corroborates(&hit));
        let mut other = alarm;
        other.caller_body.as_mut().unwrap().spawned_row_ordinal += 1;
        assert!(!other.corroborates(&hit));
        other.caller_body = None;
        assert!(!other.corroborates(&hit));
    }

    #[test]
    fn omitted_alarm_list_is_distinct_from_an_invalid_or_oversized_list() {
        let (hit, mut alarm) = example();
        assert!(alarm.corroborates(&hit));
        let item = Sighting {
            character_net_guid: 6,
            body: None,
            character_row: 4,
            position_row: 5,
            position: [1.; 3],
        };
        alarm.sightings = Some(vec![]);
        assert!(!alarm.corroborates(&hit));
        alarm.sightings = Some(vec![item]);
        assert!(alarm.corroborates(&hit));
        alarm.sightings = Some(vec![item; 6]);
        assert!(!alarm.corroborates(&hit));
    }

    #[test]
    fn the_notification_requires_the_original_sender_chain() {
        let (hit, alarm) = example();
        let mut sender = target(&hit);
        sender.player_state_net_guid = hit.damage.damager_player_state;
        sender.character_net_guid = 202;
        let source = Source::Body(sender);
        let mut call = Notification {
            fields: alarm.fields,
            position: alarm.caller,
            victim_net_guid: alarm.caller_net_guid,
            victim_body: alarm.caller_body,
            multikill_level: None,
            source: source.clone(),
        };
        assert!(call.corroborates(&hit, &source));
        sender.player_state_row_ordinal += 1;
        assert!(!call.corroborates(&hit, &Source::Body(sender)));
        call.position.source.packet_id += 1;
        assert!(!call.corroborates(&hit, &source));
    }
}

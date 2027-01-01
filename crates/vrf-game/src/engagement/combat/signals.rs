#![forbid(unsafe_code)]

//! Optional death RPCs are independent witnesses. Match once per victim
//! and millisecond, then require the exact pre-hit body and packet boundary.
use super::{Context, History, Source};
use crate::{
    Association, RecordProvenance, actors::Actors, array, association::associate, classes::Agent,
    context::Cursor, counters::Position, groups, health::Body, ownership, records::parent, rpc,
    scores::Hit,
};
use std::{collections::BTreeSet, ops::Range};
use vrf_decode::wire::health;
use vrf_engine::ReplayRecords;
use vrf_records::{FieldRecord, PacketSchema};

pub(super) const CALLER: &str = "SoundTheAlarm.CallingCharacter";
pub(super) const KILLER: &str = "MulticastNotifyKilledEnemy.KillerCharacter";
const SPOTS: &str = "SoundTheAlarm.SpottedCharactersOnDeath";
const ALARM: &str = "/Game/GameModes/Bomb/BombGameState.BombGameState_C:SoundTheAlarm";
const NOTIFY: &str = "/Script/ShooterGame.ShooterCharacter:MulticastNotifyKilledEnemy";

#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct Sighting {
    pub character_net_guid: u32,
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
    pub source: Source,
}

fn character(actors: &Actors, field: &FieldRecord) -> Option<u32> {
    let id = rpc::reference(field)?;
    let actor = actors.get(id)?;
    Agent::from_character_class(&actor.class)?;
    actor.active(RecordProvenance::of(field)).then_some(id)
}

fn read_list(
    actors: &Actors,
    schema: PacketSchema<'_>,
    rows: &[FieldRecord],
    ordinal: u64,
) -> Option<Vec<Sighting>> {
    if !rpc::argument(
        schema,
        rows.last()?,
        ALARM,
        0,
        "SpottedCharactersOnDeath",
        3_592_556_648,
    ) {
        return None;
    }
    const MEMBERS: [(&str, u32); 2] = [
        ("SpottedCharacter", 2_283_422_916),
        ("CharacterPosition", 18_986_202),
    ];
    for (i, (token, expected)) in MEMBERS.iter().enumerate() {
        let (name, crc) = schema.field(ALARM, 1 + i as u32)?;
        if crc != *expected || !rpc::member(name, token) {
            return None;
        }
    }
    let list = array::decode(rows, ordinal, 0, true, |_, h| {
        Some((h, MEMBERS.get(h.checked_sub(1)? as usize)?.0, false))
    })?;
    if list.items.len() != list.size as usize {
        return None;
    }
    let mut seen = BTreeSet::new();
    list.items
        .iter()
        .enumerate()
        .map(|(i, row)| {
            let (character_row, pawn) = row.child(1)?;
            let (position_row, point) = row.child(2)?;
            let character_net_guid = character(actors, pawn)?;
            if row.index as usize != i
                || position_row != character_row + 1
                || !seen.insert(character_net_guid)
            {
                return None;
            }
            Some(Sighting {
                character_net_guid,
                body: None,
                character_row,
                position_row,
                position: crate::checked_location(point)?.to_array(),
            })
        })
        .collect()
}

impl Spotting {
    fn read(actors: &Actors, batch: ReplayRecords<'_>, i: usize, base: u64) -> Option<Self> {
        let field = &batch.fields[i];
        let class = rpc::route(actors, batch.schema, field, "SoundTheAlarm", 2_360_888_472)?;
        if field.handle != 4
            || vrf_decode::canonical_group(class) != groups::STATE
            || !rpc::argument(
                batch.schema,
                field,
                ALARM,
                4,
                "CallingCharacter",
                2_073_560_626,
            )
        {
            return None;
        }
        let caller_net_guid = character(actors, field)?;
        let ordinal = base + i as u64;
        let mut fields = ordinal..ordinal + 1;
        let mut sightings = None;
        if let Some(prev) = batch.fields[..i].last().filter(|p| rpc::same(field, p)) {
            match prev.field_name.as_deref() {
                Some(SPOTS) => {
                    let window = parent(batch.fields, i - 1, SPOTS);
                    sightings = Some(read_list(actors, batch.schema, window, ordinal - 1)?);
                    fields.start -= window.len() as u64;
                }
                Some(name) if name.starts_with(SPOTS) => return None,
                _ => {}
            }
        }
        Some(Self {
            fields,
            caller: Position::new(field, ordinal),
            caller_net_guid,
            caller_body: None,
            sightings,
        })
    }
}

impl Notification {
    fn read(actors: &Actors, batch: ReplayRecords<'_>, i: usize, base: u64) -> Option<Self> {
        let schema = batch.schema;
        let row = &batch.fields[i];
        let class = rpc::route(
            actors,
            schema,
            row,
            "MulticastNotifyKilledEnemy",
            3_815_993_089,
        )?;
        let victim = batch.fields.get(i + 1)?;
        if !(8..=11).contains(&row.handle)
            || (Agent::from_character_class(class).is_none()
                && ownership::original(class).is_none())
            || !rpc::same(row, victim)
            || !rpc::argument(schema, row, NOTIFY, 0, "KillerCharacter", 2_200_017_198)
            || !rpc::argument(schema, victim, NOTIFY, 1, "KilledCharacter", 2_683_740_638)
            || rpc::reference(row)? != row.actor_net_guid
        {
            return None;
        }
        let victim_net_guid = character(actors, victim)?;
        let ordinal = base + i as u64;
        let mut fields = ordinal..ordinal + 2;
        let mut multikill_level = None;
        if let Some(extra) = batch
            .fields
            .get(i + 2)
            .filter(|f| rpc::same(f, row) && f.field_name != row.field_name)
        {
            if !rpc::argument(schema, extra, NOTIFY, 2, "MultikillLevel", 3_473_214_547)
                || extra.value_i64()? < 0
            {
                return None;
            }
            multikill_level = Some(health::field_int(extra).ok()?);
            fields.end += 1;
        }
        Some(Self {
            fields,
            position: Position::new(row, ordinal),
            victim_net_guid,
            victim_body: None,
            multikill_level,
            source: Source::Unresolved {
                pawn_net_guid: row.actor_net_guid,
            },
        })
    }
}

#[derive(Default)]
pub(super) struct Signals {
    pub alarms: Vec<Spotting>,
    pub calls: Vec<Notification>,
    pub refused: u64,
}

impl Signals {
    pub fn capture(&mut self, actors: &Actors, batch: ReplayRecords<'_>, i: usize, base: u64) {
        let accepted = match batch.fields[i].field_name.as_deref() {
            Some(CALLER) => Spotting::read(actors, batch, i, base).map(|a| self.alarms.push(a)),
            Some(KILLER) => Notification::read(actors, batch, i, base).map(|n| self.calls.push(n)),
            _ => return,
        };
        self.refused += u64::from(accepted.is_none());
    }
    pub fn resolve(&mut self, ctx: &Context) {
        let mut c = ctx.cursor();
        for a in &mut self.alarms {
            c.before(a.fields.start);
            let at = a.caller.source;
            a.caller_body = c.prior.body(a.caller_net_guid, at);
            for point in a.sightings.iter_mut().flatten() {
                point.body = c.prior.body(point.character_net_guid, at);
            }
        }
        let mut c = ctx.cursor();
        for n in &mut self.calls {
            c.before(n.fields.start);
            let at = n.position.source;
            n.source = c.source(at.actor_net_guid, at);
            n.victim_body = c.prior.body(n.victim_net_guid, at);
        }
    }
}

fn earlier(hit: &Hit, position: Position, end: u64, body: Option<Body>) -> bool {
    let Some(b) = body else { return false };
    let at = hit.position.source;
    end <= hit.fields.start
        && position.source.packet_id < at.packet_id
        && position.source.time_ms == at.time_ms
        && b.character_net_guid == hit.damage.character
        && b.player_state_net_guid == hit.victim_player_state
        && b.player_state_row_ordinal == hit.player_state_link.field_row_ordinal
        && hit
            .victim_spawn
            .is_some_and(|s| s.field_row_ordinal == b.spawned_row_ordinal)
}

pub(super) struct Links {
    alarms: Vec<Association>,
    calls: Vec<Association>,
}
impl Links {
    pub fn new(history: &History, eligible: impl Fn(&Hit) -> bool) -> Self {
        let victims = || {
            history
                .scores
                .hits
                .iter()
                .map(|h| eligible(h).then_some((h.damage.character, h.position.source.time_ms)))
        };
        let alarms = history
            .spotting
            .iter()
            .map(|a| Some((a.caller_net_guid, a.caller.source.time_ms)));
        let calls = history
            .notifications
            .iter()
            .map(|n| Some((n.victim_net_guid, n.position.source.time_ms)));
        Self {
            alarms: associate(victims(), alarms, 0).forward,
            calls: associate(victims(), calls, 0).forward,
        }
    }
    pub fn alarm(&self, h: &History, i: usize, hit: &Hit) -> Option<usize> {
        let j = self.alarms[i].index()?;
        let alarm = &h.spotting[j];
        (alarm
            .sightings
            .as_ref()
            .is_none_or(|v| (1..=5).contains(&v.len()))
            && earlier(hit, alarm.caller, alarm.fields.end, alarm.caller_body))
        .then_some(j)
    }
    pub fn notification(&self, h: &History, i: usize, hit: &Hit, c: &Cursor<'_>) -> Option<usize> {
        let j = self.calls[i].index()?;
        let call = &h.notifications[j];
        let source = c.source(call.position.source.actor_net_guid, hit.position.source);
        (earlier(hit, call.position, call.fields.end, call.victim_body)
            && source == call.source
            && source.player() == Some(hit.damage.damager_player_state))
        .then_some(j)
    }
}

#![forbid(unsafe_code)]

//! Opt-in main-stream melee impacts, including impacts against world geometry.
//!
//! Each row comes from one validated [Route::MeleeImpact] call. Geometry is
//! in world centimeters. Signed normal components are multiples of 1/32767.
//! [HitResult::impact_point] and [HitResult::impact_normal] expand omitted
//! overrides. A backstab is explicit only when the optional argument is sent.
//! Neither the geometry nor the flag establishes damage or a kill.
//!
//! [read_bytes] and the native read_path return a redacted [History] with a
//! separate, potentially sensitive engine summary. A shared walk must include
//! [Builder::WIRE_ROUTES] and deliver every main packet to [Builder::observe].

mod json;

pub use crate::support::stream::saved::Error;
use crate::{
    IdentityError, RecordProvenance,
    counters::{Origin, Stream, declared},
    identity::checked_guid,
    projection, rpc,
    support::players::Players,
};
pub use vrf_decode::melee::HitResult;
use vrf_decode::{Route, Routes, Value};
use vrf_engine::{ReplayEvent, ReplayRecords, ReplaySummary};
use vrf_records::{FieldRecord, FxHashMap, PacketSchema};

const WEAPON: &str = "/Game/Equippables/Melee/Ability_Melee_Base.Ability_Melee_Base_C";
const OWNER: (&str, u32) = ("Owner", 1_022_089_157);
const INSTIGATOR: (&str, u32) = ("Instigator", 220_456_479);
const RECEIVER: &str = "/Script/ShooterGame.MeleeAttackStateComponent_ClassNetCache";
const PARAMETERS: &str = "/Script/ShooterGame.MeleeAttackStateComponent:MulticastHitImpact";

#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Impact {
    /// Weapon actor, attack state component and packet coordinates.
    pub source: RecordProvenance,
    pub field_row_ordinal: u64,
    pub round_number: Option<u32>,
    /// Both proven weapon references must name the same character.
    pub attacker_player_state_ref: Option<u32>,
    /// Only a hit actor with a proven prior character link supplies a victim.
    pub victim_player_state_ref: Option<u32>,
    pub was_backstab: Option<bool>,
    /// Preserved even when the spelling is withheld.
    pub bone_present: bool,
    /// The original hit, with non-anatomical bone labels removed.
    pub hit: HitResult,
}

#[derive(Debug, Default, Clone, PartialEq)]
#[non_exhaustive]
pub struct History {
    pub impacts: Vec<Impact>,
    /// Selected whole calls that failed decoding or live declaration checks.
    pub refused: u64,
    pub identity_error: Option<IdentityError>,
}

fn public_bone(name: &str) -> bool {
    const CENTER: &[&str] = &[
        "Head", "Neck", "Pelvis", "Spine", "Spine1", "Spine2", "Spine3", "Spine4", "Chest", "Root",
    ];
    const PAIRED: &[&str] = &[
        "Shoulder", "Elbow", "Hand", "Hip", "Knee", "Foot", "Clavicle", "Wrist", "Ankle", "Thigh",
        "Calf",
    ];
    match name.split_once('_') {
        None => CENTER.iter().any(|b| name.eq_ignore_ascii_case(b)),
        Some(("l" | "r" | "L" | "R", bone)) => PAIRED.iter().any(|b| bone.eq_ignore_ascii_case(b)),
        _ => false,
    }
}

#[derive(Default)]
struct Weapon {
    owner: Option<(u32, RecordProvenance)>,
    instigator: Option<(u32, RecordProvenance)>,
}

impl Weapon {
    fn character(&self, row: &FieldRecord) -> Option<(u32, u32)> {
        let (actor, owner) = self.owner?;
        let (pawn, instigator) = self.instigator?;
        let prior = |source: RecordProvenance| {
            source.channel_index == row.channel_index
                && source.packet_id < row.packet_id
                && source.time_ms <= row.time_ms
        };
        (actor == pawn && actor != 0 && prior(owner) && prior(instigator))
            .then_some((actor, owner.packet_id.min(instigator.packet_id)))
    }
}

#[derive(Default)]
pub struct Builder {
    stream: Stream,
    players: Players,
    events: u64,
    weapons: FxHashMap<u32, Weapon>,
    history: History,
    error: Option<Error>,
}

history!(Routes::only(Builder::WIRE_ROUTES));
pub use read as read_bytes;

// Whole-call framing, reference checks and optional argument binding are
// already proven by the wire decoder. Also require the final packet schema
// to still describe the same call.
fn live(schema: PacketSchema<'_>, fields: &[FieldRecord], backstab: Option<bool>) -> bool {
    let Some(hit) = fields.first() else {
        return false;
    };
    hit.group_path.as_ref() == RECEIVER
        && hit.handle == 1
        && schema.slot_count(RECEIVER) == Some(2)
        && schema.slot_count(PARAMETERS) == Some(3)
        && schema.field(RECEIVER, 1) == Some(("MulticastHitImpact", 1_443_370_584))
        && rpc::argument(schema, hit, PARAMETERS, 0, "HitResult", 39_301_996)
        && match (fields, backstab) {
            ([_], None) => true,
            ([_, flag], Some(true)) => {
                rpc::same(hit, flag)
                    && rpc::argument(schema, flag, PARAMETERS, 1, "bWasBackstab", 1_816_745_053)
                    && flag.value_bool() == Some(true)
            }
            _ => false,
        }
}

impl Builder {
    pub const WIRE_ROUTES: &'static [Route] = &[Route::MeleeImpact];

    pub fn observe(&mut self, event: &ReplayEvent<'_>) -> Result<(), Error> {
        sticky!(self, {
            projection::enter(&mut self.stream.branch, event, Error::Incomplete)?;
            self.players.observe(event)?;
            match event {
                ReplayEvent::ContainerEvent(_) => self.events += 1,
                ReplayEvent::Records(rows) => self.packet(*rows)?,
                _ => {}
            }
            Ok(())
        })
    }

    fn ownership(&mut self, rows: ReplayRecords<'_>) {
        for actor in rows.actors {
            self.weapons.remove(&actor.actor_net_guid);
        }
        for row in rows.fields {
            if row.object_net_guid.is_some() || row.group_path.as_ref() != WEAPON {
                continue;
            }
            let id = row.actor_net_guid;
            let verify = |slot, (name, crc)| {
                if self.stream.actors.class_at(row) != Some(WEAPON)
                    || !declared(rows.schema, row, slot, name, crc)
                {
                    return None;
                }
                Some((checked_guid(row).ok()?, RecordProvenance::of(row)))
            };
            // Null and malformed writes supersede prior ownership. A write
            // in the impact packet cannot prove which owner acted.
            if row.handle == 11 || row.field_name.as_deref() == Some(OWNER.0) {
                self.weapons.entry(id).or_default().owner = verify(11, OWNER);
            }
            if row.handle == 13 || row.field_name.as_deref() == Some(INSTIGATOR.0) {
                self.weapons.entry(id).or_default().instigator = verify(13, INSTIGATOR);
            }
        }
    }

    fn attacker(&self, rows: ReplayRecords<'_>, row: &FieldRecord) -> Option<u32> {
        let actors = &self.stream.actors;
        if actors.class_at(row) != Some(WEAPON)
            || rows.schema.field(WEAPON, 11) != Some(OWNER)
            || rows.schema.field(WEAPON, 13) != Some(INSTIGATOR)
        {
            return None;
        }
        let (character, first) = self.weapons.get(&row.actor_net_guid)?.character(row)?;
        let link = self.players.link(actors, rows, row, character)?;
        (link.body_open <= first).then_some(link.player)
    }

    fn packet(&mut self, rows: ReplayRecords<'_>) -> Result<(), Error> {
        let first = self.stream.record(rows).ok_or(Error::Incomplete)?;
        if !rows.wire_routes.contains(Route::MeleeImpact) {
            return Err(Error::Incomplete);
        }
        self.ownership(rows);
        for call in rows.wire_values.ok_or(Error::Incomplete)? {
            if call.route != Route::MeleeImpact {
                continue;
            }
            let fields = call.source(rows.fields).ok_or(Error::Incomplete)?;
            let Ok(Value::MeleeImpact(impact)) = &call.value else {
                self.history.refused += 1;
                continue;
            };
            if !live(rows.schema, fields, impact.was_backstab) {
                self.history.refused += 1;
                continue;
            }
            let row = &fields[0];
            let mut hit = impact.hit.clone();
            let bone_present = hit.bone_name.is_some();
            hit.bone_name = hit.bone_name.filter(|name| public_bone(name));
            self.history.impacts.push(Impact {
                source: RecordProvenance::of(row),
                field_row_ordinal: first + call.fields.start as u64,
                round_number: None,
                attacker_player_state_ref: self.attacker(rows, row),
                victim_player_state_ref: self
                    .players
                    .link(&self.stream.actors, rows, row, hit.actor_net_guid)
                    .map(|link| link.player),
                was_backstab: impact.was_backstab,
                bone_present,
                hit,
            });
        }
        Ok(())
    }

    pub fn finish(mut self, summary: &ReplaySummary) -> Result<History, Error> {
        projection::check_clock(self.error, summary, Error::Clock)?;
        if !self.stream.complete(summary, Origin::FirstWrite)
            || self.events != summary.event_chunks
            || !summary.wire_counts.as_ref().is_some_and(|counts| {
                counts.routes.contains(Route::MeleeImpact)
                    && counts.get(Route::MeleeImpact).observed
                        == self.history.impacts.len() as u64 + self.history.refused
            })
        {
            return Err(Error::Incomplete);
        }
        self.history.identity_error = self.players.error;
        for item in &mut self.history.impacts {
            item.round_number = self.players.round(item.source.time_ms).map(|(_, n)| n);
        }
        Ok(self.history)
    }
}

#![forbid(unsafe_code)]

//! Physical row grouping. A repeated member begins another sparse write.
//! Names and packet coordinates survive expansion, even on untyped parents.
use crate::{ActorReference, Team, groups};
use smallvec::SmallVec;
use std::collections::{BTreeMap, HashSet};
use vrf_decode::{
    Route, Value,
    structs::{EliminatedTeam, RoundResult},
};
use vrf_engine::{ReplayRecords, may_follow_rpc_params};
use vrf_records::{FieldRecord, PacketSchema};

pub(crate) const KILLS: &str = "/Script/ShooterGame.PlayerMatchStatsComponent";
const DAMAGE: &str = "/Script/ShooterGame.DamageableComponent_ClassNetCache";

#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Projection<T> {
    pub items: Vec<T>,
    pub refused: u64,
    pub parents_without_elements: u64,
}

impl<T> Default for Projection<T> {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            refused: 0,
            parents_without_elements: 0,
        }
    }
}

impl<T> Projection<T> {
    fn append(&mut self, item: Option<T>) {
        match item {
            Some(value) => self.items.push(value),
            None => self.refused += 1,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub struct RecordProvenance {
    pub time_ms: u32,
    pub packet_id: u32,
    pub channel_index: u32,
    pub actor_net_guid: u32,
    pub object_net_guid: Option<u32>,
}

impl RecordProvenance {
    pub fn of(row: &FieldRecord) -> Self {
        Self {
            packet_id: row.packet_id,
            time_ms: row.time_ms,
            actor_net_guid: row.actor_net_guid,
            channel_index: row.channel_index,
            object_net_guid: row.object_net_guid,
        }
    }
}

pub(crate) fn same_source(a: &FieldRecord, b: &FieldRecord) -> bool {
    (
        a.packet_id,
        a.channel_index,
        a.actor_net_guid,
        a.object_net_guid,
    ) == (
        b.packet_id,
        b.channel_index,
        b.actor_net_guid,
        b.object_net_guid,
    )
}

/// Return just the contiguous expansion ending at the given parent.
pub fn parent<'a>(fields: &'a [FieldRecord], index: usize, name: &str) -> &'a [FieldRecord] {
    let Some(last) = fields.get(index) else {
        return &[];
    };
    let start = fields[..index]
        .iter()
        .rposition(|r| {
            r.time_ms != last.time_ms
                || r.group_path != last.group_path
                || !same_source(r, last)
                || !r
                    .field_name
                    .as_deref()
                    .and_then(|n| n.strip_prefix(name))
                    .is_some_and(|s| s.starts_with('['))
        })
        .map_or(0, |i| i + 1);
    &fields[start..=index]
}

pub fn split_index(suffix: &str) -> Option<(usize, &str)> {
    let (digits, tail) = suffix.strip_prefix('[')?.split_once("].")?;
    if digits.starts_with('+') || digits.len() > 1 && digits.starts_with('0') {
        return None;
    }
    Some((digits.parse().ok()?, tail))
}

type Part<'a> = (&'a str, &'a FieldRecord);

fn batches<'a>(
    fields: &'a [FieldRecord],
    group: &str,
    families: &[&str],
    mut consume: impl FnMut(usize, &[Part<'a>], bool),
) {
    let mut batch = SmallVec::<[Part; 12]>::new();
    let mut names = HashSet::new();
    let mut family = 0;
    let mut split = true;
    let mut refused = false;
    for row in fields
        .iter()
        .filter(|f| vrf_decode::canonical_group(&f.group_path) == group)
    {
        let Some(label) = row.field_name.as_deref() else {
            split = true;
            continue;
        };
        let matched = families.iter().enumerate().find_map(|(i, prefix)| {
            let rest = label.strip_prefix(prefix)?;
            (prefix.ends_with('.') || rest.is_empty() || rest.starts_with('[')).then_some((i, rest))
        });
        let Some((index, name)) = matched else {
            if !split && families[family].strip_suffix('.') == Some(label) {
                let first = batch[0].1;
                refused |= same_source(first, row)
                    && first.handle == row.handle
                    && may_follow_rpc_params(row);
            }
            split = true;
            continue;
        };
        let continues = !split && index == family && same_source(batch[0].1, row) && {
            if batch.len() < 32 {
                !batch.iter().any(|(n, _)| *n == name)
            } else {
                if names.is_empty() {
                    names.extend(batch.iter().map(|p| p.0));
                }
                names.insert(name)
            }
        };
        if !continues && !batch.is_empty() {
            consume(family, &batch, refused);
            batch.clear();
            names.clear();
            refused = false;
        }
        family = index;
        split = name.is_empty() && !batch.is_empty();
        batch.push((name, row));
    }
    if !batch.is_empty() {
        consume(family, &batch, refused);
    }
}

type Member<'a> = (usize, &'a str, &'a FieldRecord);

fn array<T>(
    fields: &[FieldRecord],
    group: &str,
    label: &str,
    read: impl Fn(RecordProvenance, usize, &[Member<'_>]) -> Option<T>,
) -> Projection<T> {
    let mut result = Projection::default();
    append_array(&mut result, fields, group, label, read);
    result
}

fn append_array<T>(
    result: &mut Projection<T>,
    fields: &[FieldRecord],
    group: &str,
    label: &str,
    read: impl Fn(RecordProvenance, usize, &[Member<'_>]) -> Option<T>,
) {
    let mut members = SmallVec::<[Member; 12]>::new();
    batches(fields, group, &[label], |_, parts, _| {
        members.clear();
        for &(name, row) in parts {
            if let Some((i, key)) = split_index(name) {
                members.push((i, key, row));
            }
        }
        if members.is_empty() && parts.iter().any(|part| part.0.is_empty()) {
            result.parents_without_elements += 1;
        }
        members.sort_by_key(|part| part.0);
        for edit in members.chunk_by(|a, b| a.0 == b.0) {
            let (i, _, row) = edit[0];
            result.append(read(RecordProvenance::of(row), i, edit));
        }
    });
}

fn actor(row: &FieldRecord) -> Option<ActorReference> {
    Some(ActorReference {
        net_guid: row.value_i64()?.try_into().ok()?,
    })
}

#[derive(Debug, Clone, Default, PartialEq)]
#[non_exhaustive]
pub struct KillEvent {
    pub source: RecordProvenance,
    pub index: usize,
    pub victim: Option<ActorReference>,
    pub damage_region: Option<i64>,
    pub damage_taken: Option<f64>,
    pub damage_type: Option<ActorReference>,
    pub game_time_elapsed: Option<f64>,
    pub killing_equippable_class: Option<ActorReference>,
    pub round_number: Option<i64>,
    pub round_timestamp: Option<f64>,
    pub weapon_theme: Option<String>,
    pub triggered_finisher: Option<bool>,
    pub assisting_players: Vec<ActorReference>,
}

pub fn kill_events(fields: &[FieldRecord]) -> Projection<KillEvent> {
    let mut result = Projection::default();
    append_kills(&mut result, fields);
    result
}

pub(crate) fn append_kills(result: &mut Projection<KillEvent>, fields: &[FieldRecord]) {
    fn read(source: RecordProvenance, index: usize, children: &[Member<'_>]) -> Option<KillEvent> {
        let mut kill = KillEvent {
            source,
            index,
            ..Default::default()
        };
        let mut helpers = BTreeMap::new();
        for &(_, key, value) in children {
            match key {
                "Victim" => kill.victim = Some(actor(value)?),
                "DamageType" => kill.damage_type = Some(actor(value)?),
                "KillingEquippableClass" => kill.killing_equippable_class = Some(actor(value)?),
                "RoundNumber" => kill.round_number = Some(value.value_i64()?),
                "DamageRegion" => kill.damage_region = Some(value.value_i64()?),
                "RoundTimestamp" => kill.round_timestamp = Some(value.value_f64()?),
                "GameTimeElapsed" => kill.game_time_elapsed = Some(value.value_f64()?),
                "DamageTaken" => kill.damage_taken = Some(value.value_f64()?),
                "WeaponTheme" => kill.weapon_theme = Some(value.value_str()?.into()),
                "bDidKillTriggerFinisher" => kill.triggered_finisher = Some(value.value_bool()?),
                _ => {
                    if let Some((i, "AssistingPlayers")) =
                        key.strip_prefix("AssistingPlayers").and_then(split_index)
                    {
                        helpers.insert(i, actor(value)?);
                    }
                }
            }
        }
        kill.assisting_players.extend(helpers.into_values());
        Some(kill)
    }
    append_array(result, fields, KILLS, "KillData", read);
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct TeamResult {
    pub index: usize,
    pub team_name: Option<String>,
    pub team_number: Option<i64>,
    pub team_role: Option<String>,
    pub team_outcome: Option<i64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct RoundResultEvent {
    pub source: RecordProvenance,
    pub index: usize,
    pub round_number: Option<i64>,
    pub result: Option<String>,
    pub winning_team: Option<String>,
    pub winning_team_role: Option<String>,
    pub winning_team_mode: Option<i64>,
    pub teams: Vec<TeamResult>,
    pub eliminated_teams: Option<Vec<EliminatedTeam>>,
}

pub fn round_result_events(fields: &[FieldRecord]) -> Projection<RoundResultEvent> {
    array(
        fields,
        groups::STATE,
        "RoundResults",
        |source, index, children| {
            let mut win = RoundResultEvent {
                source,
                index,
                ..Default::default()
            };
            let mut sides = BTreeMap::new();
            for &(_, key, row) in children {
                match key {
                    "RoundNumber" => win.round_number = Some(row.value_i64()?),
                    "WinningTeam" => win.winning_team = Some(row.value_str()?.into()),
                    "WinningTeamMode" => win.winning_team_mode = Some(row.value_i64()?),
                    "WinningTeamRole" => win.winning_team_role = Some(row.value_str()?.into()),
                    "RoundResult" => win.result = Some(row.value_str()?.into()),
                    _ => {
                        let Some((index, part)) =
                            key.strip_prefix("TeamResults").and_then(split_index)
                        else {
                            continue;
                        };
                        let slot = sides.entry(index);
                        let side = move || {
                            slot.or_insert_with(|| TeamResult {
                                index,
                                ..Default::default()
                            })
                        };
                        match part {
                            "TeamName" => side().team_name = Some(row.value_str()?.into()),
                            "TeamRole" => side().team_role = Some(row.value_str()?.into()),
                            "TeamNumber" => side().team_number = Some(row.value_i64()?),
                            "TeamOutcome" => side().team_outcome = Some(row.value_i64()?),
                            _ => {}
                        }
                    }
                }
            }
            win.teams.extend(sides.into_values());
            Some(win)
        },
    )
}

impl RoundResultEvent {
    fn matches(&self, wire: &RoundResult) -> bool {
        let teams = wire.team_results.as_deref().unwrap_or_default();
        self.index == wire.round_number as usize
            && self.round_number == Some(i64::from(wire.round_number))
            && self.winning_team_mode == wire.winning_team_mode.map(i64::from)
            && self.winning_team == wire.winning_team
            && self.result.as_deref() == wire.round_result.map(|r| r.as_str())
            && self.winning_team_role.as_deref() == wire.winning_team_role.map(|r| r.as_str())
            && self.teams.len() == teams.len()
            && self.teams.iter().zip(teams).all(|(side, raw)| {
                side.index == raw.index as usize
                    && side.team_name == raw.team_name
                    && side.team_number == raw.team_number.map(i64::from)
                    && side.team_outcome == raw.team_outcome.map(i64::from)
                    && side.team_role.as_deref() == raw.team_role.map(|r| r.as_str())
            })
    }
}

/// Attach eliminated-team evidence only when the entire independent decode
/// agrees with the expansion at this exact parent.
pub fn round_result_update(
    packet: ReplayRecords<'_>,
    index: usize,
) -> Option<Projection<RoundResultEvent>> {
    let row = packet.fields.get(index)?;
    if row.field_name.as_deref() != Some("RoundResults")
        || vrf_decode::canonical_group(&row.group_path) != groups::STATE
    {
        return None;
    }
    let mut rows = round_result_events(parent(packet.fields, index, "RoundResults"));
    if !packet.wire_routes.contains(Route::RoundResults) {
        return Some(rows);
    }
    let wire = packet.wire_at(index).and_then(|item| {
        if item.route != Route::RoundResults || item.fields != (index..index + 1) {
            return None;
        }
        match item.value.as_ref().ok()? {
            Value::RoundResults(updates) => Some(updates),
            _ => None,
        }
    });
    if let Some(writes) = wire.filter(|w| {
        rows.refused == 0
            && w.len() == rows.items.len()
            && rows
                .items
                .iter()
                .zip(w.iter())
                .all(|(edit, w)| edit.matches(&w.result))
    }) {
        for (edit, write) in rows.items.iter_mut().zip(writes) {
            edit.eliminated_teams.clone_from(&write.eliminated_teams);
        }
    } else {
        rows.items.clear();
        rows.refused = 1;
    }
    Some(rows)
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct TeamEconomyEvent {
    pub source: RecordProvenance,
    pub element: usize,
    pub index: Option<i64>,
    pub replication_id: Option<i64>,
    pub loadout_value: Option<i64>,
    pub average_loadout_value: Option<i64>,
}

impl TeamEconomyEvent {
    pub fn team_component_net_guid(&self) -> Option<u32> {
        u32::try_from(self.replication_id?)
            .ok()
            .filter(|n| *n != 0 && n % 2 == 0)
    }

    pub fn team(&self, schema: PacketSchema<'_>) -> Option<Team> {
        Team::from_component(
            schema,
            self.source.actor_net_guid,
            self.team_component_net_guid()?,
        )
    }
}

pub fn team_economy_events(fields: &[FieldRecord]) -> Projection<TeamEconomyEvent> {
    array(
        fields,
        groups::STATE,
        "TeamEconomy",
        |source, element, children| {
            let mut event = TeamEconomyEvent {
                source,
                element,
                ..Default::default()
            };
            for &(_, key, row) in children {
                let slot = match key {
                    "Index" => &mut event.index,
                    "ReplicationId" => &mut event.replication_id,
                    "LoadoutValue" => &mut event.loadout_value,
                    "AverageLoadoutValue" => &mut event.average_loadout_value,
                    _ => continue,
                };
                *slot = Some(row.value_i64()?);
            }
            Some(event)
        },
    )
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct RoundInfoEvent {
    pub source: RecordProvenance,
    pub element: usize,
    pub round_number: Option<i64>,
    pub start_of_round_money: Option<i64>,
    pub start_of_round_loadout_value: Option<i64>,
    pub end_of_round_money: Option<i64>,
    pub end_of_round_loadout_value: Option<i64>,
}

pub fn round_info_events(fields: &[FieldRecord]) -> Projection<RoundInfoEvent> {
    array(
        fields,
        groups::INFO,
        "RoundInfos",
        |source, element, children| {
            let mut event = RoundInfoEvent {
                source,
                element,
                ..Default::default()
            };
            for &(_, key, row) in children {
                let slot = match key {
                    "RoundNumber" => &mut event.round_number,
                    "StartOfRoundMoney" => &mut event.start_of_round_money,
                    "StartOfRoundLoadoutValue" => &mut event.start_of_round_loadout_value,
                    "EndOfRoundMoney" => &mut event.end_of_round_money,
                    "EndOfRoundLoadoutValue" => &mut event.end_of_round_loadout_value,
                    _ => continue,
                };
                *slot = Some(row.value_i64()?);
            }
            Some(event)
        },
    )
}

mod damage;
pub use damage::*;

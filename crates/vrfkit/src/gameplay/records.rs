//! Typed projections of decoded `FieldRecord` batches: damage notifications,
//! round results, team economy, kill data and per-round economy.
//!
//! Every function is a pure pass over a slice the caller already holds
//! (`ReplayEvent::Records`' fields); nothing runs unless it is called, and the
//! reader, the writers and the CLI never call it. Rows are never changed.
//!
//! # Grouping
//!
//! A projection keeps one frame per replicated invocation: the rows of its
//! canonical group and name prefix that share packet, channel, actor and
//! subobject and arrive one after another (rows of other groups between them
//! are skipped). A frame ends where any of those change, where the prefix
//! changes, where an unrelated row of the same group appears, where a member
//! repeats, or after a parent row that follows its child rows (the second
//! invocation in one packet). Swiftplay's canonical bomb game state group is
//! matched as `BombGameState`. Array projections cut each frame into its
//! `Name[i]` elements; unknown nested members create no element.
//!
//! # Refusals
//!
//! A frame or element that names a member this module reads but carries it
//! with another value type is refused whole and counted in
//! [`Projection::refused`]: a partly read record would pass as a complete one.
//! A member the wire did not send is `None`, never zero, and a member this
//! module does not read is ignored. Nothing here resolves a reference to a
//! player, awards credit or joins an event to another: [`ActorReference`] stays
//! a bare wire value.

use std::collections::BTreeMap;

use vrf_export::FieldRecord;

use super::ActorReference;
use crate::groups::{BOMB_GAME_STATE, OWNER_EXCLUSIVE_PLAYER_INFO};

const DAMAGE_GROUP: &str = "/Script/ShooterGame.DamageableComponent_ClassNetCache";
const KILL_DATA_GROUP: &str = "/Script/ShooterGame.PlayerMatchStatsComponent";

/// What a projection found: the records read and the frames or elements it
/// refused. `refused` is printed even when zero by every consumer in this
/// repository, so a projection that stopped matching cannot pass for a quiet
/// replay.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Projection<T> {
    pub items: Vec<T>,
    /// Frames or elements that named a member this module reads with another
    /// value type, or repeated an array element, and were dropped whole.
    pub refused: u64,
}

impl<T> Default for Projection<T> {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            refused: 0,
        }
    }
}

/// The first row of the frame a record was read from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct RecordProvenance {
    pub time_ms: u32,
    pub packet_id: u32,
    pub channel_index: u32,
    pub actor_net_guid: u32,
    /// `None` is the actor itself; see `FieldRecord::object_net_guid`.
    pub object_net_guid: Option<u32>,
}

impl RecordProvenance {
    fn of(field: &FieldRecord) -> Self {
        Self {
            time_ms: field.time_ms,
            packet_id: field.packet_id,
            channel_index: field.channel_index,
            actor_net_guid: field.actor_net_guid,
            object_net_guid: field.object_net_guid,
        }
    }
}

/// One `FieldRecord` of a frame, by the member name after the matched prefix.
type Row<'a> = (&'a str, &'a FieldRecord);

struct Frame<'a> {
    /// Index into the prefixes the caller passed.
    prefix: usize,
    first: &'a FieldRecord,
    rows: Vec<Row<'a>>,
}

fn frames<'a>(fields: &'a [FieldRecord], group: &str, prefixes: &[&str]) -> Vec<Frame<'a>> {
    let mut out: Vec<Frame<'a>> = Vec::new();
    let mut seen: Vec<&str> = Vec::new();
    let mut closed = false;
    let mut has_children = false;
    for field in fields {
        if vrf_decode::canonical_group(&field.group_path) != group {
            continue;
        }
        let Some(name) = field.field_name.as_deref() else {
            closed = true;
            continue;
        };
        let Some((prefix, rest)) = prefixes.iter().enumerate().find_map(|(index, prefix)| {
            let rest = name.strip_prefix(prefix)?;
            // `RoundResults` must not claim `RoundResultsX`.
            (prefix.ends_with('.') || rest.is_empty() || rest.starts_with('['))
                .then_some((index, rest))
        }) else {
            closed = true;
            continue;
        };
        let continues = !closed
            && out.last().is_some_and(|frame| {
                let first = frame.first;
                frame.prefix == prefix
                    && first.packet_id == field.packet_id
                    && first.channel_index == field.channel_index
                    && first.actor_net_guid == field.actor_net_guid
                    && first.object_net_guid == field.object_net_guid
                    && !seen.contains(&rest)
            });
        if !continues {
            seen.clear();
            has_children = false;
            closed = false;
            out.push(Frame {
                prefix,
                first: field,
                rows: Vec::new(),
            });
        }
        seen.push(rest);
        if rest.is_empty() {
            if has_children {
                closed = true;
            }
        } else {
            has_children = true;
        }
        out.last_mut()
            .expect("a frame was just pushed or continued")
            .rows
            .push((rest, field));
    }
    out
}

/// A frame's rows grouped by `[index]`, container rows (no index) dropped. A
/// member cannot repeat inside one element: a repeat starts a new frame.
fn elements<'a>(frame: &Frame<'a>) -> BTreeMap<usize, Vec<Row<'a>>> {
    let mut grouped: BTreeMap<usize, Vec<Row<'a>>> = BTreeMap::new();
    for &(rest, field) in &frame.rows {
        let Some((index, member)) = split_index(rest) else {
            continue;
        };
        grouped.entry(index).or_default().push((member, field));
    }
    grouped
}

/// `"[3].Member"` into `(3, "Member")`.
fn split_index(rest: &str) -> Option<(usize, &str)> {
    let inner = rest.strip_prefix('[')?;
    let (index, member) = inner.split_once("].")?;
    // Members are compared by spelling before grouping by index. Accept
    // only the emitted spelling so [00] or [+0] cannot overwrite [0].
    if index.starts_with('+') || (index.starts_with('0') && index.len() > 1) {
        return None;
    }
    Some((index.parse().ok()?, member))
}

/// Typed reads. `FieldValue` holds at most one column, so each returns
/// `Err(())` exactly for a row whose value is not the type asked for, which
/// refuses the record; an absent member is `None` at the call site, never a
/// default.
fn int(field: &FieldRecord) -> Result<i64, ()> {
    field.value_i64().ok_or(())
}

fn float(field: &FieldRecord) -> Result<f64, ()> {
    field.value_f64().ok_or(())
}

fn boolean(field: &FieldRecord) -> Result<bool, ()> {
    field.value_bool().ok_or(())
}

fn text(field: &FieldRecord) -> Result<String, ()> {
    field.value_str().map(str::to_owned).ok_or(())
}

fn reference(field: &FieldRecord) -> Result<ActorReference, ()> {
    let net_guid = u32::try_from(int(field)?).map_err(|_| ())?;
    Ok(ActorReference { net_guid })
}

/// Which `MulticastNotifyDamage_*` RPC a [`DamageEvent`] came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum DamageKind {
    /// A hit on a located point; carries a bone and impact geometry.
    Point,
    /// Damage without a hit location.
    Base,
}

/// One entry of a damage notification's `LifeChangeEvents`.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct LifeChange {
    pub index: usize,
    pub changed_component: Option<ActorReference>,
    /// Absolute health after the change, not a subtraction.
    pub life_result: Option<f64>,
    pub delta_life: Option<f64>,
    pub alive_after_change: Option<bool>,
}

/// A `MulticastNotifyDamage_{Point,Base}` invocation as the replay sent it.
///
/// The references are wire values, not players: `damager_player_state` and
/// `kill_credit_player_state` are the replay's own claims and are not checked
/// against the kill ledger.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct DamageEvent {
    pub source: RecordProvenance,
    pub kind: DamageKind,
    pub damage_taken: Option<f64>,
    pub damage_dealt: Option<f64>,
    pub character: Option<ActorReference>,
    pub event_instigator: Option<ActorReference>,
    pub event_instigator_pawn: Option<ActorReference>,
    pub damager_player_state: Option<ActorReference>,
    pub kill_credit_player_state: Option<ActorReference>,
    pub damage_causer: Option<ActorReference>,
    pub equippable_used: Option<ActorReference>,
    pub killed_target: Option<bool>,
    pub alive_after_damage: Option<bool>,
    /// `Point` only.
    pub wall_penetration: Option<bool>,
    /// `Point` only.
    pub damaged_bone: Option<String>,
    pub life_changes: Vec<LifeChange>,
}

/// The damage notifications in `fields`, one per invocation.
#[must_use]
pub fn damage_events(fields: &[FieldRecord]) -> Projection<DamageEvent> {
    let mut out = Projection::default();
    let prefixes = [
        "MulticastNotifyDamage_Point.",
        "MulticastNotifyDamage_Base.",
    ];
    for frame in frames(fields, DAMAGE_GROUP, &prefixes) {
        let kind = if frame.prefix == 0 {
            DamageKind::Point
        } else {
            DamageKind::Base
        };
        match damage_event(&frame, kind) {
            Ok(event) => out.items.push(event),
            Err(()) => out.refused += 1,
        }
    }
    out
}

fn damage_event(frame: &Frame<'_>, kind: DamageKind) -> Result<DamageEvent, ()> {
    let mut event = DamageEvent {
        source: RecordProvenance::of(frame.first),
        kind,
        damage_taken: None,
        damage_dealt: None,
        character: None,
        event_instigator: None,
        event_instigator_pawn: None,
        damager_player_state: None,
        kill_credit_player_state: None,
        damage_causer: None,
        equippable_used: None,
        killed_target: None,
        alive_after_damage: None,
        wall_penetration: None,
        damaged_bone: None,
        life_changes: Vec::new(),
    };
    let mut changes: BTreeMap<usize, LifeChange> = BTreeMap::new();
    for &(member, field) in &frame.rows {
        match member {
            "DamageTaken" => event.damage_taken = Some(float(field)?),
            "DamageDealt" => event.damage_dealt = Some(float(field)?),
            "Character" => event.character = Some(reference(field)?),
            "EventInstigator" => event.event_instigator = Some(reference(field)?),
            "EventInstigatorPawn" => event.event_instigator_pawn = Some(reference(field)?),
            "DamagerPlayerState" => event.damager_player_state = Some(reference(field)?),
            "KillCreditPlayerState" => event.kill_credit_player_state = Some(reference(field)?),
            "DamageCauser" => event.damage_causer = Some(reference(field)?),
            "EquippableUsed" => event.equippable_used = Some(reference(field)?),
            "bDamageKilledTarget" => event.killed_target = Some(boolean(field)?),
            "bAliveAfterDamage" => event.alive_after_damage = Some(boolean(field)?),
            "bIsWallPenetration" => event.wall_penetration = Some(boolean(field)?),
            "DamagedBone" => event.damaged_bone = Some(text(field)?),
            other => {
                let Some(rest) = other.strip_prefix("LifeChangeEvents") else {
                    continue;
                };
                let Some((index, member)) = split_index(rest) else {
                    continue;
                };
                match member {
                    "ChangedComponent" => {
                        changes
                            .entry(index)
                            .or_insert_with(|| LifeChange {
                                index,
                                changed_component: None,
                                life_result: None,
                                delta_life: None,
                                alive_after_change: None,
                            })
                            .changed_component = Some(reference(field)?);
                    }
                    "LifeResult" => {
                        changes
                            .entry(index)
                            .or_insert_with(|| LifeChange {
                                index,
                                changed_component: None,
                                life_result: None,
                                delta_life: None,
                                alive_after_change: None,
                            })
                            .life_result = Some(float(field)?);
                    }
                    "DeltaLife" => {
                        changes
                            .entry(index)
                            .or_insert_with(|| LifeChange {
                                index,
                                changed_component: None,
                                life_result: None,
                                delta_life: None,
                                alive_after_change: None,
                            })
                            .delta_life = Some(float(field)?);
                    }
                    "bAliveAfterChange" => {
                        changes
                            .entry(index)
                            .or_insert_with(|| LifeChange {
                                index,
                                changed_component: None,
                                life_result: None,
                                delta_life: None,
                                alive_after_change: None,
                            })
                            .alive_after_change = Some(boolean(field)?);
                    }
                    _ => {}
                }
            }
        }
    }
    event.life_changes = changes.into_values().collect();
    Ok(event)
}

/// One `RoundResults[i].TeamResults[j]` entry.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct TeamResult {
    pub index: usize,
    pub team_name: Option<String>,
    pub team_number: Option<i64>,
    pub team_role: Option<String>,
    /// The wire's outcome code, unlabelled.
    pub team_outcome: Option<i64>,
}

/// One `RoundResults[i]` element of a `BombGameState` update.
///
/// An update may resend earlier rounds, so one round can appear many times;
/// nothing here deduplicates, orders by round number or drops a surrendered
/// round. `result` is the win reason as the game spells it, not a detonation
/// flag.
#[derive(Debug, Clone, PartialEq)]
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
}

/// The `RoundResults` elements in `fields`.
#[must_use]
pub fn round_result_events(fields: &[FieldRecord]) -> Projection<RoundResultEvent> {
    let mut out = Projection::default();
    for frame in frames(fields, BOMB_GAME_STATE, &["RoundResults"]) {
        for (index, rows) in elements(&frame) {
            match round_result(&frame, index, &rows) {
                Ok(event) => out.items.push(event),
                Err(()) => out.refused += 1,
            }
        }
    }
    out
}

fn round_result(frame: &Frame<'_>, index: usize, rows: &[Row<'_>]) -> Result<RoundResultEvent, ()> {
    let mut event = RoundResultEvent {
        source: RecordProvenance::of(first_of(rows, frame)),
        index,
        round_number: None,
        result: None,
        winning_team: None,
        winning_team_role: None,
        winning_team_mode: None,
        teams: Vec::new(),
    };
    let mut teams: BTreeMap<usize, TeamResult> = BTreeMap::new();
    for &(member, field) in rows {
        match member {
            "RoundNumber" => event.round_number = Some(int(field)?),
            "RoundResult" => event.result = Some(text(field)?),
            "WinningTeam" => event.winning_team = Some(text(field)?),
            "WinningTeamRole" => event.winning_team_role = Some(text(field)?),
            "WinningTeamMode" => event.winning_team_mode = Some(int(field)?),
            other => {
                let Some(rest) = other.strip_prefix("TeamResults") else {
                    continue;
                };
                let Some((team_index, member)) = split_index(rest) else {
                    continue;
                };
                let make = || TeamResult {
                    index: team_index,
                    team_name: None,
                    team_number: None,
                    team_role: None,
                    team_outcome: None,
                };
                match member {
                    "TeamName" => {
                        teams.entry(team_index).or_insert_with(make).team_name = Some(text(field)?)
                    }
                    "TeamNumber" => {
                        teams.entry(team_index).or_insert_with(make).team_number = Some(int(field)?)
                    }
                    "TeamRole" => {
                        teams.entry(team_index).or_insert_with(make).team_role = Some(text(field)?)
                    }
                    "TeamOutcome" => {
                        teams.entry(team_index).or_insert_with(make).team_outcome =
                            Some(int(field)?)
                    }
                    _ => {}
                }
            }
        }
    }
    event.teams = teams.into_values().collect();
    Ok(event)
}

/// The first row of an element, falling back to the frame's.
fn first_of<'a>(rows: &[Row<'a>], frame: &Frame<'a>) -> &'a FieldRecord {
    rows.first().map_or(frame.first, |&(_, field)| field)
}

/// One legacy `BombGameState.TeamEconomy[i]` element (builds before 13.02; later
/// builds replicate the loadout values on `BaseTeamState` without an array).
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct TeamEconomyEvent {
    pub source: RecordProvenance,
    pub element: usize,
    /// Often absent from a delta: only the members that changed are sent.
    pub index: Option<i64>,
    pub replication_id: Option<i64>,
    pub loadout_value: Option<i64>,
    pub average_loadout_value: Option<i64>,
}

/// The `TeamEconomy` elements in `fields`.
#[must_use]
pub fn team_economy_events(fields: &[FieldRecord]) -> Projection<TeamEconomyEvent> {
    let mut out = Projection::default();
    for frame in frames(fields, BOMB_GAME_STATE, &["TeamEconomy"]) {
        for (element, rows) in elements(&frame) {
            let mut event = TeamEconomyEvent {
                source: RecordProvenance::of(first_of(&rows, &frame)),
                element,
                index: None,
                replication_id: None,
                loadout_value: None,
                average_loadout_value: None,
            };
            let read = rows.iter().try_for_each(|&(member, field)| {
                match member {
                    "Index" => event.index = Some(int(field)?),
                    "ReplicationId" => event.replication_id = Some(int(field)?),
                    "LoadoutValue" => event.loadout_value = Some(int(field)?),
                    "AverageLoadoutValue" => event.average_loadout_value = Some(int(field)?),
                    _ => {}
                }
                Ok::<(), ()>(())
            });
            match read {
                Ok(()) => out.items.push(event),
                Err(()) => out.refused += 1,
            }
        }
    }
    out
}

/// One `PlayerMatchStatsComponent.KillData[i]` element: a kill as its victim's
/// owner recorded it. References are wire values; `victim` is not a player.
#[derive(Debug, Clone, PartialEq)]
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

/// The `KillData` elements in `fields`.
#[must_use]
pub fn kill_events(fields: &[FieldRecord]) -> Projection<KillEvent> {
    let mut out = Projection::default();
    for frame in frames(fields, KILL_DATA_GROUP, &["KillData"]) {
        for (index, rows) in elements(&frame) {
            match kill_event(&frame, index, &rows) {
                Ok(event) => out.items.push(event),
                Err(()) => out.refused += 1,
            }
        }
    }
    out
}

fn kill_event(frame: &Frame<'_>, index: usize, rows: &[Row<'_>]) -> Result<KillEvent, ()> {
    let mut event = KillEvent {
        source: RecordProvenance::of(first_of(rows, frame)),
        index,
        victim: None,
        damage_region: None,
        damage_taken: None,
        damage_type: None,
        game_time_elapsed: None,
        killing_equippable_class: None,
        round_number: None,
        round_timestamp: None,
        weapon_theme: None,
        triggered_finisher: None,
        assisting_players: Vec::new(),
    };
    let mut assists: BTreeMap<usize, ActorReference> = BTreeMap::new();
    for &(member, field) in rows {
        match member {
            "Victim" => event.victim = Some(reference(field)?),
            "DamageRegion" => event.damage_region = Some(int(field)?),
            "DamageTaken" => event.damage_taken = Some(float(field)?),
            "DamageType" => event.damage_type = Some(reference(field)?),
            "GameTimeElapsed" => event.game_time_elapsed = Some(float(field)?),
            "KillingEquippableClass" => event.killing_equippable_class = Some(reference(field)?),
            "RoundNumber" => event.round_number = Some(int(field)?),
            "RoundTimestamp" => event.round_timestamp = Some(float(field)?),
            "WeaponTheme" => event.weapon_theme = Some(text(field)?),
            "bDidKillTriggerFinisher" => event.triggered_finisher = Some(boolean(field)?),
            other => {
                let Some(rest) = other.strip_prefix("AssistingPlayers") else {
                    continue;
                };
                if let Some((position, "AssistingPlayers")) = split_index(rest) {
                    assists.insert(position, reference(field)?);
                }
            }
        }
    }
    event.assisting_players = assists.into_values().collect();
    Ok(event)
}

/// One `OwnerExclusivePlayerInfo.RoundInfos[i]` element: a player's money and
/// loadout value at the edges of a round, as the owner's own update sent them.
#[derive(Debug, Clone, PartialEq)]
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

/// The `RoundInfos` elements in `fields`.
#[must_use]
pub fn round_info_events(fields: &[FieldRecord]) -> Projection<RoundInfoEvent> {
    let mut out = Projection::default();
    for frame in frames(fields, OWNER_EXCLUSIVE_PLAYER_INFO, &["RoundInfos"]) {
        for (element, rows) in elements(&frame) {
            let mut event = RoundInfoEvent {
                source: RecordProvenance::of(first_of(&rows, &frame)),
                element,
                round_number: None,
                start_of_round_money: None,
                start_of_round_loadout_value: None,
                end_of_round_money: None,
                end_of_round_loadout_value: None,
            };
            let read = rows.iter().try_for_each(|&(member, field)| {
                match member {
                    "RoundNumber" => event.round_number = Some(int(field)?),
                    "StartOfRoundMoney" => event.start_of_round_money = Some(int(field)?),
                    "StartOfRoundLoadoutValue" => {
                        event.start_of_round_loadout_value = Some(int(field)?);
                    }
                    "EndOfRoundMoney" => event.end_of_round_money = Some(int(field)?),
                    "EndOfRoundLoadoutValue" => {
                        event.end_of_round_loadout_value = Some(int(field)?);
                    }
                    _ => {}
                }
                Ok::<(), ()>(())
            });
            match read {
                Ok(()) => out.items.push(event),
                Err(()) => out.refused += 1,
            }
        }
    }
    out
}

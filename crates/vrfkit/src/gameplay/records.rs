//! Typed projections of decoded `FieldRecord` batches: damage notifications,
//! round results, team economy, kill data and per-round economy.
//!
//! Every function is a pure pass over a slice the caller already holds
//! (`ReplayEvent::Records`' fields). [`super::MatchBuilder`] uses the round and
//! kill projections. Reader and export keep the original rows unchanged.
//!
//! # Grouping
//!
//! A projection keeps one frame per replicated invocation: the rows of its
//! canonical group and name prefix that share packet, channel, actor and
//! subobject and arrive one after another (rows of other groups between them
//! are skipped). A frame ends where any of those change, where the prefix
//! changes, where an unrelated row of the same group appears, where a member
//! repeats, or after a parent row that follows its child rows. Swiftplay's
//! canonical bomb game state group is matched as `BombGameState`. Array
//! projections cut each frame into its `Name[i]` elements; unknown nested
//! members create no element.
//!
//! A repeated member is the only sign of a second invocation in one packet:
//! rows carry no invocation ordinal. So a member the first invocation omitted
//! and the second sends before its first repeated one joins the first.
//!
//! # Refusals
//!
//! A frame or element that names a member this module reads but carries it
//! with another value type is refused whole and counted in
//! [`Projection::refused`]: a partly read record would pass as a complete one.
//! An RPC invocation the reader could not walk whole, which it follows with a
//! raw row named after the function alone (same packet, channel, actor,
//! subobject and handle), is refused too. A call that emits no parameters
//! has no earlier rows to invalidate.
//! A member the wire did not send is `None`, never zero, and a member this
//! module does not read is ignored. Nothing here resolves a reference to a
//! player, awards credit or joins an event to another: [`ActorReference`] stays
//! a bare wire value.

use std::collections::{BTreeMap, HashSet};

use vrf_export::FieldRecord;

use super::ActorReference;
use crate::groups::{BOMB_GAME_STATE, OWNER_EXCLUSIVE_PLAYER_INFO};

const DAMAGE_GROUP: &str = "/Script/ShooterGame.DamageableComponent_ClassNetCache";
pub(super) const KILL_DATA_GROUP: &str = "/Script/ShooterGame.PlayerMatchStatsComponent";

/// What a projection found: the records read and the frames or elements it
/// refused. Both count only rows that matched: rows whose names or groups no
/// longer match, or whose array the reader did not expand on this branch, give
/// no items and no refusals.
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct Projection<T> {
    pub items: Vec<T>,
    /// Frames or elements that named a member this module reads with another
    /// value type, or belonged to an RPC invocation the reader could not walk
    /// whole, and were dropped whole. Zero says nothing about unmatched rows
    /// or about whether this branch expanded the array.
    pub refused: u64,
    /// Matched top-level array parents without any indexed element rows.
    /// This includes genuinely empty changes as well as unexpanded arrays.
    /// Always zero for non-array projections and when the parent never matched.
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
    fn record(&mut self, value: Result<T, ()>) {
        match value {
            Ok(record) => self.items.push(record),
            Err(()) => self.refused += 1,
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
    pub(super) fn of(field: &FieldRecord) -> Self {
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

#[derive(Default)]
struct Frame<'a> {
    /// Index into the prefixes the caller passed.
    prefix: usize,
    rows: Vec<Row<'a>>,
    seen: Option<HashSet<&'a str>>,
    /// The sink could not walk the whole invocation, so members are missing.
    incomplete: bool,
}

// Child rows precede their exact parent in the Reader. Keep each invocation
// separate even when the next change touches different indices in one packet.
pub(super) fn parent<'a>(fields: &'a [FieldRecord], index: usize, name: &str) -> &'a [FieldRecord] {
    let parent = &fields[index];
    let count = fields[..index]
        .iter()
        .rev()
        .take_while(|field| {
            same_source(parent, field)
                && field.group_path == parent.group_path
                && field.time_ms == parent.time_ms
                && field
                    .field_name
                    .as_deref()
                    .and_then(|s| s.strip_prefix(name))
                    .is_some_and(|suffix| suffix.starts_with('['))
        })
        .count();
    &fields[index - count..=index]
}

/// Whether two rows came from one packet, channel, actor and subobject.
pub(super) fn same_source(a: &FieldRecord, b: &FieldRecord) -> bool {
    a.packet_id == b.packet_id
        && a.channel_index == b.channel_index
        && a.actor_net_guid == b.actor_net_guid
        && a.object_net_guid == b.object_net_guid
}

impl<'a> Frame<'a> {
    /// Whether `field` is the raw row the sink adds after a call it could not
    /// walk whole: this frame's RPC named alone, with no member, from the same
    /// source and handle. Array frames' prefixes do not end in `.`.
    fn followed_by_raw_call(&self, prefix: &str, field: &FieldRecord) -> bool {
        self.rows.first().is_some_and(|&(_, first)| {
            same_source(first, field)
                && first.handle == field.handle
                && prefix.strip_suffix('.') == field.field_name.as_deref()
                && crate::sink::may_follow_rpc_params(field)
        })
    }

    /// Most invocations need only a short scan of the rows we already hold.
    /// Larger frames get an index to avoid a quadratic scan of sparse updates.
    fn new_member(&mut self, name: &'a str) -> bool {
        const LINEAR: usize = 32;
        if self.rows.len() < LINEAR {
            return !self.rows.iter().any(|&(member, _)| member == name);
        }
        self.seen
            .get_or_insert_with(|| self.rows.iter().map(|&(member, _)| member).collect())
            .insert(name)
    }
}

/// Group consecutive observations, recycling one frame across the whole slice.
fn for_each_frame<'a>(
    fields: &'a [FieldRecord],
    group: &str,
    prefixes: &[&str],
    mut visit: impl FnMut(&Frame<'a>),
) {
    let mut frame = Frame::default();
    let mut closed = false;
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
            frame.incomplete |= !closed
                && prefixes
                    .get(frame.prefix)
                    .is_some_and(|prefix| frame.followed_by_raw_call(prefix, field));
            closed = true;
            continue;
        };
        let continues = !closed
            && frame.prefix == prefix
            && frame
                .rows
                .first()
                .is_some_and(|&(_, first)| same_source(first, field))
            && frame.new_member(rest);
        if !continues {
            if !frame.rows.is_empty() {
                visit(&frame);
                frame.rows.clear();
                frame.seen = None;
                frame.incomplete = false;
            }
            frame.prefix = prefix;
        }
        // A parent after children ends the invocation. A leading parent
        // leaves its frame open for children.
        closed = rest.is_empty() && !frame.rows.is_empty();
        frame.rows.push((rest, field));
    }
    if !frame.rows.is_empty() {
        visit(&frame);
    }
}

type Member<'a> = (usize, &'a str, &'a FieldRecord);

/// Project the elements of each frame in index order. A stable sort preserves
/// wire order within an element, including its first row for provenance.
fn array_events<T>(
    fields: &[FieldRecord],
    group: &str,
    name: &str,
    read: impl Fn(RecordProvenance, usize, &[Member<'_>]) -> Result<T, ()>,
) -> Projection<T> {
    let mut out = Projection::default();
    let mut members = Vec::new();
    for_each_frame(fields, group, &[name], |frame| {
        members.clear();
        members.extend(frame.rows.iter().filter_map(|&(rest, field)| {
            let (index, member) = split_index(rest)?;
            Some((index, member, field))
        }));
        if members.is_empty() && frame.rows.iter().any(|(rest, _)| rest.is_empty()) {
            out.parents_without_elements += 1;
        }
        members.sort_by_key(|row| row.0);
        for rows in members.chunk_by(|a, b| a.0 == b.0) {
            let (index, _, first) = rows[0];
            out.record(read(RecordProvenance::of(first), index, rows));
        }
    });
    out
}

/// `"[3].Member"` into `(3, "Member")`.
pub(super) fn split_index(rest: &str) -> Option<(usize, &str)> {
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
    /// Changes projected from the supplied child rows. An empty list can
    /// also mean the reader kept only a malformed array's raw parent.
    /// Consult the array walk counters before assuming completeness.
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
    for_each_frame(fields, DAMAGE_GROUP, &prefixes, |frame| {
        let kind = if frame.prefix == 0 {
            DamageKind::Point
        } else {
            DamageKind::Base
        };
        out.record(damage_event(frame, kind));
    });
    out
}

fn damage_event(frame: &Frame<'_>, kind: DamageKind) -> Result<DamageEvent, ()> {
    if frame.incomplete {
        return Err(());
    }
    let mut event = DamageEvent {
        source: RecordProvenance::of(frame.rows.first().ok_or(())?.1),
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
                // Created only by a known member: an unknown one makes no element.
                let entry = changes.entry(index);
                let change = move || {
                    entry.or_insert_with(|| LifeChange {
                        index,
                        changed_component: None,
                        life_result: None,
                        delta_life: None,
                        alive_after_change: None,
                    })
                };
                match member {
                    "ChangedComponent" => change().changed_component = Some(reference(field)?),
                    "LifeResult" => change().life_result = Some(float(field)?),
                    "DeltaLife" => change().delta_life = Some(float(field)?),
                    "bAliveAfterChange" => change().alive_after_change = Some(boolean(field)?),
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
    /// Not a wire value: the reader derives the `RoundNumber` row from the
    /// element index, so it equals [`Self::index`] on every element the reader
    /// emits.
    pub round_number: Option<i64>,
    pub result: Option<String>,
    pub winning_team: Option<String>,
    pub winning_team_role: Option<String>,
    pub winning_team_mode: Option<i64>,
    pub teams: Vec<TeamResult>,
    /// Present only through [`round_result_update`] with the RoundResults
    /// route selected and an explicit list in this update.
    pub eliminated_teams: Option<Vec<crate::wire::EliminatedTeam>>,
}

/// The `RoundResults` elements in `fields`.
#[must_use]
pub fn round_result_events(fields: &[FieldRecord]) -> Projection<RoundResultEvent> {
    array_events(fields, BOMB_GAME_STATE, "RoundResults", round_result)
}

/// Project a single RoundResults parent and its preceding children. When
/// [`crate::wire::Route::RoundResults`] is selected, verify the projection
/// against the complete wire entries and retain eliminated-team references.
/// A missing or conflicting companion refuses the whole parent. Returns
/// `None` for an out-of-bounds index or an unrelated field.
#[must_use]
pub fn round_result_update(
    records: crate::ReplayRecords<'_>,
    parent_index: usize,
) -> Option<Projection<RoundResultEvent>> {
    use crate::wire::{Route, Value};
    let field = records.fields.get(parent_index)?;
    if field.field_name.as_deref() != Some("RoundResults")
        || vrf_decode::canonical_group(&field.group_path) != BOMB_GAME_STATE
    {
        return None;
    }
    let mut rows = round_result_events(parent(records.fields, parent_index, "RoundResults"));
    if records.wire_routes.contains(Route::RoundResults) {
        let updates = records
            .wire_at(parent_index)
            .and_then(|value| match &value.value {
                Ok(Value::RoundResults(updates))
                    if value.route == Route::RoundResults
                        && value.fields == (parent_index..parent_index + 1) =>
                {
                    Some(updates)
                }
                _ => None,
            });
        if let Some(updates) = updates.filter(|updates| {
            rows.refused == 0
                && updates.len() == rows.items.len()
                && rows
                    .items
                    .iter()
                    .zip(*updates)
                    .all(|(row, u)| row.agrees(&u.result))
        }) {
            for (row, update) in rows.items.iter_mut().zip(updates) {
                row.eliminated_teams.clone_from(&update.eliminated_teams);
            }
        } else {
            rows.items.clear();
            rows.refused = 1;
        }
    }
    Some(rows)
}

impl RoundResultEvent {
    fn agrees(&self, rr: &vrf_decode::structs::RoundResult) -> bool {
        self.index == rr.round_number as usize
            && self.round_number == Some(rr.round_number.into())
            && self.winning_team == rr.winning_team
            && self.winning_team_mode == rr.winning_team_mode.map(i64::from)
            && self.winning_team_role.as_deref() == rr.winning_team_role.map(|r| r.as_str())
            && self.result.as_deref() == rr.round_result.map(|r| r.as_str())
            && self.teams.len() == rr.team_results.as_ref().map_or(0, Vec::len)
            && self
                .teams
                .iter()
                .zip(rr.team_results.iter().flatten())
                .all(|(a, b)| {
                    a.index == b.index as usize
                        && a.team_name == b.team_name
                        && a.team_number == b.team_number.map(i64::from)
                        && a.team_role.as_deref() == b.team_role.map(|r| r.as_str())
                        && a.team_outcome == b.team_outcome.map(i64::from)
                })
    }
}

fn round_result(
    source: RecordProvenance,
    index: usize,
    rows: &[Member<'_>],
) -> Result<RoundResultEvent, ()> {
    let mut event = RoundResultEvent {
        source,
        index,
        round_number: None,
        result: None,
        winning_team: None,
        winning_team_role: None,
        winning_team_mode: None,
        teams: Vec::new(),
        eliminated_teams: None,
    };
    let mut teams: BTreeMap<usize, TeamResult> = BTreeMap::new();
    for &(_, member, field) in rows {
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
                let entry = teams.entry(team_index);
                let team = move || {
                    entry.or_insert_with(|| TeamResult {
                        index: team_index,
                        team_name: None,
                        team_number: None,
                        team_role: None,
                        team_outcome: None,
                    })
                };
                match member {
                    "TeamName" => team().team_name = Some(text(field)?),
                    "TeamNumber" => team().team_number = Some(int(field)?),
                    "TeamRole" => team().team_role = Some(text(field)?),
                    "TeamOutcome" => team().team_outcome = Some(int(field)?),
                    _ => {}
                }
            }
        }
    }
    event.teams = teams.into_values().collect();
    Ok(event)
}

/// One legacy `BombGameState.TeamEconomy[i]` element (builds before 13.02; later
/// builds replicate the loadout values on `BaseTeamState` without an array).
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct TeamEconomyEvent {
    pub source: RecordProvenance,
    pub element: usize,
    /// Not a wire value: the reader derives the `Index` row from the element
    /// index, so it equals [`Self::element`] on every element the reader emits.
    /// The other members are often absent from a delta: only what changed is
    /// sent.
    pub index: Option<i64>,
    /// The Team component reference, under the historical Parquet name.
    pub replication_id: Option<i64>,
    pub loadout_value: Option<i64>,
    pub average_loadout_value: Option<i64>,
}

impl TeamEconomyEvent {
    /// A nonzero dynamic reference. Sparse updates can omit the pointer.
    #[must_use]
    pub fn team_component_net_guid(&self) -> Option<u32> {
        u32::try_from(self.replication_id?)
            .ok()
            .filter(|id| *id != 0 && id & 1 == 0)
    }

    /// Resolve the transmitted reference in this batch's registry.
    #[must_use]
    pub fn team(&self, schema: crate::PacketSchema<'_>) -> Option<super::Team> {
        super::Team::from_component(
            schema,
            self.source.actor_net_guid,
            self.team_component_net_guid()?,
        )
    }
}

/// The `TeamEconomy` elements in `fields`.
#[must_use]
pub fn team_economy_events(fields: &[FieldRecord]) -> Projection<TeamEconomyEvent> {
    array_events(
        fields,
        BOMB_GAME_STATE,
        "TeamEconomy",
        |source, element, rows| {
            let mut event = TeamEconomyEvent {
                source,
                element,
                index: None,
                replication_id: None,
                loadout_value: None,
                average_loadout_value: None,
            };

            for &(_, member, field) in rows {
                match member {
                    "Index" => event.index = Some(int(field)?),
                    "ReplicationId" => event.replication_id = Some(int(field)?),
                    "LoadoutValue" => event.loadout_value = Some(int(field)?),
                    "AverageLoadoutValue" => event.average_loadout_value = Some(int(field)?),
                    _ => {}
                }
            }
            Ok(event)
        },
    )
}

/// One update of a `PlayerMatchStatsComponent.KillData[i]` element. The
/// component is the killer's: `source.actor_net_guid` is the killer's
/// PlayerState and `victim` the victim's. (`CharacterDeath` names pawns.)
///
/// Updates are not kills: a later packet can resend an element with only
/// `triggered_finisher`, so count those that carry a `victim`, or key them by
/// `(source.object_net_guid, index)`.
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
    /// An empty list can also mean the reader kept only the raw parent of an
    /// assist array it could not walk. Consult the array walk counters before
    /// assuming completeness.
    pub assisting_players: Vec<ActorReference>,
}

/// The `KillData` elements in `fields`. Empty on 12.10, 12.11 and 13.00,
/// where the reader has no `KillData` route. Check branch coverage even if
/// both counters are zero: those captures may lack named parent rows too.
#[must_use]
pub fn kill_events(fields: &[FieldRecord]) -> Projection<KillEvent> {
    array_events(fields, KILL_DATA_GROUP, "KillData", kill_event)
}

fn kill_event(
    source: RecordProvenance,
    index: usize,
    rows: &[Member<'_>],
) -> Result<KillEvent, ()> {
    let mut event = KillEvent {
        source,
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
    for &(_, member, field) in rows {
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
/// The two start values were populated on 11.06-12.03. From 12.04 through
/// 13.11 every observed row sent zero. This projection preserves that wire
/// value as `Some(0)`. It cannot establish the starting balance on those builds.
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
    array_events(
        fields,
        OWNER_EXCLUSIVE_PLAYER_INFO,
        "RoundInfos",
        |source, element, rows| {
            let mut event = RoundInfoEvent {
                source,
                element,
                round_number: None,
                start_of_round_money: None,
                start_of_round_loadout_value: None,
                end_of_round_money: None,
                end_of_round_loadout_value: None,
            };

            for &(_, member, field) in rows {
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
            }
            Ok(event)
        },
    )
}

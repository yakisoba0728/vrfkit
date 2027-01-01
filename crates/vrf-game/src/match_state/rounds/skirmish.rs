#![forbid(unsafe_code)]

use crate::{Projection, RecordProvenance, RoundPhase, RoundResultEvent, Team, TeamResult, groups};
use vrf_data::{BuildId, Scope};
use vrf_decode::{Route, structs::RoundResultLayout};
use vrf_engine::ReplayRecords;
use vrf_records::FieldRecord;

// Skirmish inherits the expanded team array but is not a receiver in the
// Bomb wire route. Verify its live declarations before decoding the parent.
pub(super) fn results(
    rows: ReplayRecords<'_>,
    index: usize,
    branch: &str,
) -> Option<Projection<RoundResultEvent>> {
    let row = &rows.fields[index];
    let build = BuildId::for_branch(branch)?;
    let layout = RoundResultLayout::from(build);
    if build.version() != "13.11"
        || row.handle != layout.parent()
        || !row.value.is_none()
        || crate::records::parent(rows.fields, index, "RoundResults").len() != 1
    {
        return None;
    }
    if rows.wire_routes.contains(Route::RoundResults) {
        // Only the missing receiver declaration is expected. A refused
        // payload or a competing expansion must never be reinterpreted.
        let obs = rows.wire_at(index)?;
        if obs.route != Route::RoundResults
            || obs.fields != (index..index + 1)
            || !matches!(obs.value, Err(vrf_decode::Error::Declaration))
        {
            return None;
        }
    }
    let profile = Route::RoundResults.admission(build, Scope::Main);
    let declared = |requirements: &[vrf_data::routes::Requirement]| {
        requirements
            .iter()
            .filter(|r| r.group.matches(groups::STATE))
            .all(|r| rows.schema.field(groups::SKIRMISH_STATE, r.handle) == Some((r.name, r.crc)))
    };
    if !profile.enabled || !declared(profile.required) {
        return None;
    }
    let writes = layout
        .decode(row.raw_bits.as_deref()?, row.bit_count)
        .ok()?;
    let mut edits = Projection::default();
    for write in writes {
        let result = write.result;
        if let Some(removed) = &write.eliminated_teams {
            let winner = Team::from_label(result.winning_team.as_deref()?)?;
            if !declared(profile.watch)
                || removed.len() != 1
                || Team::from_component(
                    rows.schema,
                    row.actor_net_guid,
                    removed[0].component_net_guid,
                ) != Some(winner.other())
            {
                return None;
            }
        }
        edits.items.push(RoundResultEvent {
            source: RecordProvenance::of(row),
            index: result.round_number as usize,
            round_number: Some(result.round_number.into()),
            result: result.round_result.map(|r| r.as_str().into()),
            winning_team: result.winning_team,
            winning_team_role: result.winning_team_role.map(|r| r.as_str().into()),
            winning_team_mode: result.winning_team_mode.map(i64::from),
            teams: result
                .team_results?
                .into_iter()
                .map(|side| TeamResult {
                    index: side.index as usize,
                    team_name: side.team_name,
                    team_number: side.team_number.map(i64::from),
                    team_role: side.team_role.map(|r| r.as_str().into()),
                    team_outcome: side.team_outcome.map(i64::from),
                })
                .collect(),
            eliminated_teams: write.eliminated_teams,
        });
    }
    Some(edits)
}

pub(super) fn phase(row: &FieldRecord) -> Result<RoundPhase, crate::GameplayError> {
    use crate::GameplayError;
    if row.handle != 22 || row.compatible_checksum != Some(3_954_716_686) {
        return Err(GameplayError::PhaseIdentity);
    }
    let code = row
        .value_i64()
        .and_then(|n| u8::try_from(n).ok())
        .ok_or(GameplayError::PhaseValue)?;
    if row.bit_count != 8 || row.raw_bits.as_deref() != Some(&[code][..]) {
        return Err(GameplayError::PhaseRawValue);
    }
    Ok(RoundPhase::from_wire(code))
}

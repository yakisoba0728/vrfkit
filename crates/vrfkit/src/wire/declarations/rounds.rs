//! Exact Bomb and Swiftplay game-state declarations and component ownership.

use super::{
    Error, FieldRecord, NetFieldExportGroup, NetGuidCache, Signature, Value, declares, require,
};
use crate::groups::BOMB_GAME_STATE;
use vrf_decode::structs::RoundResultLayout;

const WINNER: &[Signature] = &[
    ("WinningTeam", 1_483_079_871),
    ("WinningTeamRole", 1_956_960_439),
];
const TEAMS: &[Signature] = &[
    ("TeamResults", 2_407_415_955),
    ("TeamName", 1_611_505_282),
    ("TeamNumber", 2_649_477_442),
    ("TeamRole", 2_303_278_884),
    ("TeamOutcome", 188_413_519),
];
const ELIMINATED: &[Signature] = &[
    ("EliminatedTeams", 2_026_293_610),
    ("EliminatedTeams", 2_200_299_280),
];

pub(super) fn decode(
    layout: RoundResultLayout,
    cache: &NetGuidCache,
    group: &NetFieldExportGroup,
    row: &FieldRecord,
    raw: &[u8],
) -> Result<Value, Error> {
    let h = layout.parent();
    let result = h + if layout.expanded() { 10 } else { 3 };
    require(
        vrf_decode::canonical_group(&row.group_path) == BOMB_GAME_STATE
            && row.object_net_guid.is_none()
            && row.actor_net_guid != 0
            && row.value.is_none()
            && declares(group, h + 1 + u32::from(layout.expanded()), WINNER)
            && declares(group, result, &[("RoundResult", 933_158_172)])
            && (!layout.expanded()
                || (declares(group, h + 1, &[("WinningTeamMode", 3_386_225_255)])
                    && declares(group, h + 4, TEAMS))),
    )?;
    let rows = layout.decode(raw, row.bit_count)?;
    if rows.iter().any(|row| row.eliminated_teams.is_some()) {
        require(declares(group, result + 1, ELIMINATED))?;
    }
    for update in &rows {
        let Some(teams) = &update.eliminated_teams else {
            continue;
        };
        let mut first = None;
        for team in teams {
            let id = team.component_net_guid;
            let name = cache.get_path_by_guid(id);
            require(
                matches!(name, Some("BlueTeam" | "RedTeam"))
                    && name != first
                    && cache.get_outer_guid(id).map(|outer| outer.0) == Some(row.actor_net_guid),
            )?;
            first = name;
        }
    }
    Ok(Value::RoundResults(rows))
}

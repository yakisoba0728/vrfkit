//! Independently specified 13.11 declarations and values shared by recipes.
use crate::wire::*;
use vrf_testkit::BitWrite;
pub const GAME: &str = "/Game/GameModes/Bomb/BombGameState.BombGameState_C";
pub const STATE: &str = "/Game/GameModes/Bomb/BombPlayerState.BombPlayerState_C";
pub const SWIFT: &str = "/Game/GameModes/_Development/Swiftplay_EndOfRoundCredits/Swiftplay_EoRCredits_GameState.Swiftplay_EoRCredits_GameState_C";
pub const SWIFT_STATE: &str = "/Game/GameModes/_Development/Swiftplay_EndOfRoundCredits/Swiftplay_EoRCredits_PlayerState.Swiftplay_EoRCredits_PlayerState_C";
pub const GUIDE: &str = "/Game/Characters/Guide/Guide_PC.Guide_PC_C";
pub const HERO: &str = "/Game/Characters/Grenadier/Grenadier_PC.Grenadier_PC_C";
pub const REPORT: &str =
    "/Game/GameModes/Bomb/Bomb_CombatReportComponent.Bomb_CombatReportComponent_C";
pub const INFO: &str = "/Script/ShooterGame.OwnerExclusivePlayerInfo";
pub const CONTROLLER_SLOTS: u32 = 23;
pub const CONTROLLER: &str = "/Game/Characters/_Core/BaseReplayController.BaseReplayController_C";
const MOVEMENT: &str = "ReplaysClientReceiveRemoteCharacterUpdatesSingleArrayNoAutonomous";
const BASE: &str = "/Script/ShooterGame.BaseTeamState";
const TEAM: &str = "/Script/ShooterGame.BombTeamComponent";
pub const GAME_SLOTS: u32 = 40;
pub fn state(p: u32) -> u32 {
    20 + p * 2
}
pub fn body(p: u32) -> u32 {
    40 + p * 2
}
pub fn subject(p: u32) -> String {
    format!(
        "{:08x}-{}-{}-{}-{:012x}",
        0xfeed0000u32 + p,
        "a".repeat(4),
        "b".repeat(4),
        "c".repeat(4),
        p + 1
    )
}
fn declarations(s: &mut Schema, game: &str, player: &str) {
    s.group(
        player,
        210,
        &[
            (23, "Subject", 739601100),
            (26, "AssignedTeamState", 2746033454),
            (198, "SpawnedCharacter", 1413303948),
        ],
    );
    s.group(HERO, 200, &[(14, "PlayerState", 3964024390)]);
    s.group(TEAM, 3, &[(2, "241", 965928656)]);
    s.group(
        BASE,
        26,
        &[
            (14, "TeamPlayerStates", 980191012),
            (15, "TeamPlayerStates", 3871860030),
            (17, "TeamComponent", 2617938597),
            (18, "InitialRole", 17080206),
            (19, "TeamRole", 3396208747),
            (20, "Wins", 1645329855),
            (21, "Points", 438473869),
        ],
    );
    s.group(
        REPORT,
        32,
        &[
            (2, "Rounds", 3363157907),
            (4, "Reports", 385022507),
            (10, "Interactions", 1722537436),
            (11, "ParticipantSubject", 1665285997),
            (12, "ParticipantTeamName", 857091899),
        ],
    );
    s.group(
        game,
        128,
        &[
            (112, "RoundParticipantsInfos", 200612341),
            (113, "RoundNumber", 2135048269),
            (114, "PenalizedPlayers", 2079537864),
            (115, "PenalizedPlayers", 955739231),
            (50, "WinningTeam", 2491438094),
            (51, "WinningTeamPoints", 4138790570),
            (52, "CompletionState", 1086860633),
            (53, "TeamStates", 929598027),
            (54, "TeamStates", 3930476181),
            (81, "RoundResults", 1690573007),
            (82, "WinningTeamMode", 3386225255),
            (83, "WinningTeam", 1483079871),
            (84, "WinningTeamRole", 1956960439),
            (85, "TeamResults", 2407415955),
            (86, "TeamName", 1611505282),
            (87, "TeamNumber", 2649477442),
            (88, "TeamRole", 2303278884),
            (89, "TeamOutcome", 188413519),
            (91, "RoundResult", 933158172),
        ],
    );
    s.cache(
        game,
        GAME_SLOTS,
        &[
            (0, "ClientBuyPhaseEnd", 0),
            (1, "ClientRoundStart", 0),
            (2, "Multicast Side Switch Event", 0),
            (13, "ClientResetRound", 0),
            (19, "MulticastReceivePlayerResurrectEvent", 677580070),
            (25, "MulticastSetPhase", 1520891497),
            (33, "MulticastResetForRespawn", 3355081948),
        ],
    );
    s.group(
        "/Script/ShooterGame.ShooterGameState:MulticastSetPhase",
        1,
        &[(0, "NewPhase", 3954716686)],
    );
    s.group(
        "/Script/ShooterGame.AresGameStateBase:MulticastResetForRespawn",
        4,
        &[
            (0, "ShooterCharacter", 3160740819),
            (1, "249", 1874998526),
            (2, "Translation", 131504838),
            (3, "Scale3D", 3357891630),
        ],
    );
    s.group(
        "/Script/ShooterGame.ShooterGameState:MulticastReceivePlayerResurrectEvent",
        4,
        &[
            (0, "ResurrectorPlayer", 2881757195),
            (1, "ResurrectedPlayer", 2839967083),
            (2, "KillNumberInRoundForResurrector", 3208007951),
            (3, "KillNumberInRoundForResurrected", 2047129552),
        ],
    );
    s.cache(CONTROLLER, CONTROLLER_SLOTS, &[(0, MOVEMENT, 1292596038)]);
    s.group(
        &format!("/Script/ShooterGame.ReplayPlayerController:{MOVEMENT}"),
        6,
        &[
            (1, "RemoteCharacterUpdates", 3517287995),
            (2, "ShooterCharacterNetGuidValue", 1346155746),
            (3, "ComponentDataStream", 639077222),
        ],
    );
}
fn refs(h: u32, ids: impl Iterator<Item = u32>) -> Bits {
    let entries: Vec<_> = ids
        .enumerate()
        .map(|(i, id)| (i as u32, vec![(h, guid(id))]))
        .collect();
    array(entries.len() as u32, entries)
}
pub fn roster(s: &mut Stream, t: u32, count: u32, active: u32, swift: bool, lead: &'static str) {
    let (game, player) = if swift {
        (SWIFT, SWIFT_STATE)
    } else {
        (GAME, STATE)
    };
    declarations(&mut s.schema, game, player);
    if lead != HERO {
        s.schema.group(
            lead,
            200,
            &[(11, "Owner", 1022089157), (14, "PlayerState", 3964024390)],
        );
    }
    s.open(t, 2, game);
    s.open(t, 4, CONTROLLER);
    s.open(t, 8, INFO);
    s.open(t, 10, BASE);
    s.open(t, 12, BASE);
    s.schema.path(300, 2, "RedTeam");
    s.schema.path(302, 2, "BlueTeam");
    s.schema.path(304, 8, "CombatReport");
    for p in 0..count {
        s.open(t, state(p), player);
        if p < active {
            s.open(t, body(p), if p == 0 { lead } else { HERO });
        }
    }
    let mut interactions = vec![];
    for p in 0..count {
        let team = u32::from(p >= count.div_ceil(2));
        let token = Bits::new().fstring(&subject(p)).clone();
        let mut fields = vec![(23, token.clone()), (26, guid(10 + team * 2))];
        if p < active {
            fields.push((198, guid(body(p))));
        }
        s.props(t, state(p), fields);
        if p < active {
            s.props(t, body(p), vec![(14, guid(state(p)))]);
        }
        let component = 320 + p * 2;
        s.schema.path(component, state(p), "BombTeam");
        s.component(t, state(p), (component, TEAM), vec![(2, uint(team, 8))]);
        interactions.push((
            p,
            vec![
                (11, token),
                (12, name(if team == 0 { "Red" } else { "Blue" })),
            ],
        ));
    }
    for i in 0..2 {
        let states = (0..count)
            .filter(|&p| u32::from(p >= count.div_ceil(2)) == i)
            .map(state);
        s.props(
            t,
            10 + i * 2,
            vec![
                (14, refs(15, states)),
                (17, guid(300 + i * 2)),
                (18, uint(i + 1, 3)),
                (19, uint(i + 1, 3)),
            ],
        );
    }
    s.props(t, 2, vec![(53, refs(54, [10, 12].into_iter()))]);
    let reports = array(1, vec![(0, vec![(10, array(count, interactions))])]);
    s.component(
        t,
        8,
        (304, REPORT),
        vec![(2, array(1, vec![(0, vec![(4, reports)])]))],
    );
}
pub fn phase(s: &mut Stream, t: u32, code: u32, index: u32) {
    let mut calls = vec![(25, layout(vec![(0, uint(code, 8))]))];
    let named = match code {
        2 => Some(13),
        3 => Some(1),
        4 => Some(0),
        5 => None,
        6 => Some(2),
        _ => unreachable!(),
    };
    if let Some(h) = named {
        calls.push((h, vec![]));
    }
    s.calls(t, 2, None, GAME_SLOTS, calls, false);
    if code == 3 {
        s.props(
            t,
            2,
            vec![(
                112,
                array(index + 1, vec![(index, vec![(113, uint(index, 32))])]),
            )],
        );
        s.event(t, "roundStarted", 2, &[index], "RoundStart");
    }
    if code == 6 {
        s.event(t, "switchTeams", 3, &[index], "SwitchTeams");
    }
}
pub fn switch(s: &mut Stream, t: u32, index: u32, red_attacks: bool) {
    phase(s, t, 6, index);
    for (id, attack) in [(10, red_attacks), (12, !red_attacks)] {
        s.props(t, id, vec![(19, uint(if attack { 1 } else { 2 }, 3))]);
    }
}
pub fn result(s: &mut Stream, t: u32, index: u32, red_attacks: bool, red_wins: bool, code: u32) {
    let mut teams = vec![];
    for (i, label) in [(0, "Blue"), (1, "Red")] {
        let red = i == 1;
        teams.push((
            i,
            vec![
                (86, name(label)),
                (87, uint(i + 1, 32)),
                (88, uint(if red_attacks == red { 1 } else { 2 }, 3)),
                (89, uint(if red_wins == red { 1 } else { 2 }, 3)),
            ],
        ));
    }
    let fields = vec![
        (82, uint(1, 3)),
        (83, name(if red_wins { "Red" } else { "Blue" })),
        (84, uint(if red_attacks == red_wins { 1 } else { 2 }, 3)),
        (85, array(2, teams)),
        (91, uint(code, 4)),
    ];
    s.props(t, 2, vec![(81, array(index + 1, vec![(index, fields)]))]);
}
pub fn reset(s: &mut Stream, t: u32, id: u32, x: f64) {
    let args = layout(vec![
        (0, guid(id)),
        (1, vector([0.; 3])),
        (2, vector([x, 100., 0.])),
        (3, vector([1.; 3])),
    ]);
    s.calls(t, 2, None, GAME_SLOTS, vec![(33, args)], false);
}
pub fn revive(s: &mut Stream, t: u32, caster: u32, target: u32) {
    s.calls(
        t,
        2,
        None,
        GAME_SLOTS,
        vec![(19, layout(vec![(0, guid(caster)), (1, guid(target))]))],
        false,
    );
}
pub fn movement(id: u32, stamp: u32, [x, y, z]: [f32; 3], yaw: u16) -> Bits {
    let mut data = Bits::new();
    data.u8(0x52)
        .bits(1, 3)
        .bit(true)
        .u8(2)
        .u8(3)
        .u8(0)
        .u16(32768)
        .u16(32768)
        .u16(32768)
        .int_packed(stamp)
        .serialized_int(0, 128)
        .f32(x)
        .f32(y)
        .f32(z)
        .bit(false)
        .bit(false)
        .u16(0)
        .u16(yaw)
        .bit(true)
        .serialized_int(0, 128)
        .f32(0.)
        .f32(0.)
        .f32(0.)
        .bit(false)
        .bits(0, 3);
    let end = (data.len() + 24).try_into().unwrap();
    data.u16(end).u8(0xa3).u8(0xa4);
    let unused = (8 - data.len() % 8) % 8;
    data.repeat(false, unused);
    let mut component = Bits::new();
    component
        .i32((data.len() / 8).try_into().unwrap())
        .extend(data);
    component.u8(unused as u8);
    layout(vec![(
        1,
        array(1, vec![(0, vec![(2, uint(id, 32)), (3, component)])]),
    )])
}
pub fn pose(s: &mut Stream, t: u32, id: u32, x: f32, z: f32, split: bool) {
    s.calls(
        t,
        4,
        None,
        CONTROLLER_SLOTS,
        vec![(0, movement(id, t, [x, 100., z], 16384))],
        split,
    );
}

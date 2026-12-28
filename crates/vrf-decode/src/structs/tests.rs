//! Pinned fixtures with expected values from an independent parser.

use super::*;
use crate::test_bits::{array, field, hex};
use StructBlobError as E;
use vrf_bitio::BitReader;
use vrf_testkit::{BitWrite, BitWriter};

fn legacy_results(parent: usize) -> Vec<Option<&'static str>> {
    let mut d = vec![None; parent + 6];
    // The match scalar shares the name of a per-round field.
    d[50] = Some("WinningTeam");
    d[parent..].copy_from_slice(
        &[
            "RoundResults",
            "WinningTeam",
            "WinningTeamRole",
            "RoundResult",
            "EliminatedTeams",
            "EliminatedTeams",
        ]
        .map(Some),
    );
    d
}

fn bomb_game_state_1301() -> Vec<Option<&'static str>> {
    legacy_results(92)
}

fn bomb_game_state_1302() -> Vec<Option<&'static str>> {
    let mut d = legacy_results(80);
    d[52..=53].fill(Some("TeamStates"));
    d
}

/// `BombGameState_C` on build 13.09: `WinningTeamMode` and the nested
/// `TeamResults` (86..=89 its members) join the RoundResults members.
fn bomb_game_state_1309() -> Vec<Option<&'static str>> {
    let mut d = vec![None; 94];
    d[81] = Some("RoundResults");
    d[82] = Some("WinningTeamMode");
    d[83] = Some("WinningTeam");
    d[84] = Some("WinningTeamRole");
    d[85] = Some("TeamResults");
    d[86] = Some("TeamName");
    d[87] = Some("TeamNumber");
    d[88] = Some("TeamRole");
    d[89] = Some("TeamOutcome");
    d[91] = Some("RoundResult");
    d[92] = Some("EliminatedTeams");
    d[93] = Some("EliminatedTeams");
    d
}

/// `BombGameState_C` from 12.06 to 13.01: TeamEconomy members at 56..=58.
fn bomb_game_state_economy() -> Vec<Option<&'static str>> {
    let mut d = vec![None; 59];
    d[56] = Some("241");
    d[57] = Some("LoadoutValue");
    d[58] = Some("AverageLoadoutValue");
    d
}

/// `OwnerExclusivePlayerInfo`, identical on both builds measured.
fn owner_exclusive_player_info() -> Vec<Option<&'static str>> {
    let mut d = vec![None; 45];
    d[39] = Some("RoundInfos");
    d[40] = Some("RoundNumber");
    d[41] = Some("StartOfRoundMoney");
    d[42] = Some("StartOfRoundLoadoutValue");
    d[43] = Some("EndOfRoundMoney");
    d[44] = Some("EndOfRoundLoadoutValue");
    d
}

/// Round zero with the respective 13.01 and 13.02 member declarations.
const ROUND_RESULTS_1301: &str =
    "0202bcc208000000a4cac800000000007c0d028c00c2800202c420250400000000";
const ROUND_RESULTS_1302: &str =
    "0202a4d20a00000084d8eaca00000000004c0d848a00aa800202ac20f50200000000";

#[test]
fn round_results_rows_decode_to_the_pinned_values() {
    use AresRoundOutcome::{Defuse, Elimination, TimeExpired};
    use AresTeamRole::{Attacker, Defender};
    let (d1301, d1302) = (bomb_game_state_1301(), bomb_game_state_1302());
    let row4 = "0a0abcd20a00000084d8eaca00000000007c0d048c300000";
    let row6 = "0e0ebcd20a00000084d8eaca00000000007c0d048c100000";
    for (digits, declared, (round_number, team, role, outcome)) in [
        (
            ROUND_RESULTS_1301,
            &d1301,
            (0, "Red", Attacker, Elimination),
        ),
        (row4, &d1301, (4, "Blue", Defender, TimeExpired)),
        (row6, &d1301, (6, "Blue", Defender, Defuse)),
        (
            ROUND_RESULTS_1302,
            &d1302,
            (0, "Blue", Defender, Elimination),
        ),
    ] {
        let data = hex(digits);
        let results = decode_round_results(&mut BitReader::new(&data), declared).unwrap();
        let want = RoundResult {
            round_number,
            winning_team: Some(team.to_owned()),
            winning_team_role: Some(role),
            round_result: Some(outcome),
            winning_team_mode: None,
            team_results: None,
        };
        assert_eq!(results, [want], "{digits}");
    }
}

/// Round 0 of a recorded 13.09 RoundResults update: 761 bits, every member
/// present, TeamResults holding Blue and Red.
#[test]
fn round_results_1309_decodes_nested_team_results_and_rejects_renamed_member() {
    let data = hex(
        "0202a60641955600000020c456570600000000a06a20d646030201576905000000426c7565         0000000000b04001000000b206a235080081ab3002000000a9323200000000005820010000         005983d01a080000170174e104047821200100000000",
    );
    let mut reader = BitReader::with_bit_len(&data, 761).unwrap();
    let results = decode_round_results(&mut reader, &bomb_game_state_1309()).unwrap();
    let want = RoundResult {
        round_number: 0,
        winning_team: Some("Blue".to_owned()),
        winning_team_role: Some(AresTeamRole::Defender),
        round_result: Some(AresRoundOutcome::Elimination),
        winning_team_mode: Some(1),
        team_results: Some(vec![
            TeamRoundResult {
                index: 0,
                team_name: Some("Blue".to_owned()),
                team_number: Some(1),
                team_role: Some(AresTeamRole::Defender),
                team_outcome: Some(1),
            },
            TeamRoundResult {
                index: 1,
                team_name: Some("Red".to_owned()),
                team_number: Some(2),
                team_role: Some(AresTeamRole::Attacker),
                team_outcome: Some(2),
            },
        ]),
    };
    assert_eq!(results, [want]);
    assert_eq!(reader.bits_remaining(), 0);

    let mut renamed = bomb_game_state_1309();
    renamed[88] = Some("UnexpectedTeamRole");
    let mut reader = BitReader::with_bit_len(&data, 761).unwrap();
    assert_eq!(
        decode_round_results(&mut reader, &renamed),
        Err(E::UnsupportedMember {
            name: "UnexpectedTeamRole".into(),
            handle: 88,
            context: "TeamResults",
        })
    );
}

#[test]
fn round_results_under_another_declaration_name_the_undeclared_handle() {
    for (digits, declared, handle) in [
        (ROUND_RESULTS_1302, bomb_game_state_1301(), 81),
        (ROUND_RESULTS_1301, bomb_game_state_1302(), 93),
        (ROUND_RESULTS_1301, Vec::new(), 93),
    ] {
        let data = hex(digits);
        assert_eq!(
            decode_round_results(&mut BitReader::new(&data), &declared),
            Err(E::UndeclaredHandle {
                handle,
                context: "RoundResults"
            })
        );
    }
}

#[test]
fn round_results_unknown_member_name_is_reported_by_name() {
    let data = hex(ROUND_RESULTS_1301);
    let mut declared = bomb_game_state_1301();
    declared[93] = Some("WinningTeamV2");
    assert_eq!(
        decode_round_results(&mut BitReader::new(&data), &declared),
        Err(E::UnsupportedMember {
            name: "WinningTeamV2".into(),
            handle: 93,
            context: "RoundResults"
        })
    );
}

#[test]
fn a_zero_bit_blob_is_an_error_for_every_decoder() {
    let eof = E::BitIo(vrf_bitio::BitError::Eof {
        position: 0,
        length: 0,
        requested: 8,
    });
    assert_eq!(
        decode_round_results(&mut BitReader::new(&[]), &bomb_game_state_1301()).unwrap_err(),
        eof
    );
    assert_eq!(
        decode_round_infos(&mut BitReader::new(&[]), &owner_exclusive_player_info()).unwrap_err(),
        eof
    );
    assert_eq!(
        decode_team_economy_declared(&mut BitReader::new(&[]), &bomb_game_state_economy())
            .unwrap_err(),
        eof
    );
}

#[test]
fn team_economy_rows_decode_to_the_pinned_values() {
    let spawn = "0402722021047440000000007640000000000004722025047440000000007640000000000000";
    let start = "04027440fe100000764066030000000474403610000076403e0300000000";
    let midgame = "04027440d052000076409010000000047440502d00007640100900000000";
    for (digits, elements) in [
        (spawn, [(Some(272), 0, 0), (Some(274), 0, 0)]),
        (start, [(None, 4350, 870), (None, 4150, 830)]),
        (midgame, [(None, 21200, 4240), (None, 11600, 2320)]),
    ] {
        let want: Vec<TeamEconomyUpdate> = (0..)
            .zip(elements)
            .map(
                |(index, (replication_id, loadout, average))| TeamEconomyUpdate {
                    index,
                    replication_id,
                    loadout_value: Some(loadout),
                    average_loadout_value: Some(average),
                },
            )
            .collect();
        let data = hex(digits);
        assert_eq!(
            decode_team_economy_declared(&mut BitReader::new(&data), &bomb_game_state_economy())
                .unwrap(),
            want,
            "{digits}"
        );
    }
}

const ROUND_INFOS: [(&str, i32, i32); 3] = [
    (
        "020252400000000054400000000056400000000058406c0700005a40000000000000",
        1900,
        0,
    ),
    (
        "02025240000000005440000000005640000000005840d00700005a40c80000000000",
        2000,
        200,
    ),
    (
        "02025240000000005440000000005640000000005840340800005a40580200000000",
        2100,
        600,
    ),
];

#[test]
fn round_infos_rows_decode_to_the_pinned_values() {
    for (digits, end_money, end_loadout) in ROUND_INFOS {
        let want = PlayerRoundInfo {
            index: 0,
            round_number: Some(0),
            start_of_round_money: Some(0),
            start_of_round_loadout_value: Some(0),
            end_of_round_money: Some(end_money),
            end_of_round_loadout_value: Some(end_loadout),
        };
        let data = hex(digits);
        let results =
            decode_round_infos(&mut BitReader::new(&data), &owner_exclusive_player_info());
        assert_eq!(results.unwrap(), [want], "{digits}");
    }
}

fn check<T>(bits: &BitWriter, remaining: u64, read: impl FnOnce(&mut BitReader<'_>) -> T) -> T {
    let (raw, len) = bits.finish();
    let mut reader = BitReader::with_bit_len(&raw, len.into()).unwrap();
    let result = read(&mut reader);
    assert_eq!(reader.bits_remaining(), remaining);
    result
}

fn round_info_fields(handles: impl IntoIterator<Item = u32>) -> BitWriter {
    let mut row = BitWriter::new();
    for h in handles {
        field(&mut row, h, BitWriter::new().i32(0));
    }
    row
}

fn repeated_number(n: u32, remaining: u64) -> Result<Vec<PlayerRoundInfo>> {
    let mut names = vec![None; 40];
    names.resize(40 + n as usize, Some("RoundNumber"));
    let bits = array(1, [(0, round_info_fields(40..40 + n))]);
    check(&bits, remaining, |r| decode_round_infos(r, &names))
}

#[test]
fn round_infos_accepts_max_fields_per_element() {
    assert_eq!(
        repeated_number(8, 0).unwrap(),
        [PlayerRoundInfo {
            round_number: Some(0),
            ..Default::default()
        }]
    );
}

#[test]
fn round_infos_rejects_one_more_than_max_fields() {
    // The ninth header was consumed, its value and both terminators remain.
    assert_eq!(
        repeated_number(9, 48),
        Err(E::TooManyFields {
            context: "RoundInfos"
        })
    );
}

fn round_infos(bits: &BitWriter, remaining: u64) -> Result<Vec<PlayerRoundInfo>> {
    check(bits, remaining, |r| {
        decode_round_infos(r, &owner_exclusive_player_info())
    })
}

#[test]
fn a_bit_after_the_array_terminator_is_not_fully_consumed() {
    let mut bits = array(1, [(0, round_info_fields([40]))]);
    assert_eq!(round_infos(&bits, 0).unwrap().len(), 1);
    bits.bit(false);
    assert_eq!(
        round_infos(&bits, 1),
        Err(E::NotFullyConsumed { remaining: 1 })
    );
}

#[test]
fn framing_failures_reach_the_caller_as_their_own_variant() {
    for (packed, expected) in [
        (
            &[129][..],
            E::ArrayCountTooLarge {
                count: 129,
                max: 128,
            },
        ),
        (&[1, 4], E::IndexOutOfBounds { index: 3, count: 1 }),
        (
            &[1, 1, 41, 32],
            E::PayloadTooLarge {
                bits: 32,
                remaining: 0,
            },
        ),
    ] {
        let mut bits = BitWriter::new();
        for &v in packed {
            bits.int_packed(v);
        }
        assert_eq!(round_infos(&bits, 0), Err(expected));
    }
}

fn decode_two_round_infos(
    elements: [(u32, &[u32]); 2],
    remaining: u64,
) -> Result<Vec<PlayerRoundInfo>> {
    let rows = elements.map(|(index, handles)| (index, round_info_fields(handles.iter().copied())));
    round_infos(&array(2, rows), remaining)
}

#[test]
fn a_repeated_element_index_is_an_error() {
    assert_eq!(
        decode_two_round_infos([(1, &[40]), (1, &[40])], 64),
        Err(E::DuplicateIndex {
            index: 1,
            context: "RoundInfos"
        })
    );
}

#[test]
fn descending_element_indices_are_accepted() {
    let rows = decode_two_round_infos([(1, &[40]), (0, &[40])], 0).unwrap();
    assert_eq!(rows.iter().map(|r| r.index).collect::<Vec<_>>(), [1, 0]);
}

#[test]
fn a_repeated_member_handle_is_an_error() {
    assert_eq!(
        decode_two_round_infos([(0, &[40, 41, 40]), (1, &[40])], 80),
        Err(E::DuplicateMember {
            name: "RoundNumber".into(),
            handle: 40,
            context: "RoundInfos"
        })
    );
}

#[test]
fn a_member_repeats_across_elements_without_error() {
    let rows = decode_two_round_infos([(0, &[40, 41]), (1, &[40, 41])], 0).unwrap();
    assert_eq!(
        rows,
        [0, 1].map(|index| PlayerRoundInfo {
            index,
            round_number: Some(0),
            start_of_round_money: Some(0),
            ..Default::default()
        })
    );
}

#[test]
fn both_eliminated_teams_handles_may_arrive_together() {
    let mut row = BitWriter::new();
    for h in [96, 97] {
        field(&mut row, h, BitWriter::new().u8(0));
    }
    assert_eq!(result(row, 0).unwrap(), [RoundResult::default()]);
}

fn result(row: BitWriter, remaining: u64) -> Result<Vec<RoundResult>> {
    check(&array(1, [(0, row)]), remaining, |r| {
        decode_round_results(r, &bomb_game_state_1301())
    })
}

fn one_field(handle: u32, payload: &[bool]) -> BitWriter {
    let mut row = BitWriter::new();
    field(&mut row, handle, payload);
    row
}

fn invalid_enum(handle: u32, value: u8, width: u32) -> E {
    result(
        one_field(handle, BitWriter::new().bits(value.into(), width)),
        16,
    )
    .unwrap_err()
}

#[test]
fn round_results_unknown_team_role_is_an_error_not_an_absent_field() {
    assert_eq!(
        invalid_enum(94, 7, 3),
        E::UnknownEnumValue {
            enum_name: "AresTeamRole",
            value: 7,
            context: "RoundResults"
        }
    );
}

#[test]
fn round_results_unknown_outcome_is_an_error_not_an_absent_field() {
    assert_eq!(
        invalid_enum(95, 8, 4),
        E::UnknownEnumValue {
            enum_name: "AresRoundOutcome",
            value: 8,
            context: "RoundResults"
        }
    );
}

#[test]
fn round_results_zero_width_enum_is_an_error_not_an_absent_field() {
    assert_eq!(
        invalid_enum(94, 0, 0),
        E::InvalidEnumWidth {
            name: "WinningTeamRole".into(),
            bits: 0,
            context: "RoundResults"
        }
    );
}

#[test]
fn struct_fname_rejects_a_negative_instance_number() {
    let row = one_field(93, BitWriter::new().bit(false).fstring("Blue").i32(-1));
    assert_eq!(
        result(row, 16),
        Err(E::Decode(crate::DecodeError::InvalidFNameNumber {
            number: -1
        }))
    );
}

#[test]
fn round_infos_member_that_underreads_its_window_is_an_error() {
    let row = one_field(43, BitWriter::new().bits(1900, 64));
    assert_eq!(
        round_infos(&array(1, [(0, row)]), 16),
        Err(E::MemberNotFullyConsumed {
            name: "EndOfRoundMoney".into(),
            handle: 43,
            declared: 64,
            remaining: 32,
            context: "RoundInfos"
        })
    );
}

#[test]
fn team_economy_replication_id_that_underreads_is_reported_by_its_label() {
    let mut names = [None; 56];
    names[53] = Some("241");
    let row = one_field(53, BitWriter::new().u16(4));
    let error = check(&array(1, [(0, row)]), 16, |r| {
        decode_team_economy_declared(r, &names)
    })
    .unwrap_err();
    assert_eq!(
        error,
        E::MemberNotFullyConsumed {
            name: "ReplicationId".into(),
            handle: 53,
            declared: 16,
            remaining: 8,
            context: "TeamEconomy"
        }
    );
}

#[test]
fn distinct_handles_cannot_silently_replace_the_same_typed_slot() {
    let mut row = BitWriter::new();
    for (handle, team) in [(50, "Red"), (93, "Blue")] {
        field(
            &mut row,
            handle,
            BitWriter::new().bit(false).fstring(team).i32(0),
        );
    }
    assert_eq!(
        result(row, 16),
        Err(E::DuplicateMember {
            name: "WinningTeam".into(),
            handle: 93,
            context: "RoundResults"
        })
    );
}

#[test]
fn nested_role_errors_identify_the_team_member() {
    let decode = |value, width| {
        let role = one_field(88, BitWriter::new().bits(value, width));
        let teams = array(1, [(0, role)]);
        let bits = array(1, [(0, one_field(85, &teams))]);
        check(&bits, if value == 1 && width == 3 { 0 } else { 16 }, |r| {
            decode_round_results(r, &bomb_game_state_1309())
        })
    };
    assert_eq!(
        decode(1, 3).unwrap()[0].team_results.as_deref(),
        Some(
            [TeamRoundResult {
                team_role: Some(AresTeamRole::Attacker),
                ..Default::default()
            }]
            .as_slice()
        )
    );
    assert_eq!(
        decode(6, 3),
        Err(E::UnknownEnumValue {
            enum_name: "AresTeamRole",
            value: 6,
            context: "TeamResults"
        })
    );
    for bits in [0, 9] {
        assert_eq!(
            decode(1, bits),
            Err(E::InvalidEnumWidth {
                name: "TeamRole".into(),
                bits: bits.into(),
                context: "TeamResults"
            })
        );
    }
}

#[test]
fn numeric_round_codes_include_declared_sentinels() {
    use AresRoundOutcome::*;
    let roles = [
        AresTeamRole::None,
        AresTeamRole::Attacker,
        AresTeamRole::Defender,
        AresTeamRole::FreeForAll,
        AresTeamRole::Any,
        AresTeamRole::RoleCount,
    ];
    let results = [
        Elimination,
        Defuse,
        Detonate,
        TimeExpired,
        Cheat,
        Surrendered,
        RoundOutcomeCount,
        Invalid,
    ];
    for code in 0..=u8::MAX {
        assert_eq!(
            AresTeamRole::from_code(code),
            roles.get(code as usize).copied()
        );
        assert_eq!(
            AresRoundOutcome::from_code(code),
            results.get(code as usize).copied()
        );
    }
}

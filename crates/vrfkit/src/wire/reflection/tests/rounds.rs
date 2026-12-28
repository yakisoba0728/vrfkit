use super::*;
use crate::wire::enums;

const ROUND: u32 = 1690573007;
const TEAM: u32 = 2407415955;
const MODE: u32 = 3386225255;
const OUTCOME: u32 = 188413519;
const FIELDS: &[(u32, &str, u32)] = &[
    (1, "WinningTeamMode", MODE),
    (4, "TeamResults", TEAM),
    (6, "TeamNumber", 2649477442),
    (8, "TeamOutcome", OUTCOME),
    (11, "EliminatedTeams", 2026293610),
    (12, "EliminatedTeams", 2200299280),
];

#[test]
fn both_three_bit_round_codes_continue_from_their_own_struct_seed() {
    let prop = vrf_schema::property_checksum;
    assert_eq!(prop("RoundResults", "TArray", 0), Some(ROUND));
    let first = prop("RoundResults", "FAresRoundResult", ROUND).unwrap();
    assert_eq!(first, enums::signature(MODE).unwrap().parent);
    assert_eq!(prop("TeamResults", "TArray", first), Some(TEAM));
    let second = prop("TeamResults", "FAresRoundTeamResult", TEAM).unwrap();
    assert_eq!(second, enums::signature(OUTCOME).unwrap().parent);
    for (crc, other) in [(MODE, second), (OUTCOME, first)] {
        let sig = enums::signature(crc).unwrap();
        assert!(sig.nested && sig.width == 3);
        assert_ne!(
            vrf_schema::enum_checksum(sig.property, sig.cpp_type, other, 3),
            Some(crc)
        );
    }
}

fn expanded(bits: u32) -> (Vec<u8>, u32) {
    let mut teams = BitWriter::new();
    teams
        .int_packed(4)
        .int_packed(1)
        .int_packed(88)
        .int_packed(32)
        .bits(9, 32)
        .int_packed(0)
        .int_packed(4)
        .int_packed(90)
        .int_packed(bits)
        .bits(2, bits)
        .int_packed(0)
        .int_packed(0);
    let mut eliminated = BitWriter::new();
    eliminated
        .int_packed(2)
        .int_packed(2)
        .int_packed(94)
        .int_packed(8)
        .int_packed(0)
        .int_packed(0)
        .int_packed(0);
    BitWriter::new()
        .int_packed(7)
        .int_packed(6)
        .int_packed(83)
        .int_packed(3)
        .bits(7, 3)
        .int_packed(86)
        .int_packed(teams.bit_len())
        .extend_bits(&teams)
        .int_packed(93)
        .int_packed(eliminated.bit_len())
        .extend_bits(&eliminated)
        .int_packed(0)
        .int_packed(0)
        .finish()
}

#[test]
fn team_code_does_not_inherit_another_edit_or_identify_the_winner() {
    let (raw, bits) = expanded(3);
    for version in ["13.09", "13.10", "13.11", "china-13.11"] {
        let branch = format!("++Ares-Core+release-{version}");
        let enums = enums::Decoder::for_branch(&branch).unwrap();
        for scope in [Scope::Main, Scope::Checkpoint] {
            let d = decoder(version);
            let b = binding(version, scope, ROUND);
            let (cache, mut row) = source(b, &raw, FIELDS);
            row.bit_count = bits;
            let schema = PacketSchema(&cache);
            let a = d.array(schema, &row, scope).unwrap().unwrap();
            let r = a.round_results().unwrap().next().unwrap();
            assert_eq!(
                (r.index, r.winning_team_mode, r.round_result),
                (5, Some(7), None)
            );
            assert!(r.winning_team.is_none() && r.winning_team_role.is_none());
            let teams: Vec<_> = r.teams().unwrap().collect();
            assert_eq!(
                (teams[0].index, teams[0].number, teams[0].outcome),
                (0, Some(9), None)
            );
            assert_eq!(
                (teams[1].index, teams[1].number, teams[1].outcome),
                (3, None, Some(2))
            );
            assert!(r.eliminated_teams().unwrap().eq([(1, 0)]));
            let enums::Update::Array(codes) = enums.decode(schema, &row, scope).unwrap().unwrap()
            else {
                panic!()
            };
            let [mode, outcome] = &codes[..] else {
                panic!()
            };
            assert_eq!(
                (mode.handle, mode.code.value, mode.code.observed()),
                (82, 7, false)
            );
            assert_eq!(
                (outcome.handle, outcome.code.value, outcome.code.observed()),
                (89, 2, true)
            );
            assert!(
                outcome
                    .path()
                    .iter()
                    .map(|p| (p.array_handle, p.index))
                    .eq([(81, 5), (85, 3)])
            );
        }
    }
}

#[test]
fn reject_round_size_drift_old_same_handle_and_misplaced_team_members() {
    for (version, width, drift) in [
        ("13.08", 3, None),
        ("13.11", 4, None),
        ("13.11", 3, Some((85, "TeamResults", TEAM + 1))),
        ("13.11", 3, Some((89, "WinningTeamMode", MODE))),
        ("13.11", 3, Some((82, "WinningTeamMode", OUTCOME))),
    ] {
        let branch = format!("++Ares-Core+release-{version}");
        let d = decoder(version);
        let b = binding(version, Scope::Main, ROUND);
        assert_eq!(b.handle, 81);
        let (raw, bits) = expanded(width);
        let (mut cache, mut row) = source(b, &raw, FIELDS);
        row.bit_count = bits;
        if let Some((h, n, c)) = drift {
            set_field(&mut cache, 1, h, n, c);
        }
        let schema = PacketSchema(&cache);
        assert!(d.array(schema, &row, Scope::Main).unwrap().is_err());
        let en = enums::Decoder::for_branch(&branch).unwrap();
        assert!(en.decode(schema, &row, Scope::Main).unwrap().is_err());
    }
}

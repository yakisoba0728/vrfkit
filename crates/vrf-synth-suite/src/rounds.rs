#![forbid(unsafe_code)]
use crate::scene::{GAME, Scene, name, vector, word};
use vrf_testkit::{
    event::EventKind,
    replication::{array, dense, guid, layout, uint},
};

const PHASE: &str = "/Script/ShooterGame.ShooterGameState:MulticastSetPhase";
const RESET: &str = "/Script/ShooterGame.AresGameStateBase:MulticastResetForRespawn";
const REVIVE: &str = "/Script/ShooterGame.ShooterGameState:MulticastReceivePlayerResurrectEvent";

impl Scene {
    pub fn game(&mut self, ms: u32, swift: bool, drift: bool) {
        let class = if swift {
            "/Game/GameModes/_Development/Swiftplay_EndOfRoundCredits/Swiftplay_EoRCredits_GameState.Swiftplay_EoRCredits_GameState_C"
        } else {
            GAME
        };
        self.archetype(13, class);
        self.declare(
            class,
            128,
            &[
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
                (112, "RoundParticipantsInfos", 200612341),
                (113, "RoundNumber", 2135048269),
            ],
        );
        self.cache(
            class,
            40,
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
        self.declare(PHASE, 1, &[(0, "NewPhase", 3954716686 ^ u32::from(drift))]);
        self.declare(
            RESET,
            4,
            &[
                (0, "ShooterCharacter", 3160740819),
                (1, "249", 1874998526),
                (2, "Translation", 131504838),
                (3, "Scale3D", 3357891630),
            ],
        );
        self.declare(
            REVIVE,
            4,
            &[
                (0, "ResurrectorPlayer", 2881757195),
                (1, "ResurrectedPlayer", 2839967083),
                (2, "KillNumberInRoundForResurrector", 3208007951),
                (3, "KillNumberInRoundForResurrected", 2047129552),
            ],
        );
        self.open(ms, 2, 13);
        self.props(
            ms,
            2,
            vec![(53, dense(&[vec![(54, guid(10))], vec![(54, guid(12))]]))],
        );
    }
    pub fn phase(&mut self, ms: u32, index: u32, phase: u8) {
        let mut calls = vec![(25, layout(&[(0, uint(phase.into(), 8))]))];
        let extra = match phase {
            2 => Some(13),
            3 => Some(1),
            4 => Some(0),
            5 => None,
            6 => Some(2),
            _ => unreachable!(),
        };
        if let Some(op) = extra {
            calls.push((op, vec![]));
        }
        self.rpc(ms, 2, 40, calls);
        if phase == 3 {
            self.props(
                ms,
                2,
                vec![(112, array(index + 1, &[(index, vec![(113, word(index))])]))],
            );
            self.events.push((ms, EventKind::RoundStarted(index)));
        }
    }
    pub fn switch(&mut self, ms: u32, index: u32, red_attacks: bool) {
        self.phase(ms, index, 6);
        self.events.push((ms, EventKind::SwitchTeams(index)));
        for (id, attacks) in [(10, red_attacks), (12, !red_attacks)] {
            self.props(ms, id, vec![(19, uint(if attacks { 1 } else { 2 }, 3))]);
        }
    }
    pub fn result(&mut self, ms: u32, index: u32, attack: bool, red_wins: bool, reason: u64) {
        let code = |first: bool| uint(if first { 1 } else { 2 }, 3);
        let teams = [("Blue", false), ("Red", true)].map(|(label, red)| {
            vec![
                (86, name(label)),
                (87, word(1 + u32::from(red))),
                (88, code(red == attack)),
                (89, code(red == red_wins)),
            ]
        });
        let edit = vec![
            (82, code(true)),
            (83, name(if red_wins { "Red" } else { "Blue" })),
            (84, code(attack == red_wins)),
            (85, dense(&teams)),
            (91, uint(reason, 4)),
        ];
        self.props(ms, 2, vec![(81, array(index + 1, &[(index, edit)]))]);
    }
    pub fn revive(&mut self, ms: u32, caster: u32) {
        self.resurrect(ms, caster, 22);
    }
    pub fn resurrect(&mut self, ms: u32, caster: u32, target: u32) {
        self.rpc(
            ms,
            2,
            40,
            vec![(19, layout(&[(0, guid(caster)), (1, guid(target))]))],
        );
    }
    pub fn reset(&mut self, ms: u32, id: u32, x: f64) {
        let args = layout(&[
            (0, guid(id)),
            (1, vector([0.; 3])),
            (2, vector([x, 100., 0.])),
            (3, vector([1.; 3])),
        ]);
        self.rpc(ms, 2, 40, vec![(33, args)]);
    }
    fn phase_clocks(&mut self) {
        self.extend_group(GAME, &[(46, "Phase", 959494593)]);
        self.extend_group(
            &format!("{}_ClassNetCache", vrf_testkit::movement::CONTROLLER),
            &[
                (21, "ClientGamePhaseBegin", 2539044092),
                (22, "ClientGamePhaseEnded", 506138309),
            ],
        );
        for (rpc, label, crc) in [
            ("Begin", "NewPhase", 3954716686),
            ("Ended", "OldPhase", 3848100358),
        ] {
            self.declare(
                &format!("/Script/ShooterGame.AresPlayerController:ClientGamePhase{rpc}"),
                1,
                &[(0, label, crc)],
            );
        }
        self.props(900, 2, vec![(46, uint(1, 8))]);
    }
    fn clock_edge(&mut self, ms: u32, handle: u32, phase: u8) {
        self.rpc(
            ms,
            4,
            vrf_testkit::movement::SLOTS,
            vec![(handle, layout(&[(0, uint(phase.into(), 8))]))],
        );
    }
    pub fn rounds(&mut self, case: &str) {
        let swift = matches!(case, "s7" | "swift-cn");
        let spike = matches!(case, "s3" | "reopen" | "section-invalid");
        let rounds = match case {
            "overtime" => 40,
            "s4" => 3,
            "switch-tie" => 2,
            _ if spike => 2,
            _ if swift => 8,
            _ => 1,
        };
        let compact = swift || rounds == 40;
        let clocks = matches!(case, "s4" | "s5");
        if clocks {
            self.phase_clocks();
        }
        let mut current = 1;
        let mut attack = true;
        for i in 0..rounds {
            let index = if case == "clip" { 7 } else { i };
            let start = 1000
                + i * if compact {
                    2000
                } else if spike {
                    58000
                } else {
                    5000
                };
            let post = match case {
                _ if compact => start + 1500,
                _ if spike && i == 0 => 58000,
                "s4" => start + 4000,
                "switch-tie" if i == 0 => 5000,
                "switch-tie" => 11000,
                _ => start + 10000,
            };
            if (swift && i == 4)
                || i == 12
                || i >= 24
                || (i == 1 && matches!(case, "s4" | "switch-tie"))
            {
                attack = !attack;
                let switch = if case == "switch-tie" {
                    start + 125
                } else {
                    start - 250
                };
                if clocks {
                    self.clock_edge(switch, 22, current);
                }
                self.switch(switch, i, attack);
                if clocks {
                    self.clock_edge(switch, 21, 6);
                    current = 6;
                }
            }
            let buy = start + 125;
            let live = start + if compact { 500 } else { 1000 };
            for (ms, code) in [(start, 2), (buy, 3), (live, 4), (post, 5)] {
                if clocks {
                    self.clock_edge(ms, 22, current);
                }
                self.phase(ms, index, code);
                if clocks {
                    self.clock_edge(ms, 21, code);
                    current = code;
                }
                if rounds == 40 && i == 0 && code == 2 {
                    self.rpc(ms, 2, 40, vec![(13, vec![])]);
                }
            }
            let reason = match case {
                "award" => 5,
                "s4" if i == 0 => 0,
                _ if spike && i == 0 => 1,
                _ => 3,
            };
            self.result(post, index, attack, case == "s4" || !attack, reason);
            if matches!(case, "s8" | "conflict") {
                self.result(post + 1, index, attack, case == "conflict", reason);
            }
            if case == "award" {
                self.result(post, 1, attack, false, 5);
            }
            if compact {
                for id in [40, 42] {
                    self.movement(live, id, [(50 * (id - 40) + i) as f32, 100., 0.], false);
                }
            }
        }
        if rounds == 40 {
            self.phase(81000, 40, 2);
        }
    }
}

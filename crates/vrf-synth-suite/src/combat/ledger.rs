#![forbid(unsafe_code)]

//! Independent actor ownership, score counters and per-player kill records.
use super::{Assist, CONTROLLERS, Point, Scene};
use crate::scene::{HERO, OWNER, REPORT, body, name, player, subject, word};
use vrf_testkit::{
    BitWrite,
    movement::PLAYER_STATE,
    replication::{array, dense, float, guid, layout, uint},
};

const RECORDS: &str = "/Script/ShooterGame.PlayerMatchStatsComponent";

impl Scene {
    pub fn score(&mut self, t: u32, p: u32, points: u32) {
        self.component(
            t,
            player(p),
            380 + 2 * p,
            49,
            true,
            layout(&[(2, word(points))]),
        );
    }

    pub(super) fn ledgers(&mut self) {
        let owner = (11, "Owner", 1022089157);
        self.extend_group(PLAYER_STATE, &[owner, (20, "UniqueId", 1496955607)]);
        self.extend_group(HERO, &[owner]);
        self.declare(OWNER, 60, &[owner]);
        self.declare(
            "NetworkGameplayTagNodeIndex",
            256,
            &[(221, "Assist.Heal", 0)],
        );
        self.path(51, 0, RECORDS);
        self.declare(
            RECORDS,
            16,
            &[
                (2, "KillData", 1493759848),
                (3, "Victim", 3990035472),
                (4, "KillingEquippableClass", 2071131011),
                (5, "WeaponTheme", 1839952321),
                (6, "AssistingPlayers", 1689463717),
                (7, "AssistingPlayers", 1417448159),
                (9, "DamageType", 2992423760),
                (10, "DamageTaken", 2001471495),
                (11, "DamageRegion", 3229265809),
                (12, "GameTimeElapsed", 3684431363),
                (13, "RoundTimestamp", 2328473242),
                (14, "RoundNumber", 843024485),
                (15, "bDidKillTriggerFinisher", 2795684046),
            ],
        );
        self.archetype(513, "/Game/Synthetic/Marker.Marker_C");
        self.props(700, 8, vec![(11, guid(CONTROLLERS[1]))]);
        for (slot, controller) in (0..).zip(CONTROLLERS) {
            if slot != 0 {
                self.open(650, controller, 3);
            }
            self.path(480 + 2 * slot, player(slot), "PlayerMatchStatsComponent");
            let mut synthetic = Vec::new();
            synthetic.u8(0xf8).fstring("Riot").fstring(&subject(slot));
            self.props(700, body(slot), vec![(11, guid(controller))]);
            self.props(
                700,
                player(slot),
                vec![(11, guid(controller)), (20, synthetic)],
            );
        }
    }

    pub(super) fn counter(&mut self, ms: u32, slot: u32, handle: u32, count: u32) {
        self.component(
            ms,
            player(slot),
            360 + 2 * slot,
            41,
            true,
            layout(&[(handle, word(count))]),
        );
    }

    fn kill_edit(
        &mut self,
        ms: u32,
        slot: u32,
        index: u32,
        fields: vrf_testkit::replication::Members,
    ) {
        let change = array(index + 1, &[(index, fields)]);
        self.component(
            ms,
            player(slot),
            480 + 2 * slot,
            51,
            true,
            layout(&[(2, change)]),
        );
    }

    pub(super) fn kill(&mut self, ms: u32, index: u32, hit: Point) {
        let mut theme = vec![true];
        theme.u32(0);
        let mut entry = vec![(3, guid(player(hit.target))), (4, guid(513)), (5, theme)];
        if let Some(Assist::Damage(p) | Assist::Heal(p)) = hit.assist {
            entry.push((6, dense(&[vec![(7, guid(player(p)))]])));
        }
        entry.extend([
            (9, guid(hit.damage_type())),
            (10, float(100.)),
            (11, uint(1, 8)),
            (12, float(ms as f32 / 1000.)),
            (13, float((ms - 2000) as f32 / 1000.)),
            (14, word(0)),
            (15, vec![false]),
        ]);
        self.kill_edit(ms, hit.credited, index, entry);
    }

    pub(super) fn finisher(&mut self, ms: u32, slot: u32, index: u32) {
        self.kill_edit(ms, slot, index, vec![(15, vec![true])]);
    }

    // This participant reports a different assist type from the damage
    // record. Neither claim should overwrite the other in the raw evidence.
    pub(super) fn conflicting_report(&mut self, ms: u32) {
        self.extend_group(
            REPORT,
            &[
                (3, "RoundNum", 1435409732),
                (5, "RoundNumber", 3499351576),
                (23, "AssistType", 1378464178),
                (24, "ParticipantsKillerState", 880819593),
            ],
        );
        let mut id = vec![];
        id.fstring(&subject(4));
        let participant = vec![
            (11, id),
            (12, name("Blue")),
            (23, uint(4, 5)),
            (24, guid(player(0))),
        ];
        let interactions = array(6, &[(4, participant)]);
        let reports = dense(&[vec![(5, word(0)), (10, interactions)]]);
        let rounds = dense(&[vec![(3, word(0)), (4, reports)]]);
        self.component(ms, 8, 304, 47, true, layout(&[(2, rounds)]));
    }

    // The score pointer, its initial value, and the three combat counters
    // precede the first reset. Later resets reuse those component identities.
    pub fn scoreboard(&mut self, ms: u32, players: u32) {
        let stats = "/Script/ShooterGame.BasicCombatStatsComponent";
        let scores = "/Script/ShooterGame.PlayerScoreComponent";
        self.extend_group(PLAYER_STATE, &[(37, "PlayerScoreComponent", 2775027286)]);
        self.path(41, 0, stats);
        self.path(49, 0, scores);
        self.declare(
            stats,
            5,
            &[
                (2, "AggregateKills", 1809942570),
                (3, "AggregateDeaths", 2265733878),
                (4, "AggregateAssists", 4072814933),
            ],
        );
        self.declare(scores, 3, &[(2, "Score", 2734335126)]);
        for p in 0..players {
            let counters = 360 + 2 * p;
            let points = 380 + 2 * p;
            self.path(counters, player(p), "BasicCombatStatsComponent");
            self.path(points, player(p), "PlayerScoreComponent");
            self.props(ms, player(p), vec![(37, guid(points))]);
            self.score(ms, p, 0);
            self.component(
                ms,
                player(p),
                counters,
                41,
                true,
                layout(&[(2, word(0)), (3, word(0)), (4, word(0))]),
            );
        }
    }
}

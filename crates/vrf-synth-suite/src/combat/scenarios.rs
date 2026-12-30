#![forbid(unsafe_code)]

//! Native deaths use their own clocks. The delay between each death and
//! its independent evidence is the variable exercised by these scenarios.
use super::{Assist, Origin, Point, Scene, body, player};
use vrf_testkit::{event::EventKind, replication::guid};

impl Scene {
    fn death(&mut self, time: u32, hit: Point) {
        self.events.push((
            time,
            EventKind::CharacterDeath {
                instigator: hit.pawn(),
                victim: body(hit.target),
            },
        ));
    }

    fn respawn(&mut self, ms: u32, caster: u32, slot: u32) {
        self.resurrect(ms, player(caster), player(slot));
        self.reset(ms + 1, body(slot), f64::from(slot) * 100.);
    }

    pub fn combat(&mut self, case: &str) {
        self.combat_schema(6);
        self.scoreboard(600, 6);
        self.ledgers();
        for slot in 0..6 {
            self.restore(1500, slot);
        }
        if case == "reuse" {
            self.reused_evidence();
            return;
        }

        // Two contacts are at the forward matching limit or earlier. The
        // next three are either one millisecond too late or precede death.
        let count = if case == "duel" { 2 } else { 5 };
        let fall = case == "s2";
        for (i, observed) in (0..).zip([3000, 4050, 5051, 5950, 6949]).take(count) {
            let time = 3000 + 1000 * i;
            if i != 0 {
                self.respawn(time - 300, 2, 3);
            }
            let contact = Point {
                origin: if fall { Origin::Fall } else { Origin::Direct },
                assist: Some(Assist::Damage(1)),
                index: i + 1,
                ..Point::direct(0, 3)
            };
            self.death(time, contact);
            self.damage(observed, contact, true);
            self.kill(observed, i, contact);
            for (slot, handle) in [(0, 2), (3, 3), (1, 4)] {
                self.counter(observed, slot, handle, i + 1);
            }
        }
        if fall {
            self.mixed_credit();
        }
    }

    fn reused_evidence(&mut self) {
        // A single record is eligible for both deaths, so neither can
        // claim a unique match.
        let shared = Point::direct(0, 3);
        self.death(3000, shared);
        self.respawn(3010, 2, 3);
        self.death(3020, shared);
        self.damage(3040, shared, true);
        self.kill(3040, 0, shared);

        let own = Point::direct(4, 4);
        self.death(4000, own);
        self.damage(4000, own, true);

        // Cosmetic position matching is symmetric around death. Check the
        // two inclusive endpoints and the immediately adjacent exclusions.
        for (i, observed) in (0..).zip([5100, 6101, 6900, 7899]) {
            let time = 5000 + 1000 * i;
            if i != 0 {
                self.respawn(time - 300, 2, 5);
            }
            let hit = Point {
                index: i + 1,
                ..Point::direct(1, 5)
            };
            self.death(time, hit);
            self.damage(observed, hit, true);
            self.kill(observed, i, hit);
        }
    }

    fn scout(&mut self, controller: u32) {
        let scout = "/Game/Characters/Guide/S0/Ability_Q/Pawn_Guide_Q_PossessableScout.Pawn_Guide_Q_PossessableScout_C";
        self.archetype(55, scout);
        self.declare(
            scout,
            15,
            &[
                (11, "Owner", 1022089157),
                (13, "Instigator", 220456479),
                (14, "PlayerState", 3964024390),
            ],
        );
        self.open(7200, 60, 55);
        self.props(
            7300,
            60,
            vec![
                (11, guid(controller)),
                (13, guid(body(0))),
                (14, guid(player(0))),
            ],
        );
    }

    fn mixed_credit(&mut self) {
        self.scout(4);
        let proxy = Point {
            origin: Origin::Scout,
            assist: Some(Assist::Heal(1)),
            ..Point::direct(0, 4)
        };
        self.damage(7500, proxy, true);
        self.kill(7500, 5, proxy);
        self.conflicting_report(7500);
        self.counter(7500, 1, 4, 6);
        self.score(7500, 1, 25);
        self.death(7500, proxy);
        self.counter(7500, 0, 2, 6);
        self.counter(7500, 4, 3, 1);

        for (ms, hit, index) in [
            (8000, Point::direct(5, 0), 0),
            (8500, Point::direct(0, 5), 6),
        ] {
            self.damage(ms, hit, true);
            self.death(ms, hit);
            self.counter(ms, hit.source, 2, index + 1);
            self.counter(ms, hit.target, 3, 1);
            self.kill(ms, index, hit);
        }
        self.finisher(8510, 0, 6);

        // A friendly fall adds a death without a kill. The next hit awards
        // the kill to a teammate other than the transmitting dealer.
        let fall = Point {
            origin: Origin::Fall,
            ..Point::direct(1, 2)
        };
        self.damage(9000, fall, true);
        self.counter(9000, 2, 3, 1);
        self.death(9000, fall);
        self.respawn(9400, 1, 3);
        let awarded = Point {
            credited: 2,
            ..Point::direct(1, 3)
        };
        self.damage(9500, awarded, true);
        self.death(9500, awarded);
        self.counter(9500, 2, 2, 1);
        self.counter(9500, 3, 3, 6);
        self.kill(9500, 0, awarded);

        self.respawn(9800, 0, 4);
        self.reset(10000, body(4), 400.);
        let duplicate = Point::direct(1, 4);
        self.death(10000, duplicate);
        for (index, time) in [(0, 9990), (1, 10010)] {
            self.damage(time, duplicate, true);
            self.kill(time.max(10000), index, duplicate);
        }
    }
}

#[test]
fn control_requires_the_scout_and_instigator_to_share_a_controller() {
    use crate::scene::Lineup;
    use vrf_testkit::{Build, Replay};
    use vrfkit::gameplay::review;

    for controller in [4, 6] {
        let mut scene = Scene::new(Build::V1311);
        scene.game(500, false, false);
        scene.roster(500, 6, 6, Lineup::ScoutOwner);
        scene.teams(500, 6);
        scene.ledgers();
        scene.scout(controller);
        let mut replay = Replay::new(Build::V1311);
        scene.write_main(&mut replay);
        let selection = review::Selection {
            lineage: true,
            ..Default::default()
        };
        let review = vrf_engine::ReplayReader::new(selection.options())
            .project(&replay.finish(), review::Builder::new(selection))
            .unwrap();
        let lineage = review.value.lineage.unwrap();
        let scout = lineage.for_actor(60).unwrap();
        assert_eq!(scout.first_control().is_some(), controller == 4);
    }
}

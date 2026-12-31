#![forbid(unsafe_code)]
//! Projectile motion is an actor property, separate from character updates.
//! The projectile, stopped actor, zone and cue each have independent clocks.
use crate::scene::{Scene, subcall, vector, word};
use vrf_testkit::{
    BitBuf, BitWrite,
    effects::pair,
    replication::{dense, float, guid, layout},
};

fn flight(x: i64, speed: i64) -> BitBuf {
    let mut bits = vec![false; 4];
    bits.quantized_vector([x, 100, 200], true)
        .bits(0, 3)
        .quantized_vector([speed, 0, 0], true);
    bits
}
const MOTION: (u32, &str, u32) = (10, "ReplicatedMovement", 2749104612);
const STOP: &str = "MulticastStopProjectile";

impl Scene {
    pub fn flights(&mut self) {
        let pawn = "/Game/Characters/Wraith/Wraith_PC.Wraith_PC_C";
        let item =
            "/Game/Characters/Wraith/S0/Ability_4/Ability_Wraith_4_Smoke.Ability_Wraith_4_Smoke_C";
        let projectile = "/Game/Characters/Wraith/S0/Ability_4/Projectile_Wraith_4_Smoke.Projectile_Wraith_4_Smoke_C";
        let zone = "/Game/Characters/Wraith/S0/Ability_4/Zone_Wraith_4_Smoke.Zone_Wraith_4_Smoke_C";
        self.archetype(49, pawn);
        self.linked_class(51, item);
        for (class, path) in [(53, projectile), (55, zone)] {
            self.linked_class(class, path);
            self.extend_group(path, &[MOTION]);
        }
        self.cache(projectile, 5, &[(4, STOP, 3372807587)]);
        self.open(7950, 84, 49);
        self.open_initial(7990, 86, 51, None, &[(11, guid(84)), (13, guid(84))]);
        for (time, actor, class, x, speed, owner) in
            [(8000, 88, 53, 0, 1000, 86), (9300, 90, 55, 300, 0, 88)]
        {
            let pos = [x as f64, 100., 200.];
            self.open_initial(
                time,
                actor,
                class,
                Some(pos),
                &[(10, flight(x, speed)), (11, guid(owner)), (13, guid(84))],
            );
        }
        for i in 1..=3 {
            self.props(
                8000 + 100 * i,
                88,
                vec![(10, flight(i64::from(100 * i), 1000))],
            );
        }
        self.rpc(8300, 88, 5, vec![(4, vec![])]);
        self.close(9400, 88);
        self.close(10750, 90);
        self.bolt();
    }

    fn bolt(&mut self) {
        let item = "/Game/Characters/Hunter/S0/Ability_Q/Ability_Hunter_Q_RevealBolt_Signature.Ability_Hunter_Q_RevealBolt_Signature_C";
        let bolt = "/Game/Characters/Hunter/S0/Ability_Q/Projectile_Hunter_Q_RevealBolt.Projectile_Hunter_Q_RevealBolt_C";
        let movement = "/Script/ShooterGame.FiniteSpeedMovementComponent";
        let indicator = "/Game/Abilities/GrenadeExplodeIndicator.GrenadeExplodeIndicator_C";
        let effects = "/Script/ShooterGame.LocationalEffectManagerComponent";
        let cue = "ClientPlayOneShotEffectAtLocation";
        let mark = "MulticastTriggerExplodeIndicator";
        self.linked_class(57, item);
        self.linked_class(59, bolt);
        self.extend_group(bolt, &[MOTION, (15, "TrailPosition", 3110715024)]);
        self.cache(bolt, 4, &[(3, STOP, 3372807587)]);
        for (n, path) in [(61, movement), (63, indicator), (65, effects)] {
            self.path(n, 0, path);
        }
        self.path(540, 4, "LocationalEffectManager");
        for (id, label) in [
            (542, "GrenadeExplodeIndicator_Bounce"),
            (544, "GrenadeExplodeIndicator_Destroy"),
            (546, "FiniteSpeedMovement"),
        ] {
            self.path(id, 92, label);
        }
        for (id, suffix) in [(793, "Ricochet"), (797, "Hit")] {
            let label = format!("FXC_Hunter_Q_SonarBolt{suffix}");
            self.path(
                id - 2,
                0,
                &format!("/Game/Characters/Hunter/S0/Ability_Q/{label}"),
            );
            self.path(id, id - 2, &format!("{label}_C"));
        }
        self.declare(movement, 8, &[(7, "NumCollisions", 4158096383)]);
        self.cache(indicator, 1, &[(0, mark, 370073493)]);
        self.declare(
            &format!("{indicator}:{mark}"),
            1,
            &[(0, "IndicatorLocation", 2537364069)],
        );
        self.cache(effects, 3, &[(2, cue, 4095028357)]);
        self.declare(
            &format!("{effects}:{cue}"),
            25,
            &[
                (0, "EffectContainer", 2464220081),
                (1, "WaitOnReplicationActor", 320507500),
                (10, "ObjectValues", 2603685570),
                (11, "58", 1012937640),
                (12, "100", 2873024973),
                (22, "248", 598402184),
                (23, "249", 2526428638),
                (24, "StartMovementTime", 2613419017),
            ],
        );
        self.open_initial(8400, 94, 57, None, &[(11, guid(40)), (13, guid(40))]);
        let point = |x| [x, 100., 200.];
        self.open_initial(
            8500,
            92,
            59,
            Some(point(0.)),
            &[
                (10, flight(0, 800)),
                (11, guid(94)),
                (13, guid(40)),
                (15, vector(point(0.))),
            ],
        );
        for (t, x, v) in [(8750, 200, 800), (9250, 200, -800)] {
            self.props(t, 92, vec![(10, flight(x, v))]);
        }
        for (t, x, v, key, n) in [(9000, 400, -800, 793, 1), (9500, 0, 0, 797, 2)] {
            let xyz = point(x as f64);
            let signal = subcall(
                2,
                3,
                vec![
                    (0, guid(key)),
                    (1, guid(0)),
                    (10, dense(&[pair(10, 220, &guid(92))])),
                    (22, vector(xyz)),
                    (23, vec![false; 3]),
                    (24, float(t as f32 / 1000.)),
                ],
            );
            self.component(t, 4, 540, 65, false, signal);
            if v == 0 {
                self.rpc(t, 92, 4, vec![(3, vec![])]);
            }
            self.component(
                t,
                92,
                542,
                63,
                false,
                subcall(0, 1, vec![(0, vector(point(xyz[0] + 1.)))]),
            );
            self.props(t, 92, vec![(10, flight(x, v))]);
            if v != 0 {
                self.props(t, 92, vec![(15, vector(xyz))]);
            }
            self.component(t, 92, 546, 61, true, layout(&[(7, word(n))]));
        }
        self.component(
            10000,
            92,
            544,
            63,
            false,
            subcall(0, 1, vec![(0, vector(point(0.)))]),
        );
        self.close(10000, 92);
    }
}

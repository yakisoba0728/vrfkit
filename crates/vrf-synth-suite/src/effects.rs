#![forbid(unsafe_code)]
//! Spatial evidence kept separate from the character movement channel.
use crate::scene::{Scene, name, subcall, vector};
use vrf_testkit::{
    effects::pair,
    replication::{dense, float, guid, layout, uint},
};

impl Scene {
    pub fn linked_class(&mut self, id: u32, path: &str) {
        self.archetype(id, path);
        self.declare(
            path,
            16,
            &[(11, "Owner", 1022089157), (13, "Instigator", 220456479)],
        );
    }
    pub fn projectile(&mut self) {
        let item = "/Game/Characters/Grenadier/S0/Ability_4/Ability_Grenadier_C_Flash.Ability_Grenadier_C_Flash_C";
        let class = "/Game/Characters/Grenadier/S0/Ability_4/Projectile_C_Grenadier_Flash.Projectile_C_Grenadier_Flash_C";
        self.linked_class(17, item);
        self.linked_class(21, class);
        self.open(1200, 60, 17);
        self.props(1201, 60, vec![(11, guid(40)), (13, guid(40))]);
        for (component, id, label, h, field, crc) in [
            (502, 31, "AresInventory", 6, "ItemSlots", 926099520),
            (504, 33, "ItemSlot", 0, "Contents", 914122246),
        ] {
            let path = format!("/Script/ShooterGame.{label}");
            self.path(id, 0, &path);
            self.declare(&path, if h == 0 { 1 } else { 31 }, &[(h, field, crc)]);
            if h == 6 {
                self.path(component, 40, "InventoryComponent");
                self.component(1300, 40, component, id, true, layout(&[(h, guid(504))]));
            } else {
                for (ms, value) in [(1310, 60), (2261, 0)] {
                    self.component(ms, 40, component, id, true, layout(&[(h, guid(value))]));
                }
            }
        }
        for actor in [62, 64, 66, 68] {
            self.open_initial(2300, actor, 21, None, &[(11, guid(60)), (13, guid(40))]);
        }
        let flight = "/Script/ShooterGame.PrecalculatedProjectileMovementComponent";
        self.path(23, 0, flight);
        self.path(512, 62, "PrecalculatedProjectileMovement");
        self.cache(flight, 1, &[(0, "MulticastSetPath", 2336552129)]);
        self.declare(
            &format!("{flight}:MulticastSetPath"),
            4,
            &[
                (0, "NetworkedProjectilePath", 2930105559),
                (1, "Timestamp", 428236735),
                (2, "248", 3297288707),
                (3, "Velocity", 3164680651),
            ],
        );
        let forecast = [0., 0.125, 1.].map(|clock| {
            vec![
                (1, float(clock)),
                (2, vector([1000. + 128. * f64::from(clock), 100., 0.])),
                (3, vector([128., 0., 0.])),
            ]
        });
        self.component(
            2500,
            62,
            512,
            23,
            false,
            subcall(0, 1, vec![(0, dense(&forecast))]),
        );
    }
    pub fn barriers(&mut self) {
        for (id, class, rpc, crc, keys) in [
            (
                72,
                "/Game/Characters/Sprinter/S0/Ability_4/GameObject_Sprinter_4_Tunnel.GameObject_Sprinter_4_Tunnel_C",
                "MulticastAddTunnelPoint",
                1127608755,
                [3900929965, 1558103964, 4194281276],
            ),
            (
                74,
                "/Game/Characters/Phoenix/S0/Ability_Q/Production/GameObject_Phoenix_Q_FlameWallManager_Production.GameObject_Phoenix_Q_FlameWallManager_Production_C",
                "MulticastAddSmokeScreenPoint",
                4206074434,
                [177696787, 2794273677, 1639439377],
            ),
        ] {
            let start = 5000 + 250 * (id - 72);
            let y = f64::from(id - 70) * 50.;
            self.archetype(id + 1, class);
            self.cache(class, 2, &[(1, rpc, crc)]);
            self.declare(
                &format!("{class}:{rpc}"),
                3,
                &[
                    (0, "249", keys[0]),
                    (1, "Translation", keys[1]),
                    (2, "Scale3D", keys[2]),
                ],
            );
            self.open(start, id, id + 1);
            for (offset, x) in [(0, 0.), (125, 125.), (250, 375.)] {
                let point = layout(&[
                    (0, vector([0.; 3])),
                    (1, vector([x, y, 0.])),
                    (2, vector([1.; 3])),
                ]);
                self.rpc(start + offset, id, 2, vec![(1, point)]);
            }
            self.close(start + 1250, id);
        }
    }
    pub fn effects(&mut self) {
        const FX: &str = "/Script/ShooterGame.EffectManagerComponent";
        const PLAY: &str = "MulticastPlayContinuousEffect";
        const STOP: &str = "MulticastStopContinuousEffect";
        self.path(25, 0, FX);
        self.path(514, 42, "EffectManager");
        self.path(
            769,
            0,
            "/Game/Characters/Guide/S0/Ability_E/FXC_Guide_E_HawkFlash_Blinded",
        );
        self.path(771, 769, "FXC_Guide_E_HawkFlash_Blinded_C");
        self.declare(
            "NetworkGameplayTagNodeIndex",
            256,
            &[(207, "FXC.FinalLocation", 0), (220, "FXC.EffectContext", 0)],
        );
        self.cache(FX, 3, &[(0, PLAY, 2600637629), (2, STOP, 3464519559)]);
        self.declare(
            &format!("{FX}:{PLAY}"),
            33,
            &[
                (0, "EffectContainer", 2464220081),
                (1, "WaitOnReplicationActor", 320507500),
                (6, "VectorValues", 303434240),
                (7, "58", 359220249),
                (8, "59", 364538706),
                (22, "249", 747197698),
                (23, "Translation", 2235276067),
                (24, "Scale3D", 2983776962),
                (26, "EffectID", 2340855891),
                (27, "SourceID", 3091751246),
                (28, "bLocalEffect", 3706366729),
                (29, "bTransient", 2114604817),
                (30, "ClientControllerThatTriggered", 176186666),
                (31, "StartMovementTime", 2613419017),
                (32, "AllianceFilter", 2270825073),
            ],
        );
        self.declare(
            &format!("{FX}:{STOP}"),
            7,
            &[
                (0, "EffectID", 2340855891),
                (1, "SourceID", 3091751246),
                (2, "bLocalEffect", 3706366729),
                (3, "bTransient", 2114604817),
                (6, "StopMovementTime", 244888268),
            ],
        );
        // A same-source refresh requires the replacement play packet before
        // the first stop, and both must precede the sparse manager update.
        for (id, start) in [(88, 5000), (89, 6094)] {
            let location = dense(&[pair(6, 207, &vector([100., 100., 25.]))]);
            let play = vec![
                (0, guid(771)),
                (1, guid(0)),
                (6, location),
                (22, vector([0.; 3])),
                (23, vector([0.; 3])),
                (24, vector([1.; 3])),
                (26, uint(id, 64)),
                (27, name("DedicatedServerWorldSourceID")),
                (28, vec![false]),
                (29, vec![false]),
                (30, guid(4)),
                (31, float(5.)),
                (32, uint(3, 3)),
            ];
            self.component(start, 42, 514, 25, false, subcall(0, 3, play));
        }
        for (id, end, clock) in [(88, 6094, 5. + 141. / 128.), (89, 7600, 6.5 + 140. / 128.)] {
            let stop = vec![
                (0, uint(id, 64)),
                (1, name("DedicatedServerWorldSourceID")),
                (2, vec![false]),
                (3, vec![false]),
                (6, float(clock)),
            ];
            self.component(end, 42, 514, 25, false, subcall(2, 3, stop));
        }
    }
}

// Blueprint suffixes are four ordered 32-bit words in the public schema.
// The same label can have separate array and element checksums.
const CAST_FIELDS: &[(u32, &str, [u32; 4], u32)] = &[
    (
        3,
        "Player_11",
        [0x09633304, 0x40d68bdf, 0x1a8e34b0, 0x35420342],
        1654862958,
    ),
    (
        4,
        "Slot_12",
        [0x22d57191, 0x4fafd5f0, 0xebd400b7, 0xe2f28b36],
        4228208913,
    ),
    (
        5,
        "Round_22",
        [0x905e6cc0, 0x448d2c62, 0x70a94c96, 0x90101e49],
        2136933654,
    ),
    (
        6,
        "RoundPhase_25",
        [0x84478c00, 0x47988409, 0xfeec9e95, 0xc15dfb02],
        2267879547,
    ),
    (
        7,
        "CastTime_4",
        [0x5ae28870, 0x4801a9b7, 0x4d6d159d, 0xfc2bd147],
        3411988874,
    ),
    (
        8,
        "CastLocation_21",
        [0x61f4b6bc, 0x47a10fe8, 0xcd34d291, 0x41fc9b88],
        2086392256,
    ),
    (
        9,
        "EffectLocations_43",
        [0x87e1e515, 0x4c2fb9c8, 0xa2d7fabf, 0x07ab5af2],
        4177120669,
    ),
    (
        10,
        "EffectLocations_43",
        [0x87e1e515, 0x4c2fb9c8, 0xa2d7fabf, 0x07ab5af2],
        157437919,
    ),
    (
        12,
        "DestroyedCount_36",
        [0x5936ab33, 0x418f8a2a, 0xb3a52dbf, 0x4492cf7f],
        3570241064,
    ),
    (
        13,
        "Effects_16",
        [0x261d1d46, 0x4b8b155a, 0xee02a58e, 0x843aacb8],
        4212215710,
    ),
    (
        14,
        "Statistic_2",
        [0x0868666a, 0x4f650181, 0x5ab301bb, 0x615b2b5c],
        1046360960,
    ),
    (
        15,
        "LocalizedStat_14",
        [0xc3a26f5e, 0x46cdad94, 0x571ae6b0, 0xedea058b],
        1501442154,
    ),
    (
        16,
        "Value_7",
        [0xe46f38ae, 0x4d245059, 0xaf7bb09e, 0x301c3c65],
        1381242086,
    ),
    (
        17,
        "Time_8",
        [0x6cd58dd7, 0x441cbd04, 0x07dd1f89, 0xfdd05167],
        3277153980,
    ),
    (
        18,
        "AffectedTargetsArray_29",
        [0xca57b47b, 0x4f4cb9d6, 0x9f7e6186, 0x5eb48bd4],
        1657992962,
    ),
    (
        19,
        "AffectedPlayer_2",
        [0xbaf988e3, 0x4eaae6b7, 0xa1d47584, 0x55186559],
        1155505403,
    ),
    (
        20,
        "Value_5",
        [0x20389170, 0x4b7ef064, 0xedb5528b, 0xfecc4807],
        1449763166,
    ),
];

impl Scene {
    pub fn casts(&mut self) {
        use crate::scene::{subject, word};
        use vrf_testkit::{BitWrite, movement::PLAYER_STATE};

        let label = "Comp_AbilityStatisticsReplicator";
        let class = format!("/Game/Characters/_Core/{label}.{label}_C");
        self.path(41, 0, &class);
        self.path(500, 40, label);
        self.declare(&class, 25, &[(2, "AbilityCastsThisRound", 576266545)]);
        for &(slot, name, [a, b, c, d], crc) in CAST_FIELDS {
            let member = format!("{name}_{a:08X}{b:08X}{c:08X}{d:08X}");
            self.extend_group(&class, &[(slot, &member, crc)]);
        }
        self.extend_group(PLAYER_STATE, &[(20, "UniqueId", 1496955607)]);
        let mut identity = vec![];
        identity.u8(0xf8).fstring("Riot").fstring(&subject(0));
        self.props(700, 20, vec![(20, identity)]);
        let pair = [20., 25.].map(|x| {
            let mut person = vec![];
            person.fstring(&subject(0));
            vec![
                (3, person),
                (4, uint(4, 8)),
                (5, word(0)),
                (6, uint(4, 8)),
                (7, float(0.25)),
                (8, vector([x, 100., 0.])),
                (12, word(0)),
            ]
        });
        for (ms, data) in [(2250, dense(&pair)), (2260, dense(&[]))] {
            self.component(ms, 40, 500, 41, true, layout(&[(2, data)]));
        }
    }
}

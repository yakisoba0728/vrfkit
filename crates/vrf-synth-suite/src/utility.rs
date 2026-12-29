//! Cast arrays, overlapping status lifetimes, forecasts and recorded coordinates.
use crate::{core::*, wire::*};
use vrf_testkit::BitWrite;

const CAST: &str =
    "/Game/Characters/_Core/Comp_AbilityStatisticsReplicator.Comp_AbilityStatisticsReplicator_C";
const BLIND: &str = "/Script/ShooterGame.BlindManagerComponent";
const GUIDE: &str = "/Game/Characters/Guide/S0/Ability_E/GameObject_Guide_E_HawkFlash_FlashSource.GameObject_Guide_E_HawkFlash_FlashSource_C";
const FLASH: &str = "/Game/Characters/Grenadier/S0/Ability_4/Projectile_C_Grenadier_Flash.Projectile_C_Grenadier_Flash_C";
const PREDICTED: &str = "/Script/ShooterGame.PrecalculatedProjectileMovementComponent";
const INSTIGATOR: Member = (13, "Instigator", 220456479);
const OWNER: Member = (11, "Owner", 1022089157);
fn long(v: u32) -> Bits {
    Bits::new().bits(u64::from(v), 64).clone()
}

fn casts(s: &mut Stream) {
    s.schema.group(
        CAST,
        25,
        &[
            (2, "AbilityCastsThisRound", 576266545),
            (3, "Player_11_0963330440D68BDF1A8E34B035420342", 1654862958),
            (4, "Slot_12_22D571914FAFD5F0EBD400B7E2F28B36", 4228208913),
            (5, "Round_22_905E6CC0448D2C6270A94C9690101E49", 2136933654),
            (
                6,
                "RoundPhase_25_84478C0047988409FEEC9E95C15DFB02",
                2267879547,
            ),
            (7, "CastTime_4_5AE288704801A9B74D6D159DFC2BD147", 3411988874),
            (
                8,
                "CastLocation_21_61F4B6BC47A10FE8CD34D29141FC9B88",
                2086392256,
            ),
            (
                9,
                "EffectLocations_43_87E1E5154C2FB9C8A2D7FABF07AB5AF2",
                4177120669,
            ),
            (
                10,
                "EffectLocations_43_87E1E5154C2FB9C8A2D7FABF07AB5AF2",
                157437919,
            ),
            (
                12,
                "DestroyedCount_36_5936AB33418F8A2AB3A52DBF4492CF7F",
                3570241064,
            ),
            (
                13,
                "Effects_16_261D1D464B8B155AEE02A58E843AACB8",
                4212215710,
            ),
            (
                14,
                "Statistic_2_0868666A4F6501815AB301BB615B2B5C",
                1046360960,
            ),
            (
                15,
                "LocalizedStat_14_C3A26F5E46CDAD94571AE6B0EDEA058B",
                1501442154,
            ),
            (16, "Value_7_E46F38AE4D245059AF7BB09E301C3C65", 1381242086),
            (17, "Time_8_6CD58DD7441CBD0407DD1F89FDD05167", 3277153980),
            (
                18,
                "AffectedTargetsArray_29_CA57B47B4F4CB9D69F7E61865EB48BD4",
                1657992962,
            ),
            (
                19,
                "AffectedPlayer_2_BAF988E34EAAE6B7A1D4758455186559",
                1155505403,
            ),
            (20, "Value_5_203891704B7EF064EDB5528BFECC4807", 1449763166),
        ],
    );
    s.schema.group(STATE, 210, &[(20, "UniqueId", 1496955607)]);
    s.props(
        700,
        20,
        vec![(
            20,
            Bits::new()
                .u8(0xf8)
                .fstring("Riot")
                .fstring(&subject(0))
                .clone(),
        )],
    );
    s.schema.path(500, 40, "Comp_AbilityStatisticsReplicator");
    let cast = |x| {
        vec![
            (3, Bits::new().fstring(&subject(0)).clone()),
            (4, uint(4, 8)),
            (5, uint(0, 32)),
            (6, uint(4, 8)),
            (7, float(0.25)),
            (8, vector([x, 100., 0.])),
            (12, uint(0, 32)),
        ]
    };
    s.component(
        2250,
        40,
        (500, CAST),
        vec![(2, array(2, vec![(0, cast(20.)), (1, cast(25.))]))],
    );
    s.component(2260, 40, (500, CAST), vec![(2, array(0, vec![]))]);
    const INV: &str = "/Script/ShooterGame.AresInventory";
    const SLOT: &str = "/Script/ShooterGame.ItemSlot";
    const ITEM: &str = "/Game/Characters/Grenadier/S0/Ability_4/Ability_Grenadier_C_Flash.Ability_Grenadier_C_Flash_C";
    s.schema.group(ITEM, 14, &[OWNER, INSTIGATOR]);
    s.schema.group(INV, 31, &[(6, "ItemSlots", 926099520)]);
    s.schema.group(SLOT, 1, &[(0, "Contents", 914122246)]);
    s.schema.path(502, 40, "InventoryComponent");
    s.open(1200, 60, ITEM);
    s.props(1201, 60, vec![(11, guid(40)), (13, guid(40))]);
    s.component(1300, 40, (502, INV), vec![(6, guid(504))]);
    s.component(1310, 40, (504, SLOT), vec![(0, guid(60))]);
    s.component(2261, 40, (504, SLOT), vec![(0, guid(0))]);
}

fn blind_item(id: u32, source: u32, config: u32, duration: f32, start: f32) -> Cells {
    vec![
        (3, uint(id, 32)),
        (4, long(id + 84)),
        (5, name("DedicatedServerWorldSourceID")),
        (6, vec![false]),
        (7, vec![false]),
        (8, float(duration)),
        (9, float(start)),
        (10, guid(config)),
        (11, guid(source)),
    ]
}
fn blinds(s: &mut Stream) {
    s.schema.group(
        BLIND,
        15,
        &[
            (2, "ActiveBlinds", 3853965310),
            (3, "BlindId", 2836858544),
            (4, "EffectID", 3321413110),
            (5, "SourceID", 4130766059),
            (6, "bLocalEffect", 2802682995),
            (7, "bTransient", 815378154),
            (8, "InitialDuration", 1370668337),
            (9, "StartNetMovementTime", 2358118895),
            (10, "BlindConfig", 4121438116),
            (11, "CausingActor", 2370661694),
            (13, "LongestActiveBlindDuration", 3668710569),
        ],
    );
    s.schema.path(510, 42, "BlindManagerComponent");
    s.schema.path(
        761,
        0,
        "/Game/Characters/Guide/S0/Ability_E/BlindConfig_Guide_E_Flash",
    );
    s.schema.path(763, 761, "BlindConfig_Guide_E_Flash_C");
    s.schema.path(
        765,
        0,
        "/Game/Characters/Grenadier/S0/Ability_4/BlindConfig_Grenadier_Flash",
    );
    s.schema.path(767, 765, "BlindConfig_Grenadier_Flash_C");
    s.schema.group(FLASH, 14, &[OWNER, INSTIGATOR]);
    for id in [62, 64, 66, 68] {
        s.open_with(2300, id, FLASH, None, vec![(11, guid(60)), (13, guid(40))]);
    }
    let delta = |s: &mut Stream, t, data: Bits, longest: Option<f32>| {
        let mut writes = vec![(2, data)];
        if let Some(v) = longest {
            writes.push((13, float(v)));
        }
        s.component(t, 42, (510, BLIND), writes);
    };
    for j in 0..4 {
        delta(
            s,
            3000 + j * 125,
            array(
                j + 1,
                vec![(j, blind_item(j, 62 + j * 2, 767, 1.5, 3. + j as f32 / 8.))],
            ),
            Some(1.5),
        );
    }
    delta(s, 4500, array(0, vec![]), Some(0.));
    const GUIDE_PC: &str = "/Game/Characters/Guide/Guide_PC.Guide_PC_C";
    const HAWK: &str =
        "/Game/Characters/Guide/S0/Ability_E/Ability_Guide_E_HawkFlash.Ability_Guide_E_HawkFlash_C";
    s.schema.group(GUIDE, 14, &[OWNER, INSTIGATOR]);
    s.schema.group(HAWK, 14, &[OWNER, INSTIGATOR]);
    s.open(4200, 76, GUIDE_PC);
    s.open_with(4600, 78, HAWK, None, vec![(11, guid(76)), (13, guid(76))]);
    s.open_with(4700, 70, GUIDE, None, vec![(11, guid(78)), (13, guid(76))]);
    effects(s);
    delta(
        s,
        5000,
        array(1, vec![(0, blind_item(4, 70, 763, 1.1, 5.))]),
        Some(1.1),
    );
    delta(s, 5500, array(1, vec![]).int_packed(0).clone(), None);
    let refresh = vec![
        (3, uint(5, 32)),
        (4, long(89)),
        (8, float(1.5)),
        (9, float(5. + 140. / 128.)),
    ];
    delta(s, 6094, array(1, vec![(0, refresh)]), Some(1.5));
    delta(s, 7600, array(0, vec![]), Some(0.));
}
fn forecast(s: &mut Stream) {
    s.schema.path(512, 62, "PrecalculatedProjectileMovement");
    s.schema
        .cache(PREDICTED, 1, &[(0, "MulticastSetPath", 2336552129)]);
    s.schema.group(
        &format!("{PREDICTED}:MulticastSetPath"),
        4,
        &[
            (0, "NetworkedProjectilePath", 2930105559),
            (1, "Timestamp", 428236735),
            (2, "248", 3297288707),
            (3, "Velocity", 3164680651),
        ],
    );
    let points = [(0., 1000.), (0.125, 1016.), (1., 1128.)]
        .into_iter()
        .enumerate()
        .map(|(i, (t, x))| {
            (
                i as u32,
                vec![
                    (1, float(t)),
                    (2, vector([x, 100., 0.])),
                    (3, vector([128., 0., 0.])),
                ],
            )
        })
        .collect();
    s.calls(
        2500,
        62,
        Some((512, PREDICTED)),
        1,
        vec![(0, layout(vec![(0, array(3, points))]))],
        false,
    );
}

fn walls(s: &mut Stream) {
    const WALL: &str = "/Game/Characters/Sprinter/S0/Ability_4/GameObject_Sprinter_4_Tunnel.GameObject_Sprinter_4_Tunnel_C";
    const SCREEN: &str = "/Game/Characters/Phoenix/S0/Ability_Q/Production/GameObject_Phoenix_Q_FlameWallManager_Production.GameObject_Phoenix_Q_FlameWallManager_Production_C";
    for (id, class, call, crc, group, t, y) in [
        (
            72,
            WALL,
            "MulticastAddTunnelPoint",
            1127608755,
            [3900929965, 1558103964, 4194281276],
            5000,
            100.,
        ),
        (
            74,
            SCREEN,
            "MulticastAddSmokeScreenPoint",
            4206074434,
            [177696787, 2794273677, 1639439377],
            5500,
            200.,
        ),
    ] {
        s.schema.cache(class, 2, &[(1, call, crc)]);
        s.schema.group(
            &format!("{class}:{call}"),
            3,
            &[
                (0, "249", group[0]),
                (1, "Translation", group[1]),
                (2, "Scale3D", group[2]),
            ],
        );
        s.open_at(t, id, class, Some([0., y, 0.]));
        for (i, x) in [(0, 0.), (1, 125.), (2, 375.)] {
            let args = layout(vec![
                (0, vector([0.; 3])),
                (1, vector([x, y, 0.])),
                (2, vector([1.; 3])),
            ]);
            s.calls(t + 125 * i, id, None, 2, vec![(1, args)], false);
        }
        s.close(t + 1250, id);
    }
}
pub fn scenario(s: &mut Stream) {
    casts(s);
    blinds(s);
    forecast(s);
    walls(s);
    smoke(s);
    ricochet(s);
}

pub fn clocks(s: &mut Stream) {
    s.schema.group(GAME, 128, &[(46, "Phase", 959494593)]);
    s.schema.cache(
        CONTROLLER,
        CONTROLLER_SLOTS,
        &[
            (21, "ClientGamePhaseBegin", 2539044092),
            (22, "ClientGamePhaseEnded", 506138309),
        ],
    );
    s.schema.group(
        "/Script/ShooterGame.AresPlayerController:ClientGamePhaseBegin",
        1,
        &[(0, "NewPhase", 3954716686)],
    );
    s.schema.group(
        "/Script/ShooterGame.AresPlayerController:ClientGamePhaseEnded",
        1,
        &[(0, "OldPhase", 3848100358)],
    );
    s.props(900, 2, vec![(46, uint(1, 8))]);
}

pub fn transition(s: &mut Stream, t: u32, old: u32, new: u32, index: u32) {
    s.calls(
        t,
        4,
        None,
        CONTROLLER_SLOTS,
        vec![(22, layout(vec![(0, uint(old, 8))]))],
        false,
    );
    if new == 6 {
        switch(s, t, index, false);
    } else {
        phase(s, t, new, index);
    }
    s.calls(
        t,
        4,
        None,
        CONTROLLER_SLOTS,
        vec![(21, layout(vec![(0, uint(new, 8))]))],
        false,
    );
}

pub fn phases(s: &mut Stream) {
    clocks(s);
    for (t, code) in [(1000, 2), (1125, 3), (2000, 4), (11000, 5)] {
        transition(s, t, code - 1, code, 0);
    }
}

// A sparse refresh needs two independently closed effects, with the new
// play before the old stop. Both plays refer to the first movement clock.
fn effects(s: &mut Stream) {
    const FX: &str = "/Script/ShooterGame.EffectManagerComponent";
    const PLAY: &str = "MulticastPlayContinuousEffect";
    const STOP: &str = "MulticastStopContinuousEffect";
    s.schema.path(514, 42, "EffectManager");
    s.schema.path(
        769,
        0,
        "/Game/Characters/Guide/S0/Ability_E/FXC_Guide_E_HawkFlash_Blinded",
    );
    s.schema.path(771, 769, "FXC_Guide_E_HawkFlash_Blinded_C");
    s.schema.group(
        "NetworkGameplayTagNodeIndex",
        256,
        &[(207, "FXC.FinalLocation", 0), (220, "FXC.EffectContext", 0)],
    );
    s.schema
        .cache(FX, 3, &[(0, PLAY, 2600637629), (2, STOP, 3464519559)]);
    s.schema.group(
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
    s.schema.group(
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
    for (t, h, id, clock) in [
        (5000, 0, 88, 5.),
        (6094, 0, 89, 5.),
        (6094, 2, 88, 5. + 141. / 128.),
        (7600, 2, 89, 6.5 + 140. / 128.),
    ] {
        let source = name("DedicatedServerWorldSourceID");
        let fields = if h == 0 {
            let point = array(
                1,
                vec![(0, vec![(7, guid(207)), (8, vector([100., 100., 25.]))])],
            );
            vec![
                (0, guid(771)),
                (1, guid(0)),
                (6, point),
                (22, vector([0.; 3])),
                (23, vector([0.; 3])),
                (24, vector([1.; 3])),
                (26, long(id)),
                (27, source),
                (28, vec![false]),
                (29, vec![false]),
                (30, guid(4)),
                (31, float(clock)),
                (32, uint(3, 3)),
            ]
        } else {
            vec![
                (0, long(id)),
                (1, source),
                (2, vec![false]),
                (3, vec![false]),
                (6, float(clock)),
            ]
        };
        s.calls(t, 42, Some((514, FX)), 3, vec![(h, layout(fields))], false);
    }
}

fn quantized(out: &mut Bits, xyz: [i32; 3]) {
    let bits = xyz
        .into_iter()
        .map(|v| 33 - (if v < 0 { !v } else { v }).leading_zeros())
        .max()
        .unwrap();
    out.bits(u64::from(bits), 6).bit(true);
    for n in xyz {
        out.bits(u64::from(n as u32), bits);
    }
}
fn flight(x: i32, v: i32) -> Bits {
    let mut data = vec![false; 4];
    quantized(&mut data, [x, 100, 200]);
    data.repeat(false, 3); // three absent rotation components
    quantized(&mut data, [v, 0, 0]);
    data
}

fn smoke(s: &mut Stream) {
    const SMOKE: &str = "/Game/Characters/Wraith/S0/Ability_4/Projectile_Wraith_4_Smoke.Projectile_Wraith_4_Smoke_C";
    const ZONE: &str =
        "/Game/Characters/Wraith/S0/Ability_4/Zone_Wraith_4_Smoke.Zone_Wraith_4_Smoke_C";
    const ITEM: &str =
        "/Game/Characters/Wraith/S0/Ability_4/Ability_Wraith_4_Smoke.Ability_Wraith_4_Smoke_C";
    const PAWN: &str = "/Game/Characters/Wraith/Wraith_PC.Wraith_PC_C";
    s.schema.group(ITEM, 14, &[OWNER, INSTIGATOR]);
    for c in [SMOKE, ZONE] {
        s.schema.group(
            c,
            14,
            &[(10, "ReplicatedMovement", 2749104612), OWNER, INSTIGATOR],
        );
    }
    s.schema
        .cache(SMOKE, 5, &[(4, "MulticastStopProjectile", 3372807587)]);
    s.open(7950, 84, PAWN);
    s.open_with(7990, 86, ITEM, None, vec![(11, guid(84)), (13, guid(84))]);
    s.open_with(
        8000,
        88,
        SMOKE,
        Some([0., 100., 200.]),
        vec![(10, flight(0, 1000)), (11, guid(86)), (13, guid(84))],
    );
    for (t, x) in [(8100, 100), (8200, 200), (8300, 300)] {
        s.props(t, 88, vec![(10, flight(x, 1000))]);
    }
    s.calls(8300, 88, None, 5, vec![(4, vec![])], false);
    s.open_with(
        9300,
        90,
        ZONE,
        Some([300., 100., 200.]),
        vec![(10, flight(300, 0)), (11, guid(88)), (13, guid(84))],
    );
    s.close(9400, 88);
    s.close(10750, 90);
}
fn ricochet(s: &mut Stream) {
    const BOLT: &str = "/Game/Characters/Hunter/S0/Ability_Q/Projectile_Hunter_Q_RevealBolt.Projectile_Hunter_Q_RevealBolt_C";
    const GUN: &str = "/Game/Characters/Hunter/S0/Ability_Q/Ability_Hunter_Q_RevealBolt_Signature.Ability_Hunter_Q_RevealBolt_Signature_C";
    const FINITE: &str = "/Script/ShooterGame.FiniteSpeedMovementComponent";
    const MANAGER: &str = "/Script/ShooterGame.LocationalEffectManagerComponent";
    const INDICATOR: &str = "/Game/Abilities/GrenadeExplodeIndicator.GrenadeExplodeIndicator_C";
    const CUE: &str = "ClientPlayOneShotEffectAtLocation";
    const MARK: &str = "MulticastTriggerExplodeIndicator";
    s.schema.path(540, 4, "LocationalEffectManager");
    s.schema.path(542, 92, "GrenadeExplodeIndicator_Bounce");
    s.schema.path(544, 92, "GrenadeExplodeIndicator_Destroy");
    s.schema.path(546, 92, "FiniteSpeedMovement");
    s.schema.path(
        791,
        0,
        "/Game/Characters/Hunter/S0/Ability_Q/FXC_Hunter_Q_SonarBoltRicochet",
    );
    s.schema.path(793, 791, "FXC_Hunter_Q_SonarBoltRicochet_C");
    s.schema.path(
        795,
        0,
        "/Game/Characters/Hunter/S0/Ability_Q/FXC_Hunter_Q_SonarBoltHit",
    );
    s.schema.path(797, 795, "FXC_Hunter_Q_SonarBoltHit_C");
    s.schema.cache(MANAGER, 3, &[(2, CUE, 4095028357)]);
    s.schema.group(
        &format!("{MANAGER}:{CUE}"),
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
    s.schema.group(GUN, 14, &[OWNER, INSTIGATOR]);
    s.schema.group(
        BOLT,
        16,
        &[
            (10, "ReplicatedMovement", 2749104612),
            OWNER,
            INSTIGATOR,
            (15, "TrailPosition", 3110715024),
        ],
    );
    s.schema
        .group(FINITE, 8, &[(7, "NumCollisions", 4158096383)]);
    s.schema.cache(INDICATOR, 1, &[(0, MARK, 370073493)]);
    s.schema.group(
        &format!("{INDICATOR}:{MARK}"),
        1,
        &[(0, "IndicatorLocation", 2537364069)],
    );
    s.schema
        .cache(BOLT, 4, &[(3, "MulticastStopProjectile", 3372807587)]);
    s.open_with(8400, 94, GUN, None, vec![(11, guid(40)), (13, guid(40))]);
    s.open_with(
        8500,
        92,
        BOLT,
        Some([0., 100., 200.]),
        vec![
            (10, flight(0, 800)),
            (11, guid(94)),
            (13, guid(40)),
            (15, vector([0., 100., 200.])),
        ],
    );
    s.props(8750, 92, vec![(10, flight(200, 800))]);
    let marker = |s: &mut Stream, t, object, x| {
        let arg = layout(vec![(0, vector([x, 100., 200.]))]);
        s.calls(t, 92, Some((object, INDICATOR)), 1, vec![(0, arg)], false);
    };
    for (t, effect, n, x, v) in [(9000, 793, 1, 400, -800), (9500, 797, 2, 0, 0)] {
        let context = array(1, vec![(0, vec![(11, guid(220)), (12, guid(92))])]);
        let cue = layout(vec![
            (0, guid(effect)),
            (1, guid(0)),
            (10, context),
            (22, vector([f64::from(x), 100., 200.])),
            (23, vec![false; 3]),
            (24, float(t as f32 / 1000.)),
        ]);
        s.calls(t, 4, Some((540, MANAGER)), 3, vec![(2, cue)], false);
        if n == 2 {
            s.calls(t, 92, None, 4, vec![(3, vec![])], false);
        }
        marker(s, t, 542, f64::from(x) + 1.);
        s.props(t, 92, vec![(10, flight(x, v))]);
        if n == 1 {
            s.props(t, 92, vec![(15, vector([400., 100., 200.]))]);
            s.props(9250, 92, vec![(10, flight(200, -800))]);
        }
        s.component(t, 92, (546, FINITE), vec![(7, uint(n, 32))]);
    }
    marker(s, 10000, 544, 0.);
    s.close(10000, 92);
}

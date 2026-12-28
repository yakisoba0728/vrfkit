//! Complete Point notifications, including nested life arrays and optional assists.
use crate::{core::*, wire::*};
use vrf_testkit::{BitWrite, life_change};

const DAMAGE: &str = "/Script/ShooterGame.DamageableComponent";
const STATS: &str = "/Script/ShooterGame.BasicCombatStatsComponent";
const SCORE: &str = "/Script/ShooterGame.PlayerScoreComponent";
const POINT: &str = "MulticastNotifyDamage_Point";
const SECTION: &str = "MulticastSectionLifeChange";
const MEMBERS: &[Member] = &[
    (0, "DamageTaken", 373546733),
    (1, "DamageDealt", 2411199848),
    (2, "bDamageKilledTarget", 1627280815),
    (3, "bAliveAfterDamage", 3523006155),
    (4, "EventInstigator", 3181839897),
    (5, "DamageCauser", 3250755477),
    (6, "DamageOrigin", 3533997598),
    (7, "EquippableUsed", 3290343956),
    (8, "DamageIconOverride", 3769672885),
    (9, "DamageType", 4169273793),
    (10, "LifeChangeEvents", 314962236),
    (11, "ChangedComponent", 1435614478),
    (12, "LifeResult", 3234979),
    (13, "DeltaLife", 3709621854),
    (14, "bAliveAfterChange", 3155865075),
    (16, "EventInstigatorPawn", 2473927862),
    (17, "DamagerPlayerState", 2682914242),
    (18, "KillCreditPlayerState", 2211868506),
    (19, "RegionalDamage", 4009348978),
    (20, "Character", 3039481810),
    (21, "NetTimestamp", 2428555334),
    (22, "RespawnNumber", 3039845814),
    (23, "LifeChangeEventIndex", 3084601965),
    (24, "VictimRespawnNumber", 3358662469),
    (25, "bEquippableUsedZoomed", 1364725577),
    (26, "bEquippableUsedInFocusMode", 2201769827),
    (27, "DamagedComponent", 187630108),
    (28, "DamagedBone", 2979173670),
    (29, "bIsWallPenetration", 269137466),
    (30, "FalloffMultiplier", 4122399917),
    (31, "DamageDirection", 1928409662),
    (32, "DamageImpactLocation", 1759610743),
    (33, "DamageImpactNormal", 3521208826),
    (34, "DamageImpactBoneRelativeLocation", 602636452),
    (35, "AssistsList", 785905880),
    (36, "AssistType", 3629164937),
    (37, "Assister", 2565130596),
    (38, "AssistingEquippableClass", 3029460868),
    (39, "AssistTag", 2025165489),
    (41, "KillsForKiller", 2119060437),
    (42, "KillsForVictim", 2146627669),
    (43, "DeathAnimMontage", 106995534),
    (44, "DeathMontageEffectOverride", 1712763745),
    (45, "DeathMontageEffectOverrideContext", 2397897524),
    (46, "DeathMontageEffectOverrideIsQueued", 2973509700),
];

pub fn init(s: &mut Stream, count: u32) {
    s.schema.cache(
        DAMAGE,
        9,
        &[(1, POINT, 457657198), (8, SECTION, 1280092974)],
    );
    s.schema.group(&format!("{DAMAGE}:{POINT}"), 48, MEMBERS);
    s.schema.group(
        &format!("{DAMAGE}:{SECTION}"),
        12,
        &[
            (0, "LifeChangeEvents", 785272984),
            (1, "ChangedComponent", 1916404200),
            (2, "LifeResult", 2548634715),
            (3, "DeltaLife", 1295195562),
            (4, "bAliveAfterChange", 68895389),
            (6, "bAliveOnServer", 4168057455),
            (7, "Character", 3546095736),
            (8, "NetTimestamp", 80663166),
            (9, "RespawnNumber", 3939115845),
            (10, "LifeChangeEventIndex", 4106646596),
        ],
    );
    s.schema.path(501, 0, "/Game/Synthetic/DmgType_Invented");
    s.schema.path(503, 501, "DmgType_Invented_C");
    s.schema
        .path(505, 0, "/Game/DamageTypesShared/DmgType_FallDamage");
    s.schema.path(507, 505, "DmgType_FallDamage_C");
    s.schema.group(
        STATS,
        5,
        &[
            (2, "AggregateKills", 1809942570),
            (3, "AggregateDeaths", 2265733878),
            (4, "AggregateAssists", 4072814933),
        ],
    );
    s.schema.group(SCORE, 3, &[(2, "Score", 2734335126)]);
    s.schema
        .group(STATE, 210, &[(37, "PlayerScoreComponent", 2775027286)]);
    for p in 0..count {
        for (base, path) in [
            (400, "DamageHandlerComponent"),
            (420, "HealthDamageSection"),
            (440, "ShieldDamageSection"),
            (460, "Mesh"),
        ] {
            s.schema.path(base + p * 2, body(p), path);
        }
        s.schema
            .path(360 + p * 2, state(p), "BasicCombatStatsComponent");
        s.schema.path(380 + p * 2, state(p), "PlayerScoreComponent");
        s.props(600, state(p), vec![(37, guid(380 + p * 2))]);
        score(s, 600, p, 0);
        s.component(
            600,
            state(p),
            (360 + p * 2, STATS),
            vec![(2, uint(0, 32)), (3, uint(0, 32)), (4, uint(0, 32))],
        );
    }
}
pub fn counter(s: &mut Stream, t: u32, p: u32, h: u32, value: u32) {
    s.component(
        t,
        state(p),
        (360 + p * 2, STATS),
        vec![(h, uint(value, 32))],
    );
}
pub fn score(s: &mut Stream, t: u32, p: u32, value: u32) {
    s.component(
        t,
        state(p),
        (380 + p * 2, SCORE),
        vec![(2, uint(value, 32))],
    );
}
fn qvec(x: u16, y: u16, z: u16) -> Bits {
    Bits::new()
        .serialized_int(80, 128)
        .u16(x)
        .u16(y)
        .u16(z)
        .clone()
}
fn normal(x: u16) -> Bits {
    Bits::new().u16(x).u16(32768).u16(32768).clone()
}
pub fn life(s: &mut Stream, t: u32, p: u32, hp: f32, armor: f32) {
    let mut a = guid(2);
    life_change(&mut a, 0, 0, 420 + p * 2, hp, hp, true);
    life_change(&mut a, 0, 1, 440 + p * 2, armor, armor, armor > 0.);
    a.int_packed(0);
    let args = layout(vec![
        (0, a),
        (6, vec![true]),
        (7, guid(body(p))),
        (8, float(t as f32 / 1000.)),
        (9, uint(1, 32)),
        (10, uint(0, 32)),
    ]);
    s.calls(
        t,
        body(p),
        Some((400 + p * 2, DAMAGE)),
        9,
        vec![(8, args)],
        false,
    );
}

pub struct Hit {
    pub dealer: u32,
    pub victim: u32,
    pub source: u32,
    pub credit: u32,
    pub fall: bool,
    pub assistant: Option<u32>,
    pub heal_assist: bool,
    pub remaining: u32,
    pub event_index: u32,
}
impl Hit {
    pub fn new(dealer: u32, victim: u32) -> Self {
        Self {
            dealer,
            victim,
            source: body(dealer),
            credit: state(dealer),
            fall: false,
            assistant: None,
            heal_assist: false,
            remaining: 0,
            event_index: 1,
        }
    }
    pub fn send(self, s: &mut Stream, t: u32) {
        let p = self.victim;
        let target = body(p);
        let lethal = self.remaining == 0;
        let amount = if lethal { 100. } else { 1. };
        let mut life = guid(1);
        life_change(
            &mut life,
            10,
            0,
            420 + p * 2,
            self.remaining as f32,
            -amount,
            !lethal,
        );
        life.int_packed(0);
        let mut args = vec![
            (0, float(amount)),
            (1, float(amount)),
            (2, vec![lethal]),
            (3, vec![!lethal]),
            (
                4,
                guid(if self.fall {
                    controller(p)
                } else if self.source == 60 {
                    4
                } else {
                    0
                }),
            ),
            (5, guid(if self.fall { 0 } else { self.source })),
            (6, qvec(100, 200, 300)),
            (7, guid(0)),
            (8, uint(0, 8)),
            (9, guid(if self.fall { 507 } else { 503 })),
            (10, life),
            (16, guid(if self.fall { target } else { self.source })),
            (17, guid(state(self.dealer))),
            (18, guid(self.credit)),
            (19, uint(1, 8)),
            (20, guid(target)),
            (21, float(t as f32 / 1000.)),
            (22, uint(1, 32)),
            (23, uint(self.event_index, 32)),
            (24, uint(1, 32)),
            (25, vec![false]),
            (26, vec![false]),
            (27, guid(460 + 2 * p)),
            (28, name("Spine")),
            (29, vec![false]),
            (30, float(1.)),
            (31, normal(65535)),
            (32, qvec(120, 100, 70)),
            (33, normal(1)),
            (34, qvec(5, 0, 3)),
        ];
        if let Some(a) = self.assistant {
            args.push((
                35,
                array(
                    1,
                    vec![(
                        0,
                        vec![
                            (36, uint(if self.heal_assist { 3 } else { 1 }, 5)),
                            (37, guid(state(a))),
                            (38, guid(0)),
                            (39, guid(if self.heal_assist { 221 } else { 65535 })),
                        ],
                    )],
                ),
            ));
        }
        args.extend([
            (41, uint(u32::from(lethal), 32)),
            (42, uint(0, 32)),
            (43, guid(0)),
            (44, guid(0)),
            (45, guid(0)),
            (46, vec![false]),
        ]);
        s.calls(
            t,
            target,
            Some((400 + 2 * p, DAMAGE)),
            9,
            vec![(1, layout(args))],
            false,
        );
    }
}

pub fn scenario(s: &mut Stream, case: &str) {
    let lag = case != "s2";
    init(s, 6);
    identities(s);
    declarations(s);
    for p in 0..6 {
        life(s, 1500, p, 100., 0.);
    }
    if case == "reuse" {
        // One delayed lethal point and one KillData element each have two
        // eligible native deaths. Neither death may consume that point.
        s.event(3000, "characterDeath", 8, &[40, 46], "CharacterDeath");
        revive(s, 3010, 24, 26);
        reset(s, 3011, 46, 300.);
        s.event(3020, "characterDeath", 8, &[40, 46], "CharacterDeath");
        Hit::new(0, 3).send(s, 3040);
        record(s, 3040, 0, 0, 3, None, false);
        // A physical same-person contact is distinct from an enemy kill.
        Hit::new(4, 4).send(s, 4000);
        s.event(4000, "characterDeath", 8, &[48, 48], "CharacterDeath");
        // Cosmetic position attachment uses a symmetric 100 ms window,
        // separate from the strict forward KillData clock.
        for (i, offset) in [100i32, 101, -100, -101].into_iter().enumerate() {
            let t = 5000 + i as u32 * 1000;
            if i > 0 {
                revive(s, t - 300, 24, 30);
                reset(s, t - 299, 50, 500.);
            }
            let at = t.checked_add_signed(offset).unwrap();
            Hit {
                event_index: i as u32 + 1,
                ..Hit::new(1, 5)
            }
            .send(s, at);
            record(s, at, 1, i as u32, 5, None, false);
            s.event(t, "characterDeath", 8, &[42, 50], "CharacterDeath");
        }
        return;
    }
    for (i, offset) in [0i32, 50, 51, -50, -51].into_iter().enumerate() {
        if case == "duel" && i == 2 {
            return;
        }
        let t = 3000 + i as u32 * 1000;
        if i > 0 {
            revive(s, t - 300, 24, 26);
            reset(s, t - 299, 46, 300.);
        }
        let at = t.checked_add_signed(offset).unwrap();
        let mut hit = Hit::new(0, 3);
        hit.event_index = i as u32 + 1;
        hit.fall = !lag;
        hit.assistant = Some(1);
        hit.send(s, at);
        record(s, at, 0, i as u32, 3, Some(1), !lag);
        counter(s, at, 0, 2, i as u32 + 1);
        counter(s, at, 3, 3, i as u32 + 1);
        counter(s, at, 1, 4, i as u32 + 1);
        s.event(
            t,
            "characterDeath",
            8,
            &[if lag { 40 } else { 46 }, 46],
            "CharacterDeath",
        );
    }
    if lag {
        return;
    }
    const PROXY: &str = "/Game/Characters/Guide/S0/Ability_Q/Pawn_Guide_Q_PossessableScout.Pawn_Guide_Q_PossessableScout_C";
    s.schema.group(
        PROXY,
        15,
        &[
            (11, "Owner", 1022089157),
            (13, "Instigator", 220456479),
            (14, "PlayerState", 3964024390),
        ],
    );
    s.open(7200, 60, PROXY);
    s.props(
        7300,
        60,
        vec![(11, guid(4)), (13, guid(40)), (14, guid(20))],
    );
    Hit {
        source: 60,
        assistant: Some(1),
        heal_assist: true,
        ..Hit::new(0, 4)
    }
    .send(s, 7500);
    record(s, 7500, 0, 5, 4, Some(1), false);
    conflict(s);
    counter(s, 7500, 1, 4, 6);
    score(s, 7500, 1, 25);
    s.event(7500, "characterDeath", 8, &[60, 48], "CharacterDeath");
    counter(s, 7500, 0, 2, 6);
    counter(s, 7500, 4, 3, 1);
    Hit::new(5, 0).send(s, 8000);
    s.event(8000, "characterDeath", 8, &[50, 40], "CharacterDeath");
    counter(s, 8000, 5, 2, 1);
    counter(s, 8000, 0, 3, 1);
    record(s, 8000, 5, 0, 0, None, false);
    Hit::new(0, 5).send(s, 8500);
    s.event(8500, "characterDeath", 8, &[40, 50], "CharacterDeath");
    counter(s, 8500, 0, 2, 7);
    counter(s, 8500, 5, 3, 1);
    record(s, 8500, 0, 6, 5, None, false);
    s.component(
        8510,
        20,
        (480, KILLS),
        vec![(2, array(7, vec![(6, vec![(15, vec![true])])]))],
    );
    // Friendly fall: one death increment and no kill credit counter.
    Hit {
        fall: true,
        ..Hit::new(1, 2)
    }
    .send(s, 9000);
    counter(s, 9000, 2, 3, 1);
    s.event(9000, "characterDeath", 8, &[44, 44], "CharacterDeath");
    revive(s, 9400, 22, 26);
    reset(s, 9401, 46, 300.);
    Hit {
        credit: state(2),
        ..Hit::new(1, 3)
    }
    .send(s, 9500);
    s.event(9500, "characterDeath", 8, &[42, 46], "CharacterDeath");
    counter(s, 9500, 2, 2, 1);
    counter(s, 9500, 3, 3, 6);
    record(s, 9500, 2, 0, 3, None, false);
    revive(s, 9800, 20, 28);
    reset(s, 9801, 48, 400.);
    reset(s, 10000, 48, 400.);
    for t in [9990, 10010] {
        Hit::new(1, 4).send(s, t);
    }
    s.event(10000, "characterDeath", 8, &[42, 48], "CharacterDeath");
    record(s, 10000, 1, 0, 4, None, false);
    record(s, 10010, 1, 1, 4, None, false);
}

const KILLS: &str = "/Script/ShooterGame.PlayerMatchStatsComponent";
fn declarations(s: &mut Stream) {
    s.schema.group(
        "NetworkGameplayTagNodeIndex",
        256,
        &[(221, "Assist.Heal", 0)],
    );
    s.schema.group(
        KILLS,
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
    s.schema.path(511, 0, "/Game/Synthetic/Marker");
    s.schema.path(513, 511, "Marker_C");
}
fn controller(p: u32) -> u32 {
    [4, 6, 64, 66, 68, 70][p as usize]
}
fn identities(s: &mut Stream) {
    let owner = (11, "Owner", 1022089157);
    s.schema
        .group(STATE, 210, &[owner, (20, "UniqueId", 1496955607)]);
    s.schema.group(HERO, 200, &[owner]);
    s.schema.group(INFO, 60, &[owner]);
    for p in 1..6 {
        s.open(650, controller(p), CONTROLLER);
    }
    s.props(700, 8, vec![(11, guid(6))]);
    for p in 0..6 {
        let mut fields = vec![(11, guid(controller(p)))];
        s.props(700, body(p), vec![(11, guid(controller(p)))]);
        fields.push((
            20,
            Bits::new()
                .u8(0xf8)
                .fstring("Riot")
                .fstring(&subject(p))
                .clone(),
        ));
        s.props(700, state(p), fields);
        s.schema
            .path(480 + 2 * p, state(p), "PlayerMatchStatsComponent");
    }
}
fn record(
    s: &mut Stream,
    t: u32,
    p: u32,
    index: u32,
    victim: u32,
    assistant: Option<u32>,
    fall: bool,
) {
    let mut fields = vec![
        (3, guid(state(victim))),
        (4, guid(513)),
        (5, vec![true].u32(0).clone()),
    ];
    if let Some(a) = assistant {
        fields.push((6, array(1, vec![(0, vec![(7, guid(state(a)))])])));
    }
    fields.extend([
        (9, guid(if fall { 507 } else { 503 })),
        (10, float(100.)),
        (11, uint(1, 8)),
        (12, float(t as f32 / 1000.)),
        (13, float((t - 2000) as f32 / 1000.)),
        (14, uint(0, 32)),
        (15, vec![false]),
    ]);
    s.component(
        t,
        state(p),
        (480 + 2 * p, KILLS),
        vec![(2, array(index + 1, vec![(index, fields)]))],
    );
}
fn conflict(s: &mut Stream) {
    s.schema.group(
        REPORT,
        32,
        &[
            (3, "RoundNum", 1435409732),
            (5, "RoundNumber", 3499351576),
            (23, "AssistType", 1378464178),
            (24, "ParticipantsKillerState", 880819593),
        ],
    );
    let fields = vec![
        (11, Bits::new().fstring(&subject(4)).clone()),
        (12, name("Blue")),
        (23, uint(4, 5)),
        (24, guid(state(0))),
    ];
    let reports = array(
        1,
        vec![(0, vec![(5, uint(0, 32)), (10, array(6, vec![(4, fields)]))])],
    );
    s.component(
        7500,
        8,
        (304, REPORT),
        vec![(2, array(1, vec![(0, vec![(3, uint(0, 32)), (4, reports)])]))],
    );
}

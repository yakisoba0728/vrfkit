#![forbid(unsafe_code)]
//! Fixed 13.11 parameter slots. Empty names represent holes in the layout.
use crate::scene::{Scene, body, name, player, subcall, word};
use vrf_testkit::{
    BitBuf, BitWrite,
    event::EventKind,
    life_change,
    replication::{float, guid, uint},
};

const HANDLER: &str = "/Script/ShooterGame.DamageableComponent";
const POINT: &str = "MulticastNotifyDamage_Point";
const LIFE: &str = "MulticastSectionLifeChange";
const DAMAGE_ARGS: &[(&str, u32)] = &[
    ("DamageTaken", 373546733),
    ("DamageDealt", 2411199848),
    ("bDamageKilledTarget", 1627280815),
    ("bAliveAfterDamage", 3523006155),
    ("EventInstigator", 3181839897),
    ("DamageCauser", 3250755477),
    ("DamageOrigin", 3533997598),
    ("EquippableUsed", 3290343956),
    ("DamageIconOverride", 3769672885),
    ("DamageType", 4169273793),
    ("LifeChangeEvents", 314962236),
    ("ChangedComponent", 1435614478),
    ("LifeResult", 3234979),
    ("DeltaLife", 3709621854),
    ("bAliveAfterChange", 3155865075),
    ("", 0),
    ("EventInstigatorPawn", 2473927862),
    ("DamagerPlayerState", 2682914242),
    ("KillCreditPlayerState", 2211868506),
    ("RegionalDamage", 4009348978),
    ("Character", 3039481810),
    ("NetTimestamp", 2428555334),
    ("RespawnNumber", 3039845814),
    ("LifeChangeEventIndex", 3084601965),
    ("VictimRespawnNumber", 3358662469),
    ("bEquippableUsedZoomed", 1364725577),
    ("bEquippableUsedInFocusMode", 2201769827),
    ("DamagedComponent", 187630108),
    ("DamagedBone", 2979173670),
    ("bIsWallPenetration", 269137466),
    ("FalloffMultiplier", 4122399917),
    ("DamageDirection", 1928409662),
    ("DamageImpactLocation", 1759610743),
    ("DamageImpactNormal", 3521208826),
    ("DamageImpactBoneRelativeLocation", 602636452),
    ("AssistsList", 785905880),
    ("AssistType", 3629164937),
    ("Assister", 2565130596),
    ("AssistingEquippableClass", 3029460868),
    ("AssistTag", 2025165489),
    ("", 0),
    ("KillsForKiller", 2119060437),
    ("KillsForVictim", 2146627669),
    ("DeathAnimMontage", 106995534),
    ("DeathMontageEffectOverride", 1712763745),
    ("DeathMontageEffectOverrideContext", 2397897524),
    ("DeathMontageEffectOverrideIsQueued", 2973509700),
];

fn location(coords: [u16; 3]) -> BitBuf {
    let mut bits = vec![];
    bits.serialized_int(80, 128);
    for v in coords {
        bits.u16(v);
    }
    bits
}
fn normal(axis: u16) -> BitBuf {
    let mut bits = vec![];
    bits.u16(axis).u16(32768).u16(32768);
    bits
}

impl Scene {
    pub fn combat_schema(&mut self, count: u32) {
        self.path(15, 0, HANDLER);
        self.path(501, 0, "/Game/Synthetic/DmgType_Test");
        self.path(503, 501, "DmgType_Test_C");
        self.cache(HANDLER, 9, &[(1, POINT, 457657198), (8, LIFE, 1280092974)]);
        let fields: Vec<_> = DAMAGE_ARGS
            .iter()
            .enumerate()
            .filter(|(_, x)| !x.0.is_empty())
            .map(|(i, &(label, crc))| (i as u32, label, crc))
            .collect();
        self.declare(&format!("{HANDLER}:{POINT}"), 48, &fields);
        self.declare(
            &format!("{HANDLER}:{LIFE}"),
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
        for slot in 0..count {
            for (base, label) in [
                (400, "DamageHandlerComponent"),
                (420, "HealthDamageSection"),
                (440, "ShieldDamageSection"),
                (460, "Mesh"),
            ] {
                self.path(base + 2 * slot, body(slot), label);
            }
        }
    }
    pub fn restore(&mut self, ms: u32, slot: u32) {
        let mut sections = guid(2);
        for (i, amount) in [100., 0.].into_iter().enumerate() {
            life_change(
                &mut sections,
                0,
                i as u32,
                420 + 20 * i as u32 + 2 * slot,
                amount,
                amount,
                amount > 0.,
            );
        }
        sections.int_packed(0);
        let args = vec![
            (0, sections),
            (6, vec![true]),
            (7, guid(body(slot))),
            (8, float(ms as f32 / 1000.)),
            (9, word(1)),
            (10, word(0)),
        ];
        self.component(
            ms,
            body(slot),
            400 + slot * 2,
            15,
            false,
            subcall(8, 9, args),
        );
    }
    pub fn damage(
        &mut self,
        ms: u32,
        source: u32,
        target: u32,
        index: u32,
        lethal: bool,
        impact_at: [u16; 3],
    ) {
        let amount = if lethal { 100. } else { 1. };
        let mut sections = guid(1);
        let remaining = if lethal { 0. } else { 100. - index as f32 };
        life_change(
            &mut sections,
            10,
            0,
            420 + 2 * target,
            remaining,
            -amount,
            !lethal,
        );
        sections.int_packed(0);
        let attack = guid(body(source));
        let credit = guid(player(source));
        let mut fields = vec![
            (0, float(amount)),
            (1, float(amount)),
            (2, vec![lethal]),
            (3, vec![!lethal]),
            (4, guid(0)),
            (5, attack.clone()),
            (6, location([220, 110, 40])),
            (7, guid(0)),
            (8, uint(0, 8)),
            (9, guid(503)),
            (10, sections),
            (16, attack),
            (17, credit.clone()),
            (18, credit),
            (19, uint(1, 8)),
            (20, guid(body(target))),
            (21, float(ms as f32 / 1000.)),
            (22, word(1)),
            (23, word(index)),
            (24, word(1)),
        ];
        let impact = [
            vec![false],
            vec![false],
            guid(460 + 2 * target),
            name("Spine"),
            vec![false],
            float(1.),
            normal(65535),
            location(impact_at),
            normal(1),
            location([0, 2, 4]),
        ];
        fields.extend((25..).zip(impact));
        fields.extend((41..).zip([
            word(lethal.into()),
            word(0),
            guid(0),
            guid(0),
            guid(0),
            vec![false],
        ]));
        self.component(
            ms,
            body(target),
            400 + 2 * target,
            15,
            false,
            subcall(1, 9, fields),
        );
    }
    pub fn combat(&mut self, case: &str) {
        self.combat_schema(6);
        for p in 0..6 {
            self.restore(1500, p);
        }
        let returns: &[(u32, u32)] = match case {
            "reuse" => &[(3010, 3), (5700, 5), (6700, 5), (7700, 5)],
            "duel" => &[(3700, 3)],
            "lag" => &[(3700, 3), (4700, 3), (5700, 3), (6700, 3)],
            _ => &[
                (3700, 3),
                (4700, 3),
                (5700, 3),
                (6700, 3),
                (9400, 3),
                (9800, 4),
            ],
        };
        for &(ms, slot) in returns {
            self.resurrect(ms, 24, player(slot));
            self.reset(ms + 1, body(slot), 100. * slot as f64);
        }
        if case == "s2" {
            self.reset(10000, 48, 400.);
        }
        let offsets: &[i32] = match case {
            "duel" => &[0, 50],
            "reuse" => &[0, 20, 0, 100, 101, -100, -101],
            "lag" => &[0, 50, 51, -50, -51],
            _ => &[0, 50, 51, -50, -51, 0, 0, 0, 0, 0, -10],
        };
        for (i, delta) in offsets.iter().enumerate() {
            let ms = [
                3000, 4000, 5000, 6000, 7000, 7500, 8000, 8500, 9000, 9500, 10000,
            ][i];
            let (when, from, to) = match (case, i) {
                ("reuse", 0) => (3000, 0, 3),
                ("reuse", 1) => (3020, 0, 3),
                ("reuse", 2) => (4000, 4, 4),
                ("reuse", n) => (2000 + 1000 * n as u32, 1, 5),
                (_, 0..=4) => (ms, 0, 3),
                (_, 5) => (ms, 0, 4),
                (_, 6) => (ms, 5, 0),
                (_, 7) => (ms, 0, 5),
                (_, 8) => (ms, 2, 2),
                (_, 9) => (ms, 1, 3),
                _ => (ms, 1, 4),
            };
            self.events.push((
                when,
                EventKind::CharacterDeath {
                    instigator: body(from),
                    victim: body(to),
                },
            ));
            if case == "reuse" && i == 0 {
                continue;
            }
            self.damage(
                when.checked_add_signed(*delta).unwrap(),
                from,
                to,
                i as u32 + 1,
                true,
                [12, 3, 8],
            );
        }
        if case == "s2" {
            self.damage(10010, 1, 4, 12, true, [12, 3, 8]);
        }
    }
}

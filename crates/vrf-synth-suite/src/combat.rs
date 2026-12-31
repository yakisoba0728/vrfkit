#![forbid(unsafe_code)]
//! Fixed 13.11 parameter slots. Empty names represent holes in the layout.
mod ledger;
mod scenarios;

use crate::scene::{Scene, body, name, player, subcall, word};
use vrf_testkit::{
    BitBuf, BitWrite, life_change,
    replication::{dense, float, guid, uint},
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

#[derive(Clone, Copy)]
enum Origin {
    Direct,
    Fall,
    Scout,
}

#[derive(Clone, Copy)]
enum Assist {
    Damage(u32),
    Heal(u32),
}

/// The dealer, physical source and player credited by the ledger can
/// differ. Keep the independently transmitted claims separate.
#[derive(Clone, Copy)]
struct Point {
    source: u32,
    target: u32,
    credited: u32,
    origin: Origin,
    assist: Option<Assist>,
    index: u32,
}

impl Point {
    fn direct(source: u32, target: u32) -> Self {
        Self {
            source,
            target,
            credited: source,
            origin: Origin::Direct,
            assist: None,
            index: 1,
        }
    }
    fn damage_type(self) -> u32 {
        if matches!(self.origin, Origin::Fall) {
            507
        } else {
            503
        }
    }
    fn pawn(self) -> u32 {
        match self.origin {
            Origin::Direct => body(self.source),
            Origin::Fall => body(self.target),
            Origin::Scout => 60,
        }
    }
}

const CONTROLLERS: [u32; 6] = [4, 6, 64, 66, 68, 70];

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
        self.archetype(
            507,
            "/Game/DamageTypesShared/DmgType_FallDamage.DmgType_FallDamage_C",
        );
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
    pub fn chip_damage(&mut self, ms: u32, source: u32, target: u32, index: u32) {
        let hit = Point {
            index,
            ..Point::direct(source, target)
        };
        self.damage(ms, hit, false);
    }
    fn damage(&mut self, ms: u32, hit: Point, lethal: bool) {
        let Point {
            source,
            target,
            index,
            ..
        } = hit;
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
        let (instigator, causer) = match hit.origin {
            Origin::Direct => (0, hit.pawn()),
            Origin::Fall => (CONTROLLERS[target as usize], 0),
            Origin::Scout => (CONTROLLERS[source as usize], hit.pawn()),
        };
        let mut fields = vec![
            (0, float(amount)),
            (1, float(amount)),
            (2, vec![lethal]),
            (3, vec![!lethal]),
            (4, guid(instigator)),
            (5, guid(causer)),
            (6, location([100, 200, 300])),
            (7, guid(0)),
            (8, uint(0, 8)),
            (9, guid(hit.damage_type())),
            (10, sections),
            (16, guid(hit.pawn())),
            (17, guid(player(source))),
            (18, guid(player(hit.credited))),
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
            location([120, 100, 70]),
            normal(1),
            location([5, 0, 3]),
        ];
        fields.extend((25..).zip(impact));
        if let Some(assist) = hit.assist {
            let (kind, slot, tag) = match assist {
                Assist::Damage(p) => (1, p, 65535),
                Assist::Heal(p) => (3, p, 221),
            };
            fields.push((
                35,
                dense(&[vec![
                    (36, uint(kind, 5)),
                    (37, guid(player(slot))),
                    (38, guid(0)),
                    (39, guid(tag)),
                ]]),
            ));
        }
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
}

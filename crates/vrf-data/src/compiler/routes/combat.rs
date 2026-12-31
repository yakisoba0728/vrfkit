//! Damage, restoration, armor, temporary-death and downed calls. Parameter
//! names recur across calls with different inherited compatible checksums.

use super::*;

const HANDLER: Group = Exact("/Script/ShooterGame.DamageableComponent_ClassNetCache");

fn life(p: &mut Plan, route: Route, group: Group, h: u32, optional: bool) {
    let crc = match route {
        DamagePoint => [314962236, 1435614478, 3234979, 3709621854, 3155865075],
        DamageBase => [771135212, 1477578271, 1537455328, 4098809706, 3883502598],
        SectionLifeChange => [785272984, 1916404200, 2548634715, 1295195562, 68895389],
        Heal | OverhealDecay => [163390906, 432306714, 1180204994, 3211876783, 2136162893],
        TemporaryDeathPoint | DownedPoint => {
            [1586954979, 2985638132, 2384793873, 1890135745, 592661714]
        }
        TemporaryDeathBase | DownedBase => {
            [3810534704, 3104845624, 3993067715, 3252486140, 3294617829]
        }
        _ => unreachable!(),
    };
    let name = if matches!(route, Heal | OverhealDecay) {
        "LifeChangeBySection"
    } else {
        "LifeChangeEvents"
    };
    p.add(group, Parameter, h, &[(name, crc[0])], optional);
    p.add(
        group,
        Member,
        h + 1,
        &[
            ("ChangedComponent", crc[1]),
            ("LifeResult", crc[2]),
            ("DeltaLife", crc[3]),
            ("bAliveAfterChange", crc[4]),
        ],
        optional,
    );
}

fn notifications(route: Route, v: &str) -> Option<Plan> {
    let allow_two = match (route, v) {
        (TemporaryDeathBase, "13.01" | "13.04" | "13.05" | "13.11") => false,
        (TemporaryDeathPoint, "11.11" | "13.01" | "13.02" | "13.04" | "13.05" | "13.11") => true,
        (
            TemporaryDeathPoint,
            "11.10" | "12.00" | "12.01" | "12.02" | "12.03" | "12.04" | "12.05" | "12.07" | "12.08"
            | "12.09" | "13.06" | "13.08" | "13.10" | "china-13.11",
        ) => false,
        (DownedBase, "13.02") | (DownedPoint, "13.04" | "13.11") => false,
        (DownedPoint, "13.02" | "13.05" | "13.06" | "13.10") => true,
        _ => return None,
    };
    let mut p = Plan::named(if allow_two { "two_or_three" } else { "three" });
    let (slot, name, crc, path) = match route {
        TemporaryDeathBase => (
            21,
            "MulticastReceivePlayerTemporaryDeathEvent_Base",
            3867273617,
            "/Script/ShooterGame.ShooterGameState:MulticastReceivePlayerTemporaryDeathEvent_Base",
        ),
        TemporaryDeathPoint => (
            22,
            "MulticastReceivePlayerTemporaryDeathEvent_Point",
            2563080754,
            "/Script/ShooterGame.ShooterGameState:MulticastReceivePlayerTemporaryDeathEvent_Point",
        ),
        DownedBase => (
            0,
            "MulticastReceivePlayerDownedEvent_Base",
            1184978359,
            "/Script/ShooterGame.LifeStateEventsComponent:MulticastReceivePlayerDownedEvent_Base",
        ),
        DownedPoint => (
            1,
            "MulticastReceivePlayerDownedEvent_Point",
            2458579694,
            "/Script/ShooterGame.LifeStateEventsComponent:MulticastReceivePlayerDownedEvent_Point",
        ),
        _ => unreachable!(),
    };
    if matches!(route, DownedBase | DownedPoint) {
        p.field(
            Exact("/Script/ShooterGame.LifeStateEventsComponent_ClassNetCache"),
            Function,
            slot,
            (name, crc),
        );
    } else {
        if route == TemporaryDeathPoint
            && matches!(v, "13.01" | "13.02" | "13.04" | "13.05" | "13.10" | "13.11")
        {
            p.choice = 1;
            p.field(SWIFT_CNC, Function, slot, (name, crc));
            p.choice = 2;
        }
        p.field(BOMB_CNC, Function, slot, (name, crc));
        p.choice = 0;
    }
    life(
        &mut p,
        route,
        Exact(path),
        if v >= "13.10" { 12 } else { 11 },
        false,
    );
    Some(p)
}

fn armor(route: Route) -> Plan {
    let receiver = Exact(
        "/Game/Gear/BasicArmorAttachedDamageSection.BasicArmorAttachedDamageSection_C_ClassNetCache",
    );
    let mut p = Plan::named("standard");
    match route {
        ArmorClearOwner => p.field(
            receiver,
            Function,
            0,
            ("MulticastClearDamageOwner", 3028079814),
        ),
        ArmorSetOwner => {
            p.field(
                receiver,
                Function,
                1,
                ("MulticastSetNewDamageOwner", 3554924304),
            );
            p.field(
                Exact(
                    "/Script/ShooterGame.AttachedDamageSectionComponent:MulticastSetNewDamageOwner",
                ),
                Parameter,
                0,
                ("NewDamageOwner", 860202361),
            );
        }
        ArmorSetLife => {
            p.field(receiver, Function, 2, ("MulticastNotifySetLife", 34054743));
            let group = Exact("/Script/ShooterGame.DamageSectionComponent:MulticastNotifySetLife");
            p.watch(group, Parameter, 0, &[("NewLife", 483411744)]);
            p.field(group, Parameter, 1, ("bNewAlive", 3653658445));
        }
        _ => unreachable!(),
    }
    p
}

fn restore(route: Route, v: &str) -> Option<Plan> {
    let mut p = Plan::named("standard");
    let start = if v <= "12.00" { 3 } else { 6 };
    p.group(HANDLER, Some(start + 3), &[]);
    if route == SectionLifeChange {
        let args = Exact("/Script/ShooterGame.DamageableComponent:MulticastSectionLifeChange");
        p.group(args, Some(12), &[]);
        p.field(
            HANDLER,
            Function,
            start + 2,
            ("MulticastSectionLifeChange", 1280092974),
        );
        life(&mut p, route, args, 0, false);
        p.fields(
            args,
            Parameter,
            6,
            &[
                ("bAliveOnServer", 4168057455),
                ("Character", 3546095736),
                ("NetTimestamp", 80663166),
                ("RespawnNumber", 3939115845),
                ("LifeChangeEventIndex", 4106646596),
            ],
        );
    } else {
        let decay = route == OverhealDecay;
        let args = if decay {
            if v < "11.11" {
                return None;
            }
            p.field(
                HANDLER,
                Function,
                start + 1,
                ("MulticastNotifyOverhealDecay", 1072798296),
            );
            Exact("/Script/ShooterGame.DamageableComponent:MulticastNotifyOverhealDecay")
        } else {
            p.field(HANDLER, Function, start, ("MulticastNotifyHeal", 791426194));
            Exact("/Script/ShooterGame.DamageableComponent:MulticastNotifyHeal")
        };
        p.group(args, Some(11), &[]);
        p.field(
            args,
            Parameter,
            0,
            if decay {
                ("DecayApplied", 1863096949)
            } else {
                ("HealTaken", 1894010429)
            },
        );
        life(&mut p, route, args, 1, false);
        let placed = !decay && !matches!(v, "11.08" | "12.07" | "12.08" | "12.09" | "13.09");
        let phoenix = !decay
            && matches!(
                v,
                "11.07"
                    | "11.08"
                    | "11.09"
                    | "11.10"
                    | "12.01"
                    | "12.03"
                    | "12.09"
                    | "13.01"
                    | "13.02"
                    | "13.04"
                    | "13.05"
                    | "13.10"
                    | "13.11"
            );
        let grenadier = !decay
            && matches!(
                v,
                "12.03" | "12.07" | "13.01" | "13.02" | "13.04" | "13.05" | "13.10" | "13.11"
            );
        p.profile = match (placed, phoenix, grenadier) {
            (true, true, true) => "placed_phoenix_grenadier",
            (true, true, false) => "placed_phoenix",
            (true, false, false) => "placed",
            (false, true, false) => "phoenix",
            (false, false, true) => "grenadier",
            (false, false, false) => "standard",
            _ => unreachable!(),
        };
        p.add(
            args,
            Parameter,
            7,
            &[
                ("EventInstigator", 3087885251),
                ("EventInstigatorPawn", 3901949544),
            ],
            placed || grenadier,
        );
        let causer = if decay {
            ("DecayCauser", 3648603088)
        } else {
            ("HealCauser", 546618027)
        };
        p.add(
            args,
            Parameter,
            9,
            &[causer],
            placed || grenadier || phoenix,
        );
    }
    Some(p)
}

pub(super) fn plan(route: Route, ctx: Context) -> Option<Plan> {
    match route {
        ArmorClearOwner | ArmorSetOwner | ArmorSetLife => Some(armor(route)),
        DamageBase | DamagePoint => Some(damage(route, ctx.build)),
        Heal | OverhealDecay | SectionLifeChange => restore(route, ctx.version),
        _ => notifications(route, ctx.version),
    }
}

fn damage(route: Route, build: BuildId) -> Plan {
    use crate::versions::AssistFields;
    let v = build.version();
    let layout = build
        .damage_assists()
        .expect("requires character declarations");
    let point = route == DamagePoint;
    let icon = v >= "13.10";
    let credit = v >= "13.01";
    let h = 9 + u32::from(icon);
    let post = h + 6;
    let region = post + 2 + u32::from(credit);
    let parent = if point { layout.point } else { layout.base };
    let count = layout.member_count();
    let profile = match layout.fields {
        AssistFields::Player => "player",
        AssistFields::Instance => "instance",
        AssistFields::Class => "class",
        AssistFields::Tagged if icon => "tagged_icon",
        AssistFields::Tagged if credit => "tagged_credit",
        AssistFields::Tagged => "tagged",
    };
    let mut p = Plan::named(profile);
    let group = if point {
        p.field(
            HANDLER,
            Function,
            1,
            ("MulticastNotifyDamage_Point", 457657198),
        );
        Exact("/Script/ShooterGame.DamageableComponent:MulticastNotifyDamage_Point")
    } else {
        p.field(
            HANDLER,
            Function,
            0,
            ("MulticastNotifyDamage_Base", 3601293819),
        );
        Exact("/Script/ShooterGame.DamageableComponent:MulticastNotifyDamage_Base")
    };
    let sig = |name, base_crc, point_crc| (name, if point { point_crc } else { base_crc });
    p.group(HANDLER, Some(if v <= "12.00" { 6 } else { 9 }), &[]);
    p.group(group, Some(parent + count + 9), &[]);
    p.fields(
        group,
        Parameter,
        0,
        &[
            sig("DamageTaken", 2316259323, 373546733),
            sig("DamageDealt", 335244414, 2411199848),
            sig("bDamageKilledTarget", 1228896670, 1627280815),
            sig("bAliveAfterDamage", 1964615831, 3523006155),
            sig("EventInstigator", 1154088297, 3181839897),
            sig("DamageCauser", 2455349017, 3250755477),
            sig("DamageOrigin", 1801693496, 3533997598),
            sig("EquippableUsed", 3217918666, 3290343956),
        ],
    );
    if icon {
        p.field(
            group,
            Parameter,
            8,
            sig("DamageIconOverride", 434003909, 3769672885),
        );
    }
    p.field(
        group,
        Parameter,
        h - 1,
        sig("DamageType", 2026678879, 4169273793),
    );
    life(&mut p, route, group, h, true);
    p.fields(
        group,
        Parameter,
        post,
        &[
            sig("EventInstigatorPawn", 3295323353, 2473927862),
            sig("DamagerPlayerState", 2156436059, 2682914242),
        ],
    );
    if credit {
        p.field(
            group,
            Parameter,
            post + 2,
            sig("KillCreditPlayerState", 2653195176, 2211868506),
        );
    }
    p.fields(
        group,
        Parameter,
        region,
        &[
            sig("RegionalDamage", 1857516780, 4009348978),
            sig("Character", 1975676705, 3039481810),
            sig("NetTimestamp", 3459000585, 2428555334),
            sig("RespawnNumber", 2991234449, 3039845814),
            sig("LifeChangeEventIndex", 3814972267, 3084601965),
            sig("VictimRespawnNumber", 564281702, 3358662469),
            sig("bEquippableUsedZoomed", 105352998, 1364725577),
            sig("bEquippableUsedInFocusMode", 4176443325, 2201769827),
        ],
    );
    if point {
        p.fields(
            group,
            Parameter,
            region + 8,
            &[
                ("DamagedComponent", 187630108),
                ("DamagedBone", 2979173670),
                ("bIsWallPenetration", 269137466),
                ("FalloffMultiplier", 4122399917),
                ("DamageDirection", 1928409662),
                ("DamageImpactLocation", 1759610743),
                ("DamageImpactNormal", 3521208826),
                ("DamageImpactBoneRelativeLocation", 602636452),
            ],
        );
    }
    if point || layout.base_measured {
        p.watch(group, Parameter, parent, &[("AssistsList", 785905880)]);
        p.watch(
            group,
            Member,
            parent + 1,
            &[("AssistType", 3629164937), ("Assister", 2565130596)],
        );
        if count >= 3 {
            let equipment = if layout.fields == AssistFields::Instance {
                ("AssistingEquippable", 1085356819)
            } else {
                ("AssistingEquippableClass", 3029460868)
            };
            p.watch(group, Member, parent + 3, &[equipment]);
        }
        if count == 4 {
            p.watch(group, Member, parent + 4, &[("AssistTag", 2025165489)]);
        }
    }
    p.fields(
        group,
        Parameter,
        parent + count + 2,
        &[
            ("KillsForKiller", 2119060437),
            ("KillsForVictim", 2146627669),
            ("DeathAnimMontage", 106995534),
            ("DeathMontageEffectOverride", 1712763745),
            ("DeathMontageEffectOverrideContext", 2397897524),
            ("DeathMontageEffectOverrideIsQueued", 2973509700),
        ],
    );
    p
}

//! Game-state arrays, projectiles, transition context, recon and Rift.

use super::*;

fn rounds(ctx: Context) -> Plan {
    let layout = ctx.build.rounds();
    let h = layout.parent;
    let expanded = layout.expanded;
    let mut p = Plan::named(match (expanded, ctx.characters) {
        (true, _) => "teams",
        (false, true) => "standard",
        (false, false) => "without_lists",
    });
    for (choice, group) in [(1, Exact(BOMB)), (2, Exact(SWIFT))] {
        p.choice = choice;
        p.field(group, Property, h, ("RoundResults", 1690573007));
        if expanded {
            p.field(group, Member, h + 1, ("WinningTeamMode", 3386225255));
        }
        p.fields(
            group,
            Member,
            h + 1 + u32::from(expanded),
            &[("WinningTeam", 1483079871), ("WinningTeamRole", 1956960439)],
        );
        if expanded {
            p.fields(
                group,
                Member,
                h + 4,
                &[
                    ("TeamResults", 2407415955),
                    ("TeamName", 1611505282),
                    ("TeamNumber", 2649477442),
                    ("TeamRole", 2303278884),
                    ("TeamOutcome", 188413519),
                ],
            );
        }
        let result = h + if expanded { 10 } else { 3 };
        p.field(group, Member, result, ("RoundResult", 933158172));
        if ctx.characters {
            p.watch(
                group,
                Member,
                result + 1,
                &[
                    ("EliminatedTeams", 2026293610),
                    ("EliminatedTeams", 2200299280),
                ],
            );
        }
    }
    p
}

macro_rules! trip {
    ($key:literal, $suffix:literal, $tail:literal) => {
        Exact(concat!(
            "/Game/Characters/Gumshoe/S0/Ability_",
            $key,
            "/GameObject_Gumshoe_",
            $key,
            "_TripWire",
            $suffix,
            ".GameObject_Gumshoe_",
            $key,
            "_TripWire",
            $suffix,
            "_C",
            $tail
        ))
    };
}

fn trip_wire(v: &str) -> Option<Plan> {
    let (first, second, args) = match v {
        "11.06" | "11.07" | "11.10" | "11.11" | "12.02" | "12.06" | "12.08" => (
            trip!("E", "", "_ClassNetCache"),
            trip!("E", "_SecondWire", "_ClassNetCache"),
            trip!("E", "", ":SetTripWireLocation"),
        ),
        "13.01" | "13.02" | "13.04" | "13.05" | "13.10" | "13.11" | "china-13.11" => (
            trip!("4", "", "_ClassNetCache"),
            trip!("4", "_SecondWire", "_ClassNetCache"),
            trip!("4", "", ":SetTripWireLocation"),
        ),
        _ => return None,
    };
    let mut p = Plan::named("paired");
    for (choice, receiver) in [(1, first), (2, second)] {
        p.choice = choice;
        p.field(receiver, Function, 1, ("SetTripWireLocation", 129904656));
    }
    p.choice = 0;
    p.fields(
        args,
        Parameter,
        0,
        &[
            ("HitResultMarker1", 1782917251),
            ("HitResultMarker2", 748101095),
        ],
    );
    Some(p)
}

fn breach(v: &str) -> Option<Plan> {
    let projectile = match v {
        "11.06" | "11.07" | "11.09" => 14,
        "11.11" | "12.00" | "12.01" | "12.02" | "12.03" | "12.05" | "12.07" | "12.08" | "12.09"
        | "13.01" | "13.02" | "13.04" | "13.05" | "13.11" => 15,
        _ => return None,
    };
    let mut p = Plan::named("paired");
    for (choice, h, path) in [
        (
            1,
            15,
            "/Game/Characters/Breach/S0/Ability_4/GameObject_Breach_4_FusionBlast.GameObject_Breach_4_FusionBlast_C",
        ),
        (
            2,
            projectile,
            "/Game/Characters/Breach/S0/Ability_4/Projectile_Breach_4_FusionBlast.Projectile_Breach_4_FusionBlast_C",
        ),
        (
            3,
            projectile,
            "/Game/Characters/Breach/S0/Ability_Q/Projectile_Breach_Q_ThroughWalls_Flash.Projectile_Breach_Q_ThroughWalls_Flash_C",
        ),
    ] {
        p.choice = choice;
        p.fields(
            Exact(path),
            Property,
            h,
            &[("EntranceResults", 2081587991), ("ExitResults", 3834864442)],
        );
    }
    Some(p)
}

fn recon(route: Route, ctx: Context) -> Option<Plan> {
    let slot = ctx.build.reveal()?.source_slot();
    if route != LastRevealSource && (route == DebuffRevealedCharacters) != (slot == 5) {
        return None;
    }
    let mut p = Plan::named(match (ctx.main, slot) {
        (false, _) => "clear_only",
        (_, 5) => "characters",
        (_, 7) => "actors",
        _ => "actors_with_team",
    });
    let group = Exact("/Script/ShooterGame.TeamReconInfoComponent");
    if slot == 5 {
        p.array(
            group,
            Property,
            2,
            &[
                ("DebuffRevealedCharacters", 1116004336),
                ("DebuffRevealedCharacters", 3321705276),
            ],
        );
    } else {
        p.array(
            group,
            Property,
            2,
            &[
                ("DebuffRevealedActors", 2379429788),
                ("102", 2286676846),
                ("ExpectedEndTime", 2625935103),
                ("bIsInfiniteDuration", 577402843),
            ],
        );
        if slot == 8 {
            p.field(group, Member, 6, ("RevealInstigatorTeam", 3708232683));
            p.group(group, None, &[7]);
        } else {
            p.group(group, None, &[6]);
        }
    }
    p.field(group, Property, slot, ("LastRevealSource", 1149564893));
    Some(p)
}

fn rift(route: Route, ctx: Context) -> Option<Plan> {
    if !matches!(
        ctx.version,
        "11.10"
            | "12.04"
            | "12.05"
            | "12.07"
            | "12.09"
            | "13.01"
            | "13.02"
            | "13.04"
            | "13.05"
            | "13.10"
            | "13.11"
    ) {
        return None;
    }
    let mut p = Plan::named(if ctx.main { "standard" } else { "clear_only" });
    if route == RiftReplenishTimes {
        let group =
            Exact("/Game/Characters/Rift/Global/Comp_Rift_X_RiftTracker.Comp_Rift_X_RiftTracker_C");
        p.field(group, Property, 2, ("RiftReplenishTimesWithCD", 2278557060));
        p.generated(
            group,
            3,
            ("RechargeEndTime_4_*", 41516519),
            "float",
            294737550,
        );
        p.generated(
            group,
            4,
            ("RechargeSeconds_5_*", 2155748084),
            "float",
            2476093853,
        );
    } else {
        p.field(Exact("/Game/Characters/Rift/Global/Comp_Rift_X_RiftTracker.Comp_Rift_X_RiftTracker_C_ClassNetCache"),
            Function, 1, ("MultiCastStartTimer",2854659980));
        p.fields(Exact("/Game/Characters/Rift/Global/Comp_Rift_X_RiftTracker.Comp_Rift_X_RiftTracker_C:MultiCastStartTimer"),
            Parameter, 0, &[("NewRefeshTime",3019889415), ("TotalRefreshTime",4007466311)]);
    }
    Some(p)
}

pub(super) fn plan(route: Route, ctx: Context) -> Option<Plan> {
    match route {
        RoundResults => Some(rounds(ctx)),
        TripWire => trip_wire(ctx.version),
        EntranceResults | ExitResults => breach(ctx.version),
        DebuffRevealedCharacters | DebuffRevealedActors | LastRevealSource => recon(route, ctx),
        RiftReplenishTimes | RiftStartTimer => rift(route, ctx),
        ActorList => {
            let mut p = Plan::named(if ctx.main { "sparse" } else { "complete" });
            p.array(
                Exact("/Script/ShooterGame.ActorListTransitionContext"),
                Property,
                u32::from(ctx.version != "11.06"),
                &[("Actors", 898531397), ("Actors", 4246115841)],
            );
            Some(p)
        }
        RequestedIgnoreActors => {
            let mut p = Plan::named("projectile");
            for (choice, path) in [
                (1, "/Script/ShooterGame.FiniteSpeedMovementComponent"),
                (
                    2,
                    "/Game/Characters/Components/Comp_Projectile_FloatCurveMovement.Comp_Projectile_FloatCurveMovement_C",
                ),
                (
                    3,
                    "/Script/ShooterGame.PrecalculatedProjectileMovementComponent",
                ),
            ] {
                if choice == 3 && matches!(ctx.version, "11.06" | "12.06" | "12.07" | "13.09") {
                    continue;
                }
                p.choice = choice;
                p.array(
                    Exact(path),
                    Property,
                    4,
                    &[
                        ("RequestedIgnoreActors", 1063739204),
                        ("RequestedIgnoreActors", 3344674359),
                    ],
                );
            }
            Some(p)
        }
        _ => unreachable!(),
    }
}

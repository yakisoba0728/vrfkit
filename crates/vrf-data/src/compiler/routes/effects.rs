//! Effect signatures have distinct checksums in snapshots and RPCs.

use super::*;
use crate::versions::{EffectLayout, EffectSource, GameplayEffectSource, LocationSupport};

fn ids(layout: EffectLayout, source: u32, id: u32) -> [Signature; 2] {
    let mut fields = [("SourceID", source), ("EffectID", id)];
    if !layout.source_first {
        fields.swap(0, 1);
    }
    fields
}

fn active(ctx: Context, p: &mut Plan) {
    let layout = ctx.build.effects();
    let group = Exact("/Script/ShooterGame.EffectManagerComponent");
    p.group(group, Some(37), &[]);
    if !ctx.main && layout.empty_checkpoint_vectors {
        p.profile = if layout.sparse_first {
            "sparse_first_empty_vectors"
        } else {
            "empty_vectors"
        };
    } else if layout.sparse_first {
        p.profile = "sparse_first";
    }
    p.field(group, Property, 2, ("ServerActiveEffects", 3301618856));
    p.watch(group, Member, 3, &ids(layout, 1889256837, 1129645208));
    p.watch(
        group,
        Member,
        5,
        &[
            ("bLocalEffect", 188844999),
            ("bTransient", 1050480628),
            ("EffectType", 3979845188),
            ("WaitOnReplicationActor", 379828422),
            ("FloatValues", 3597032544),
            ("58", 68903861),
            ("Float", 400309560),
        ],
    );
    p.watch(
        group,
        Member,
        13,
        &[
            ("VectorValues", 3133045507),
            ("58", 3075005098),
            ("59", 1853709313),
        ],
    );
    p.watch(
        group,
        Member,
        17,
        &[
            ("ObjectValues", 865691585),
            ("58", 2655104283),
            ("100", 2185215010),
        ],
    );
    p.watch(
        group,
        Member,
        29,
        &[
            ("249", 4117640325),
            ("Translation", 2319708401),
            ("Scale3D", 1718874636),
            ("Socket", 1606293411),
            ("StartTimeStamp", 3801979459),
            ("AllianceFilter", 4140995033),
        ],
    );
}

fn blinds(layout: EffectLayout, p: &mut Plan) {
    if layout.fourth_blind {
        p.profile = "fourth_blind";
    }
    let group = Exact("/Script/ShooterGame.BlindManagerComponent");
    p.group(group, Some(15), &[0, 1, 12, 14]);
    p.array(
        group,
        Property,
        2,
        &[("ActiveBlinds", 3853965310), ("BlindId", 2836858544)],
    );
    p.fields(group, Member, 4, &ids(layout, 4130766059, 3321413110));
    p.fields(
        group,
        Member,
        6,
        &[
            ("bLocalEffect", 2802682995),
            ("bTransient", 815378154),
            ("InitialDuration", 1370668337),
            ("StartNetMovementTime", 2358118895),
            ("BlindConfig", 4121438116),
            ("CausingActor", 2370661694),
        ],
    );
    p.field(
        group,
        Property,
        13,
        ("LongestActiveBlindDuration", 3668710569),
    );
}

const LOCATION: Group = Exact("/Script/ShooterGame.ReplayEffectComponent_ClassNetCache");

fn play(layout: EffectLayout, p: &mut Plan) {
    if layout.location == LocationSupport::Legacy {
        p.profile = "legacy";
    }
    if layout.location == LocationSupport::PlayOnly {
        p.profile = "play_only";
    }
    p.field(
        LOCATION,
        Function,
        0,
        ("ReplayPlayContinuousEffectAtLocation", 351127592),
    );
    let group =
        Exact("/Script/ShooterGame.ReplayEffectComponent:ReplayPlayContinuousEffectAtLocation");
    p.field(group, Parameter, 0, ("EffectContainer", 2464220081));
    p.fields(group, Parameter, 1, &ids(layout, 3053323779, 2251343646));
    p.fields(
        group,
        Parameter,
        3,
        &[
            ("bLocalEffect", 2037285509),
            ("bTransient", 2529322967),
            ("WaitOnReplicationActor", 320507500),
        ],
    );
    for (h, array, children) in [
        (
            6,
            ("FloatValues", 1776347100),
            [("58", 2145146086), ("Float", 3654548506)],
        ),
        (
            10,
            ("VectorValues", 303434240),
            [("58", 359220249), ("59", 364538706)],
        ),
        (
            14,
            ("ObjectValues", 2603685570),
            [("58", 1012937640), ("100", 2873024973)],
        ),
    ] {
        p.watch(group, Parameter, h, &[array]);
        p.watch(group, Member, h + 1, &children);
    }
    p.fields(
        group,
        Parameter,
        26,
        &[("248", 598402184), ("249", 2526428638)],
    );
    p.watch(group, Parameter, 28, &[("AllianceFilter", 2270825073)]);
    p.field(group, Parameter, 29, ("StartMovementTime", 2613419017));
}

fn stop(location: bool, layout: EffectLayout, p: &mut Plan) {
    let group = if location {
        p.field(
            LOCATION,
            Function,
            2,
            ("ReplayStopContinuousEffectAtLocation", 22432644),
        );
        Exact("/Script/ShooterGame.ReplayEffectComponent:ReplayStopContinuousEffectAtLocation")
    } else {
        p.field(
            Exact("/Script/ShooterGame.EffectManagerComponent_ClassNetCache"),
            Function,
            2,
            ("MulticastStopContinuousEffect", 3464519559),
        );
        Exact("/Script/ShooterGame.EffectManagerComponent:MulticastStopContinuousEffect")
    };
    p.fields(group, Parameter, 0, &ids(layout, 3091751246, 2340855891));
    p.fields(
        group,
        Parameter,
        2,
        &[("bLocalEffect", 3706366729), ("bTransient", 2114604817)],
    );
    let clock = ("StopMovementTime", 244888268);
    if location {
        p.field(group, Parameter, 4, clock);
    } else {
        if !layout.stop_type {
            p.profile = "without_type";
        } else {
            p.watch(group, Parameter, 5, &[("StopEffectType", 2591136279)]);
        }
        p.watch(group, Parameter, 6, &[clock]);
    }
}

fn gameplay(ctx: Context) -> Plan {
    let scope = if ctx.main {
        Scope::Main
    } else {
        Scope::Checkpoint
    };
    let profile = GameplayEffectSource::profile(ctx.build, scope);
    let mut p = Plan::named(profile);
    let cache = Exact("/Script/ShooterGame.AresAbilitySystemComponent_ClassNetCache");
    p.group(cache, Some(37), &[]);
    p.field(cache, Property, 1, ("ActiveGameplayEffects", 1607966964));
    let group = Exact("/Script/ShooterGame.AresAbilitySystemComponent");
    p.group(group, Some(63), &[]);
    // A deletion-only delta does not require any item members.
    p.watch(
        group,
        Member,
        26,
        &[
            ("Def", 570893483),
            ("ModifiedAttributes", 3258848653),
            ("AttributeName", 790947287),
            ("Attribute", 840314780),
            ("AttributeOwner", 3584088066),
            ("TotalMagnitude", 2062819912),
        ],
    );
    p.watch(
        group,
        Member,
        33,
        &[
            ("Duration", 1438116795),
            ("Period", 3375425322),
            ("ChanceToApplyToTarget", 1101390352),
            ("DynamicGrantedTags", 1991420379),
            ("DynamicAssetTags", 4037501619),
            ("Modifiers", 2195913871),
            ("EvaluatedMagnitude", 3233976608),
        ],
    );
    p.watch(
        group,
        Member,
        41,
        &[
            ("StackCount", 4254687405),
            ("GrantedAbilitySpecs", 2733838550),
        ],
    );
    p.watch(
        group,
        Member,
        45,
        &[
            ("EffectContext", 176308257),
            ("Level", 2278404425),
            ("PredictionKey", 547449980),
            ("GrantedAbilityHandles", 3806340731),
        ],
    );
    p.watch(group, Member, 51, &[("StartServerWorldTime", 3431521511)]);
    p
}

pub(super) fn plan(route: Route, ctx: Context) -> Option<Plan> {
    let layout = ctx.build.effects();
    let mut p = Plan::named(if layout.source_first {
        "source_first"
    } else if layout.source == EffectSource::IndexedZero {
        "indexed_zero"
    } else {
        "dedicated_server_world"
    });
    match route {
        ActiveEffects => active(ctx, &mut p),
        ActiveBlinds => blinds(layout, &mut p),
        LocationPlay if layout.location != LocationSupport::Absent => play(layout, &mut p),
        LocationStop
            if matches!(
                layout.location,
                LocationSupport::Legacy | LocationSupport::Full
            ) =>
        {
            stop(true, layout, &mut p)
        }
        EffectStop => stop(false, layout, &mut p),
        GameplayEffects => p = gameplay(ctx),
        _ => return None,
    }
    Some(p)
}

//! Inventory, GUIDs, tunings and camera properties.

use super::*;

const GUID: [&str; 4] = ["A", "B", "C", "D"];
const MELEE: Group = Exact("/Game/Equippables/Melee/Ability_Melee_Base.Ability_Melee_Base_C");

fn asset(route: Route, v: &str) -> Plan {
    let skin = match v {
        "11.09" | "11.10" | "11.11" => 32,
        "11.06" | "11.07" | "11.08" | "12.00" | "12.01" | "12.02" | "12.03" | "12.04" | "12.05"
        | "12.06" | "12.07" | "12.08" => 31,
        _ => 25,
    };
    let (offset, crc) = route.asset_words().expect("GUID asset route");
    let words: [Signature; 4] = std::array::from_fn(|i| (GUID[i], crc[i]));
    let mut p = Plan::named("guid");
    if route == AttachmentDataAssetIds {
        p.profile = "guid_array";
        p.field(
            Gun,
            Property,
            skin + 16,
            ("AttachmentDataAssetIds", 1222263353),
        );
        p.fields(Gun, Member, skin + offset, &words);
    } else {
        if matches!(route, Skin | SkinLevel | Chroma) {
            p.choice = 1;
            p.fields(MELEE, Property, skin + offset, &words);
            p.choice = 2;
        }
        p.fields(Gun, Property, skin + offset, &words);
    }
    p
}

fn selection(build: BuildId) -> Plan {
    let group = Exact("/Script/ShooterGame.PersonalizationComponent");
    let layout = build.selection();
    let mappings = layout == crate::versions::SelectionLayout::WithMappings;
    let mut p = Plan::named(if mappings {
        "with_mappings"
    } else {
        "standard"
    });
    p.array(
        group,
        Property,
        2,
        &[
            ("SelectedV2", 4218721055),
            ("EquippableDataAsset", 1793937854),
            ("EquippableSkinDataAsset", 3765038216),
            ("EquippableSkinLevelDataAsset", 603923741),
            ("EquippableSkinChromaDataAsset", 3166589204),
            ("EquippableCharmDataAsset", 3345806642),
            ("EquippableCharmLevelDataAsset", 1087985310),
            ("A", 3055317389),
            ("B", 3032643242),
            ("C", 3044510647),
            ("D", 2977855716),
        ],
    );
    if mappings {
        p.field(group, Member, 13, ("DynamicMappings", 149045687));
    }
    p.fields(
        group,
        Member,
        layout.attachments(),
        &[
            ("EquippableAttachments", 3137596882),
            ("SocketAsset", 3666994016),
            ("AttachmentAsset", 856446005),
        ],
    );
    p
}

fn zoom(route: Route, ctx: Context) -> Option<Plan> {
    let group = Exact("/Script/ShooterGame.ZoomMultiplierComponent");
    let mut p = Plan::named("multiplier");
    if route == ZoomTransition {
        p.profile = if ctx.main {
            "transition"
        } else {
            "nonzero_transition"
        };
        p.field(group, Property, 10, ("TransitionState", 3908566806));
    } else {
        let cooldown = ("CooldownOption", 4213044345);
        match ctx.version {
            "12.10" | "13.00" => return None,
            "12.11" => p.profile = "cooldown_only",
            "11.06" | "11.07" | "12.00" | "12.02" | "12.03" | "12.04" | "12.09" | "13.01"
            | "13.02" | "13.04" | "13.05" | "13.06" | "13.10" | "13.11" | "china-13.11" => {
                p.profile = "multiplier_or_animated";
                p.choice = 1;
                p.field(
                    Exact("/Script/ShooterGame.AnimatedZoomComponent"),
                    Property,
                    9,
                    cooldown,
                );
                p.choice = 2;
            }
            _ => {}
        }
        p.field(group, Property, 9, cooldown);
    }
    Some(p)
}

pub(super) fn plan(route: Route, ctx: Context) -> Option<Plan> {
    let v = ctx.version;
    let mut p = Plan::named("standard");
    match route {
        Skin | SkinLevel | Chroma | Charm | CharmLevel | AttachmentDataAssetIds => {
            p = asset(route, v)
        }
        SelectedV2 => p = selection(ctx.build),
        ZoomTransition | ZoomCooldown => return zoom(route, ctx),
        SlotModifiers => {
            let group = Exact("/Script/ShooterGame.AresInventory");
            use crate::versions::ModifierLayout;
            let layout = ctx.build.modifiers();
            let h = layout.parent();
            p.field(group, Property, h, ("SlotModifiers", 94312920));
            if layout == ModifierLayout::Components {
                p.profile = "components";
                p.field(group, Member, h + 1, ("SlotModifiers", 92768346));
            } else {
                p.profile = if layout == ModifierLayout::Shifted {
                    "shifted"
                } else {
                    "inline"
                };
                p.fields(
                    group,
                    Member,
                    h + 1,
                    &[("TargetSlot", 117149320), ("AddedCompatibility", 615017706)],
                );
            }
        }
        MultiContents if !matches!(v, "12.10" | "13.00") => p.array(
            Exact("/Script/ShooterGame.MultiItemSlot"),
            Property,
            1,
            &[("MultiContents", 3216223256), ("MultiContents", 31807053)],
        ),
        PredictedForceModules if !matches!(v, "12.02" | "12.04" | "12.10" | "12.11" | "13.08") => {
            p.array(
                Exact("/Script/ShooterGame.ForceModuleManagerComponent"),
                Property,
                2,
                &[
                    ("AuthActivePredictedForceModules", 888626701),
                    ("Source", 2427081626),
                    ("ModuleType", 2309649446),
                    ("ModuleDuration", 154958707),
                    ("Character", 3957230133),
                    ("NetTimestamp", 315767848),
                    ("RespawnNumber", 3044239005),
                    ("ContextActor", 2789513857),
                ],
            );
        }
        ForceCleanup if !matches!(v, "12.10" | "12.11") => {
            p.field(
                Exact("/Script/ShooterGame.ForceModuleManagerComponent_ClassNetCache"),
                Function,
                2,
                ("NetMulticastEnforceEndOfLifeCleanup", 2899835460),
            );
            p.array(Exact("/Script/ShooterGame.ForceModuleManagerComponent:NetMulticastEnforceEndOfLifeCleanup"),
                Parameter, 0, &[("ModulesCleanedUpByServer", 3644336026),
                    ("HandleNumber", 1457545067), ("ModuleType", 2697682273)]);
        }
        TrackedRewards => {
            p.array(
                Exact("/Script/ShooterGame.OwnerExclusivePlayerInfo"),
                Property,
                ctx.build.reward_slot(),
                &[
                    ("TrackedRewards", 976048801),
                    ("Rewards", 580216021),
                    ("Rewards", 2586379184),
                    ("Rewards", 2291969118),
                    ("Rewards", 807455547),
                    ("Rewards", 2918708098),
                    ("Rewards", 357274855),
                    ("Rewards", 134101769),
                    ("Rewards", 3208797292),
                    ("Rewards", 3877719098),
                    ("RewardName", 1337472711),
                    ("LocalizedRewardName", 483770233),
                    ("InstancesOfReward", 2922243316),
                    ("RewardGrantStrategy", 3589631714),
                    ("Source", 1118571008),
                ],
            );
        }
        AbilityTunings if matches!(v, "12.09" | "12.11") || v >= "13.01" => {
            p.array(
                Exact("/Script/ShooterGame.AbilityTuningComponent"),
                Property,
                2,
                &[
                    ("ReplicatedAbilityTunings", 1374206702),
                    ("AbilityTuningTag", 469025759),
                    ("Type", 1038463158),
                    ("BoolValue", 2934329932),
                    ("IntValue", 1796445795),
                    ("FloatValue", 2892091147),
                    ("ClassValue", 542250176),
                ],
            );
        }
        _ => return None,
    }
    Some(p)
}

//! Controller, notification, voice and game-state calls.

use super::*;
use crate::route_facts::MAGE;

fn voice(route: Route, ctx: Context) -> Option<Plan> {
    let v = ctx.version;
    let mut p = Plan::named("standard");
    for (team, slot, method, group) in [
        (
            true,
            2,
            ("TriggerVOLineToTeam", 2373596187),
            Exact("/Game/Audio/VOComponent/BaseVOComponent.BaseVOComponent_C:TriggerVOLineToTeam"),
        ),
        (
            false,
            1,
            ("TriggerVOLineToAll", 1677810941),
            Exact("/Game/Audio/VOComponent/BaseVOComponent.BaseVOComponent_C:TriggerVOLineToAll"),
        ),
    ] {
        if team && route == AllSwitches
            || !team && (!ctx.characters || matches!(route, TeamSwitches | SpecificAllies))
        {
            continue;
        }
        if matches!(route, VoiceEvent | VoicePriority) && ctx.characters {
            p.choice = if team { 1 } else { 2 };
        }
        p.field(Voice, Function, slot, method);
        match route {
            TeamSwitches | AllSwitches => {
                let h = if v <= "11.09" { 7 } else { 8 };
                let name = if team {
                    "AKSwitchArray"
                } else {
                    "AkSwitchArray"
                };
                p.array(
                    group,
                    Parameter,
                    h,
                    &[
                        (name, 529631908),
                        ("Group_4_2284C73E48C4CFE92376BB9EBCB23D16", 4015796765),
                        ("State_5_0CB1F7E342A29E59B5B9D880FA5BEB5A", 90970890),
                    ],
                );
            }
            SpecificAllies => {
                let handle = match v {
                    "12.05" | "12.06" | "12.07" => 16,
                    "12.08" | "12.09" | "13.01" | "13.02" | "13.04" | "13.05" | "13.10"
                    | "13.11" | "china-13.11" => 17,
                    _ => return None,
                };
                p.array(
                    group,
                    Parameter,
                    handle,
                    &[("SpecificAllies", 2068114329), ("SpecificAllies", 32891797)],
                );
            }
            VoiceEvent => {
                if matches!(v, "13.01" | "13.02" | "13.04" | "13.05" | "13.10" | "13.11") {
                    p.profile = "bounty_chat";
                }
                p.field(group, Parameter, 0, ("Event", 2578340958));
            }
            VoicePriority => {
                if v <= "12.07" {
                    p.profile = "early";
                }
                p.field(
                    group,
                    Parameter,
                    1,
                    ("Priority", ctx.build.voice_priority_crc()),
                );
            }
            _ => unreachable!(),
        }
    }
    Some(p)
}

fn spawns(route: Route, v: &str) -> Plan {
    let reset = route == ResetForRespawn;
    let (h, sig) = if reset {
        (
            if v <= "11.09" { 31 } else { 33 },
            ("MulticastResetForRespawn", 3355081948),
        )
    } else {
        (19, ("MulticastReceivePlayerResurrectEvent", 677580070))
    };
    let bomb = v != "13.09";
    let swift = matches!(
        v,
        "13.01" | "13.02" | "13.04" | "13.05" | "13.09" | "13.10" | "13.11"
    ) || reset && matches!(v, "11.06" | "china-13.11");
    let mut p = Plan::named("standard");
    if bomb {
        p.choice = u8::from(swift);
        p.field(BOMB_CNC, Function, h, sig);
    }
    if swift {
        p.choice = if bomb { 2 } else { 0 };
        p.field(SWIFT_CNC, Function, h, sig);
    }
    p.choice = 0;
    if reset {
        p.fields(
            Exact("/Script/ShooterGame.AresGameStateBase:MulticastResetForRespawn"),
            Parameter,
            0,
            &[
                ("ShooterCharacter", 3160740819),
                ("249", 1874998526),
                ("Translation", 131504838),
                ("Scale3D", 3357891630),
            ],
        );
    } else {
        let group =
            Exact("/Script/ShooterGame.ShooterGameState:MulticastReceivePlayerResurrectEvent");
        p.fields(
            group,
            Parameter,
            0,
            &[
                ("ResurrectorPlayer", 2881757195),
                ("ResurrectedPlayer", 2839967083),
            ],
        );
        p.watch(
            group,
            Parameter,
            2,
            &[
                ("KillNumberInRoundForResurrector", 3208007951),
                ("KillNumberInRoundForResurrected", 2047129552),
            ],
        );
    }
    p
}

pub(super) fn plan(route: Route, ctx: Context) -> Option<Plan> {
    let v = ctx.version;
    let mut p = Plan::named("standard");
    match route {
        TeamSwitches | AllSwitches | SpecificAllies | VoiceEvent | VoicePriority => {
            return voice(route, ctx);
        }
        ResetForRespawn | Resurrect => p = spawns(route, v),
        InputCapture => {
            let layout = ctx.build.input()?;
            p.profile = match layout.index_bits {
                3 => "index_3",
                2 if layout.fourth_in_slot_14 => "index_2_slot_14",
                2 => "index_2",
                0 if layout.relinquish => "no_index",
                0 => "no_relinquish",
                _ => unreachable!(),
            };
            p.field(Exact("/Game/Characters/_Core/BaseReplayController.BaseReplayController_C_ClassNetCache"),
                Function, 0, ("ClientReplayReceiveInputEventProcessingCapture", 1158893449));
            p.fields(Exact("/Script/ShooterGame.ReplayPlayerController:ClientReplayReceiveInputEventProcessingCapture"),
                Parameter, 0, &[("PlayerID", 2396673102), ("InputEventData", 2690731358)]);
        }
        MeleeImpact => {
            p.field(
                Exact("/Script/ShooterGame.MeleeAttackStateComponent_ClassNetCache"),
                Function,
                1,
                ("MulticastHitImpact", 1443370584),
            );
            let group = Exact("/Script/ShooterGame.MeleeAttackStateComponent:MulticastHitImpact");
            p.field(group, Parameter, 0, ("HitResult", 39301996));
            p.watch(group, Parameter, 1, &[("bWasBackstab", 1816745053)]);
        }
        HaloAction => {
            let halo = ("UpdateHalosEvent", 30883245);
            p.choice = 1;
            p.field(CharacterExceptMage, Function, 0, halo);
            p.choice = 2;
            p.field(Exact(MAGE), Function, 1, halo);
            p.choice = 0;
            p.watch(Exact("/Game/Characters/_Core/BasePlayerCharacter.BasePlayerCharacter_C:UpdateHalosEvent"),
                Parameter, 0, &[("CommActionEnum",2753932650)]);
        }
        BombBeep => {
            if v == "13.09" {
                p.profile = "empty_only";
            }
            p.field(
                Exact("/Game/GameModes/Bomb/TimedBomb.TimedBomb_C_ClassNetCache"),
                Function,
                1,
                ("MulticastBeep", 3522596993),
            );
            p.watch(
                Exact("/Game/GameModes/Bomb/PlantedBomb.PlantedBomb_C:MulticastBeep"),
                Parameter,
                0,
                &[("BombTickState", 1266963872)],
            );
        }
        _ => unreachable!(),
    }
    Some(p)
}

//! Enum projection checks one declaration at a time. It does not require the
//! enclosing wire observation to have decoded every other field successfully.

use super::{Signature, particle_time_dilation, signature};
use crate::overlay::canonical_group;
use crate::reflection::{Bindings, LiveBinding};
use crate::routes::{Group, MAGE};
use crate::{BuildId, Catalog, DeclarationKey, DeclarationKind, ModifierLayout, Scope};

mod rpc;

const BOMB: &str = "/Game/GameModes/Bomb/BombGameState.BombGameState_C";
const TIMED: &str = "/Game/GameModes/Bomb/TimedBomb.TimedBomb_C";
const TEAM: &str = "/Script/ShooterGame.BaseTeamState";
const INFO: &str = "/Script/ShooterGame.OwnerExclusivePlayerInfo";
const AUTO: &str = "/Script/ShooterGame.AutoEquipTransitionContext";
const EQUIP: &str = "/Game/Characters/States/Contexts/EquipRequestTransitionContext.EquipRequestTransitionContext_C";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Projection {
    Direct(&'static Signature),
    Array(&'static str),
}

impl Catalog {
    /// Select a direct code or the root of an enum array. Supply the adjacent
    /// live Counter key for a mission or objective status. Value widths,
    /// array framing and nested field declarations are verified by the reader.
    pub fn enum_projection(
        self,
        live: LiveBinding<'_>,
        counter: Option<DeclarationKey<'_>>,
    ) -> Option<Projection> {
        let field = live.field();
        let crc = field.crc();
        if live.receiver.handle() >= live.slots {
            return None;
        }
        let projection = if let Some(sig) = signature(crc) {
            if sig.nested || !sig.accepts(field.name()) {
                return None;
            }
            Projection::Direct(sig)
        } else {
            let name = self.build.enum_root(crc)?;
            if field.name() != name {
                return None;
            }
            Projection::Array(name)
        };
        let accepted = if let Some((parameter, count)) = live.parameter {
            self.scope == Scope::Main
                && parameter.handle() < count
                && live.receiver.kind() == DeclarationKind::Function
                && parameter.kind() == DeclarationKind::Parameter
                && live.row_name.split_once('.') == Some((live.receiver.name(), parameter.name()))
                && rpc::matches(self.build, live.receiver, parameter)
        } else {
            field.kind() == DeclarationKind::Property
                && !field.group().ends_with("_ClassNetCache")
                && live.row_name == field.name()
                && match crc {
                    2280432031 | 3401222917 | 2250887200 | 4096927958 | 916064802 | 1744653283 => {
                        self.resolve(Bindings::Properties, live).is_some_and(|b| {
                            b.counter().is_none_or(|expected| counter == Some(expected))
                        })
                    }
                    1595458491 if field.group() == "/Script/ShooterGame.SlotModifierComponent" => {
                        self.build.modifiers() == ModifierLayout::Components
                            && live.owns(true)
                            && live.slots == 6
                            && field.handle() == 2
                    }
                    94312920 | 1690573007 => self.resolve(Bindings::Arrays, live).is_some(),
                    _ if particle_time_dilation(crc).is_some() => {
                        self.resolve(Bindings::Arrays, live).is_some()
                    }
                    _ => property_slot(self.build, crc, field.group()) == Some(field.handle()),
                }
        };
        accepted.then_some(projection)
    }
}

fn property_slot(build: BuildId, crc: u32, group: &str) -> Option<u32> {
    let version = build.version();
    let shifted = u32::from(version != "11.06");
    let slot = match (crc, canonical_group(group)) {
        (
            4213044345,
            "/Script/ShooterGame.AnimatedZoomComponent"
            | "/Script/ShooterGame.ZoomMultiplierComponent",
        ) => 9,
        (965928656, "/Script/ShooterGame.BombTeamComponent")
        | (620092719, "/Script/ShooterGame.TeamRoleComponent") => {
            if matches!(version, "12.10" | "12.11") {
                3
            } else {
                2
            }
        }
        (3396208747, TEAM) => 19,
        (17080206, TEAM) => 18,
        (1595458491, EQUIP) | (107481604, AUTO) => 1 + shifted,
        (3720275287, EQUIP) | (678560378, AUTO) => shifted,
        (43859490, "/Script/ShooterGame.FiniteSpeedMovementComponent") => 3,
        (
            299573704,
            "/Game/Voting/DrawVote/Vote_Draw_Round1.Vote_Draw_Round1_C"
            | "/Game/Voting/DrawVote/Vote_Draw_Round2.Vote_Draw_Round2_C"
            | "/Game/Voting/DrawVote/Vote_Draw_Round3.Vote_Draw_Round3_C"
            | "/Game/Voting/Remake/RemakeVoteNew.RemakeVoteNew_C"
            | "/Game/Voting/Surrender/SurrenderVote.SurrenderVote_C"
            | "/Game/Voting/TimeoutVote.TimeoutVote_C",
        ) => 15,
        (2657460252, "/Script/ShooterGame.ReadyingStateComponent") => 4,
        (2716306929, BOMB) => match version {
            "13.05" | "13.06" => 110,
            "13.08" => 91,
            v if v >= "13.09" => 98,
            _ => return None,
        },
        (419838340, "/Script/ShooterGame.TrapComponent") => 2,
        (1264531017, "/Script/ShooterGame.SplineMovementComponent") => 6,
        (3603434984, "/Script/ShooterGame.DownedComponent") => 2,
        (3610393292, "/Game/Blueprint/SoundBarrier.SoundBarrier_C") => 15,
        (324659959, "/Script/ShooterGame.GunRequestComponent") => 3,
        (1899373293, BOMB) => match version {
            "13.02" => 73,
            "13.04" | "13.05" => 74,
            _ => return None,
        },
        (4109980037, _) => 3,
        (1710918439, _) => 12,
        (3151779304, "/Script/ShooterGame.ReadyingStateComponent") => 2,
        (985368745, "/Script/ShooterGame.InteractableUserComponent") => 3,
        (2048697847, "/Script/ShooterGame.PurchasedItemComponent") => 5,
        (377304267, BOMB) => build.phase_slot() + 24 + shifted,
        (959494593, BOMB) => build.phase_slot(),
        (1734112453, TIMED) => 18,
        (1767712565, TIMED) => 16,
        (1086860633, BOMB) => 51 + u32::from(build.rounds().parent == 81),
        (
            3363157907,
            "/Game/GameModes/Bomb/Bomb_CombatReportComponent.Bomb_CombatReportComponent_C",
        ) => 2,
        (1349268968, "/Game/GameModes/Common/BaseJanusPlayerState.BaseJanusPlayerState_C") => {
            match build.rounds().parent {
                88 | 89 => 26,
                _ if version == "12.06" => 29,
                _ => return None,
            }
        }
        (
            1349268968,
            "/Game/GameModes/Common/BaseReplayPlayerState.BaseReplayPlayerState_C"
            | "/Game/GameModes/Common/BaseObserverPlayerState.BaseObserverPlayerState_C",
        ) => 29,
        (1349268968, INFO) => build.connection_parent(),
        (976048801, INFO) => build.reward_slot(),
        (1493759848, "/Script/ShooterGame.PlayerMatchStatsComponent")
        | (1374206702, "/Script/ShooterGame.AbilityTuningComponent")
        | (
            576266545,
            "/Game/Characters/_Core/Comp_AbilityStatisticsReplicator.Comp_AbilityStatisticsReplicator_C",
        )
        | (3301618856, "/Script/ShooterGame.EffectManagerComponent") => 2,
        (3860219720, BOMB) => match build.rounds().parent {
            88 | 89 => 57,
            92 | 95 => 60,
            _ => return None,
        },
        _ => return None,
    };
    Some(slot)
}

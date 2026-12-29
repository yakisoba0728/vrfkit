//! Name selection happens before declaration validation. A candidate with
//! wrong live evidence is still relevant to a decoder's refusal counters.

use super::Route;
use crate::{Catalog, Scope};

impl Route {
    pub fn property(group: &str, name: &str) -> Option<Self> {
        Some(match name {
            "TransitionState" => Self::ZoomTransition,
            "CooldownOption" => Self::ZoomCooldown,
            "SlotModifiers" => Self::SlotModifiers,
            "MultiContents" => Self::MultiContents,
            "TrackedRewards" => Self::TrackedRewards,
            "ReplicatedAbilityTunings" => Self::AbilityTunings,
            "ServerActiveEffects" => Self::ActiveEffects,
            "ActiveBlinds" => Self::ActiveBlinds,
            "SelectedV2" => Self::SelectedV2,
            "RoundResults" => Self::RoundResults,
            "Actors" if group == "/Script/ShooterGame.ActorListTransitionContext" => {
                Self::ActorList
            }
            "RequestedIgnoreActors" => Self::RequestedIgnoreActors,
            "DebuffRevealedCharacters" => Self::DebuffRevealedCharacters,
            "DebuffRevealedActors" => Self::DebuffRevealedActors,
            "LastRevealSource" => Self::LastRevealSource,
            "RiftReplenishTimesWithCD" => Self::RiftReplenishTimes,
            "EntranceResults" => Self::EntranceResults,
            "ExitResults" => Self::ExitResults,
            "AttachmentDataAssetIds" => Self::AttachmentDataAssetIds,
            "AuthActivePredictedForceModules" => Self::PredictedForceModules,
            _ => return None,
        })
    }

    pub fn parameter(label: &str) -> Option<Self> {
        Some(match label {
            "TriggerVOLineToTeam.Event" | "TriggerVOLineToAll.Event" => Self::VoiceEvent,
            "TriggerVOLineToTeam.Priority" | "TriggerVOLineToAll.Priority" => Self::VoicePriority,
            "TriggerVOLineToTeam.AKSwitchArray" => Self::TeamSwitches,
            "TriggerVOLineToAll.AkSwitchArray" => Self::AllSwitches,
            "TriggerVOLineToTeam.SpecificAllies" => Self::SpecificAllies,
            "NetMulticastEnforceEndOfLifeCleanup.ModulesCleanedUpByServer" => Self::ForceCleanup,
            "MulticastReceivePlayerTemporaryDeathEvent_Base.LifeChangeEvents" => {
                Self::TemporaryDeathBase
            }
            "MulticastReceivePlayerTemporaryDeathEvent_Point.LifeChangeEvents" => {
                Self::TemporaryDeathPoint
            }
            "MulticastReceivePlayerDownedEvent_Base.LifeChangeEvents" => Self::DownedBase,
            "MulticastReceivePlayerDownedEvent_Point.LifeChangeEvents" => Self::DownedPoint,
            _ => return None,
        })
    }

    /// Identify a possible scalar GUID run even when the first word is
    /// missing. The actual decoder requires the complete four-word source.
    pub fn asset_word(name: &str, crc: u32) -> Option<(Self, usize)> {
        if !matches!(name, "A" | "B" | "C" | "D") {
            return None;
        }
        [
            Self::Skin,
            Self::SkinLevel,
            Self::Charm,
            Self::CharmLevel,
            Self::Chroma,
        ]
        .into_iter()
        .find_map(|r| {
            r.asset_words()?
                .1
                .iter()
                .position(|&c| c == crc)
                .map(|i| (r, i))
        })
    }
}

impl Catalog {
    pub fn selects_method(self, receiver: &str, handle: u32, name: &str) -> bool {
        self.scope == Scope::Main && self.methods(receiver, handle).any(|m| m.name == name)
    }
}

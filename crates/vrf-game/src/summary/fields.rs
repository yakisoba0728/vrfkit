#![forbid(unsafe_code)]

//! A single lookup selects the owning projection before it validates the
//! declaration and payload. The length mask comes from the same spellings.
//! In particular, most expanded array members can be skipped without loading
//! the heap-allocated name. A parent examines its own contiguous children.
use crate::{
    rounds::{Marker, RoundField},
    spike_summary::SpikeField,
};

#[derive(Clone, Copy)]
pub(super) enum Target {
    Roster,
    Owner,
    Custody,
    PlayerState,
    KillData,
    Results,
    Round(RoundField),
    Spike(SpikeField),
}

macro_rules! fields {
    ($($name:literal => $target:expr),+ $(,)?) => {
        #[inline]
        pub(super) fn classify(name: &str) -> Option<Target> {
            const LENGTHS: u64 = 0 $(| (1 << $name.len()))+;
            let width = name.len();
            if width >= u64::BITS as usize || LENGTHS & (1 << width) == 0 {
                return None;
            }
            match name {
                $($name => Some($target),)+
                _ => None,
            }
        }
    };
}

use Target::*;
fields! {
    "Subject" => Roster,
    "SpawnedCharacter" => Roster,
    "Rounds" => Roster,
    "Owner" => Owner,
    "Instigator" => Custody,
    "CurrentEquippable" => Custody,
    "NewCurrentEquippable" => Custody,
    "PlayerState" => PlayerState,
    "KillData" => KillData,
    "RoundResults" => Results,
    "MulticastSetPhase.NewPhase" => Round(RoundField::Phase),
    "ChosenCeremonyForRound" => Round(RoundField::Ceremony),
    "ClientResetRound" => Round(RoundField::Call(Marker::Reset)),
    "ClientRoundStart" => Round(RoundField::Call(Marker::Start)),
    "ClientBuyPhaseEnd" => Round(RoundField::Call(Marker::BuyEnd)),
    "Multicast Side Switch Event" => Round(RoundField::Call(Marker::Switch)),
    "PlantedAtSite" => Spike(SpikeField::Site),
    "BombDefuseState" => Spike(SpikeField::State),
    "CurrentDefuser" => Spike(SpikeField::Defuser),
    "CurrentDefuseSection" => Spike(SpikeField::Section),
    "MulticastActivateBombSiteEffects.BombLocation" => Spike(SpikeField::Effect),
    "BombDefuseStartRPC.Defuser" => Spike(SpikeField::DefuseStart),
    "BombDefuseStopRPC" => Spike(SpikeField::DefuseStop),
    "BombPlantedRPC" => Spike(SpikeField::Partial),
    "BombPlantedRPC.PlantLocation" => Spike(SpikeField::Location),
    "BombPlantedRPC.BombPlanter" => Spike(SpikeField::Planter),
    "BombPlantedRPC.PlantSite" => Spike(SpikeField::Announced),
    "BombPlantStartRPC.PlantSite" => Spike(SpikeField::StartSite),
    "BombPlantStartRPC.Planter" => Spike(SpikeField::StartPlanter),
}

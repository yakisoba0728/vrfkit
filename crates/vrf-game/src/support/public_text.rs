#![forbid(unsafe_code)]

//! Public labels come exclusively from these measured catalogs. Unknown,
//! differently cased or extended text is withheld, preserving row indices.
use crate::{MatchSummary, PlayedRound, RewardLife};

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PublicText {
    pub reward_names: Option<Vec<Option<&'static str>>>,
    pub ceremonies: Vec<Option<&'static str>>,
}

macro_rules! public_label {
    ($value:expr, $($text:literal),+ $(,)?) => {
        match $value? {
            $($text => Some($text),)+
            _ => None,
        }
    };
}

impl RewardLife {
    pub fn public_name(&self) -> Option<&'static str> {
        public_label!(
            self.values.name.as_deref(),
            "Kill",
            "Death",
            "SP1-K3 Inititated",
            "BombDefused",
            "GameStart",
            "OvertimeStart",
            "RoundNumStart",
            "MissingPlayer(s)",
            "PistolWinBonus",
            "WinRound",
            "LoseRound",
            "StrikeRecovery",
            "LoseSaveRoundAttacker",
            "LoseSaveRoundDefender"
        )
    }
}
impl PlayedRound {
    pub fn public_ceremony(&self) -> Option<&'static str> {
        public_label!(
            self.ceremony.as_deref(),
            "AceCeremony_C",
            "CloserCeremony_C",
            "ClutchCeremony_C",
            "DefaultCeremony_C",
            "FlawlessCeremony_C",
            "TeamAceCeremony_C",
            "ThriftyCeremony_C"
        )
    }
}
impl MatchSummary {
    pub fn public_text(&self) -> PublicText {
        let ceremonies = self
            .rounds
            .played
            .iter()
            .map(PlayedRound::public_ceremony)
            .collect();
        let reward_names = self
            .rewards
            .as_ref()
            .map(|ledger| ledger.lives.iter().map(RewardLife::public_name).collect());
        PublicText {
            reward_names,
            ceremonies,
        }
    }
}

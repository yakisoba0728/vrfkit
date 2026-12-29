//! Opt-in exact labels. All returned strings come from this catalog.

use super::super::{MatchSummary, PlayedRound, RewardLife};

// Keep in sync with tools/review_v1_contract.py. Preserve the recorded spelling.
const REWARDS: &[&str] = &[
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
    "LoseSaveRoundDefender",
];
const CEREMONIES: &[&str] = &[
    "AceCeremony_C",
    "CloserCeremony_C",
    "ClutchCeremony_C",
    "DefaultCeremony_C",
    "FlawlessCeremony_C",
    "TeamAceCeremony_C",
    "ThriftyCeremony_C",
];

fn label(raw: Option<&str>, catalog: &[&'static str]) -> Option<&'static str> {
    let value = raw?;
    catalog.iter().copied().find(|&name| name == value)
}

/// A text-only projection in the order of the original reward lives and
/// played rounds. Unknown, missing and unapproved labels all yield `None`.
/// It carries no actor references, localized text or other replay strings.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct PublicText {
    /// Outer `None` means the reward route was unavailable.
    pub reward_names: Option<Vec<Option<&'static str>>>,
    pub ceremonies: Vec<Option<&'static str>>,
}

impl RewardLife {
    /// Public token for an exact catalog match. Never returns a wire string.
    #[must_use]
    pub fn public_name(&self) -> Option<&'static str> {
        label(self.values.name.as_deref(), REWARDS)
    }
}

impl PlayedRound {
    /// Public ceremony class for an exact catalog match.
    #[must_use]
    pub fn public_ceremony(&self) -> Option<&'static str> {
        label(self.ceremony.as_deref(), CEREMONIES)
    }
}

impl MatchSummary {
    /// Select the publishable reward and ceremony labels only. The original
    /// summary, its other strings and the default gameplay JSON stay private.
    #[must_use]
    pub fn public_text(&self) -> PublicText {
        PublicText {
            reward_names: self
                .rewards
                .as_ref()
                .map(|ledger| ledger.lives.iter().map(RewardLife::public_name).collect()),
            ceremonies: self
                .rounds
                .played
                .iter()
                .map(PlayedRound::public_ceremony)
                .collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_exact_and_cannot_cross_catalogs() {
        for (catalog, other) in [(REWARDS, CEREMONIES), (CEREMONIES, REWARDS)] {
            assert_eq!(label(None, catalog), None);
            for &name in catalog {
                let raw = name.to_owned();
                let published = label(Some(&raw), catalog).unwrap();
                assert_eq!(published, name);
                assert_ne!(published.as_ptr(), raw.as_ptr());
                assert_eq!(label(Some(name), other), None);
                for changed in [
                    format!(" {name}"),
                    format!("{name}\0"),
                    format!("{name}\n"),
                    name.to_lowercase(),
                ] {
                    assert_eq!(label(Some(&changed), catalog), None);
                }
            }
        }
        assert_eq!(label(Some("UnknownCeremony_C"), CEREMONIES), None);
        assert_eq!(label(Some("SP1-K3 Initiated"), REWARDS), None);
        assert_eq!(label(Some("\u{212a}ill"), REWARDS), None);
    }
}

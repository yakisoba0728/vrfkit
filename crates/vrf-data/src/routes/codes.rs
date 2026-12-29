//! Code domains for individual companion values. A union observed across all
//! uses of the same enum can be too wide for a particular call or component.

use super::{Catalog, DeclarationKey, Group, Route, Scope};
use crate::enums;

/// A present argument has exactly this width and one of the listed codes.
/// An empty slice means that the call can only omit this argument.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Codes {
    pub width: u8,
    pub values: &'static [u8],
}

impl Codes {
    pub fn contains(self, code: u8) -> bool {
        self.values.binary_search(&code).is_ok()
    }
}

impl Catalog {
    /// Additional value checks after matching a route's physical declaration.
    /// None means that this API supplies no standalone code domain. It never
    /// authorizes a missing declaration or replaces checks on the full call.
    pub fn route_codes(self, route: Route, key: DeclarationKey<'_>) -> Option<Codes> {
        let admit = self.route(route);
        if !admit.enabled
            || !admit
                .required
                .iter()
                .chain(admit.watch)
                .any(|r| r.matches(key))
        {
            return None;
        }
        let (width, values): (u8, &'static [u8]) = match (route, key.name()) {
            (Route::ZoomTransition, "TransitionState") => match self.scope {
                Scope::Main => (2, &[0, 1, 2]),
                Scope::Checkpoint => (2, &[1, 2]),
            },
            (Route::ZoomCooldown, "CooldownOption")
                if key.group() == "/Script/ShooterGame.AnimatedZoomComponent" =>
            {
                (2, &[1])
            }
            (Route::VoicePriority, "Priority") => {
                let team = key.group().ends_with(":TriggerVOLineToTeam");
                match (team, self.build.version() <= "12.07") {
                    (true, true) => (3, &[1, 2, 3]),
                    (true, false) => (3, &[1, 2, 3, 4]),
                    (false, true) => (3, &[1, 3, 5]),
                    (false, false) => (3, &[1, 3, 4, 5, 6]),
                }
            }
            (Route::BombBeep, "BombTickState") if self.build.version() == "13.09" => (3, &[]),
            (Route::HaloAction, "CommActionEnum")
            | (Route::BombBeep, "BombTickState")
            | (Route::ZoomCooldown, "CooldownOption")
            | (Route::EffectStop, "StopEffectType") => {
                let signature = enums::signature(key.crc())?;
                (signature.width, signature.codes)
            }
            _ => return None,
        };
        Some(Codes { width, values })
    }

    /// A voice event must be in the measured package tree, except for a single
    /// team request on particular releases. GUID parity, outer registration and
    /// source component ownership still require live packet evidence.
    pub fn voice_event(self, function: DeclarationKey<'_>, name: &str, package: &str) -> bool {
        let plan = self.route(Route::VoiceEvent);
        if !plan
            .required
            .iter()
            .any(|r| r.group == Group::Voice && r.matches(function))
        {
            return false;
        }
        let Some((directory, leaf)) = package.rsplit_once('/') else {
            return false;
        };
        name == leaf
            && name.starts_with("Play_")
            && (package.starts_with("/Game/WwiseAudio/Events/VO/")
                || (plan.profile == "bounty_chat"
                    && function.name() == "TriggerVOLineToTeam"
                    && function.group()
                        == "/Game/Audio/VOComponent/AudBountyHunterVOComponent.AudBountyHunterVOComponent_C_ClassNetCache"
                    && directory == "/Game/WwiseAudio/Events/Default_Work_Unit"
                    && name == "Play_VO_BountyHunter_MatchS_Chat_BountyHunterSmonk"))
    }
}

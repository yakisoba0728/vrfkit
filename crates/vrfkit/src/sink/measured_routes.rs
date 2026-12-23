//! Which checksum-gated structured-array routes a replay branch admits.
//!
//! A [`MeasuredArrayRoute`] expands one exact (group, parent, checksum) identity
//! into additive child rows and types children through handle-keyed member
//! tables, so where a build moved a member the route refuses (counted) or
//! leaves children untyped: the gate is per build AND per route. A route is
//! admitted only where it was observed on that build's replays with every array
//! counter at zero and an independent decoder matched every child; unobserved
//! is not verified and stays off. Measurements: docs/LEGACY_BUILD_SUPPORT.md.

/// One measured structured-array route.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum MeasuredArrayRoute {
    /// `OwnerExclusivePlayerInfo.AllPlayersObfuscatedPlayerInformation`.
    AllPlayersObfuscatedPlayerInformation,
    /// `OwnerExclusivePlayerInfo.TrackedRewards`.
    TrackedRewards,
    /// `PersonalizationComponent.SelectedV2`.
    SelectedV2,
    /// `PlayerMatchStatsComponent.KillData`.
    KillData,
    /// `EffectManagerComponent.ServerActiveEffects`.
    ServerActiveEffects,
    /// `FiniteSpeedMovementComponent.RequestedIgnoreActors`.
    RequestedIgnoreActors,
    /// `BlindManagerComponent.ActiveBlinds`.
    ActiveBlinds,
    /// `MulticastSetPath.NetworkedProjectilePath` (an RPC parameter array).
    NetworkedProjectilePath,
    /// `Clay_PC_C.FocusProjectiles`, gated on both live declarations.
    FocusProjectiles,
    /// `ShooterCharacterVisionComponent.VisibleCharacterOverrides`.
    VisibleCharacterOverrides,
    /// `UsableComponent.AuthUsingCharacters`.
    AuthUsingCharacters,
    /// `AresAbilitySystemComponent.SpawnedAttributes`.
    SpawnedAttributes,
    /// `SoundTheAlarm.SpottedCharactersOnDeath` (an RPC parameter array).
    SpottedCharactersOnDeath,
    /// The `EffectLocations` vectors of `AbilityCastsThisRound`.
    AbilityEffectLocations,
    /// `ActorListTransitionContext.Actors` (single object-reference member).
    ActorListActors,
    /// `PlayspaceComponent.AuthPlayspaces` (single object-reference member).
    PlayspaceAuthPlayspaces,
    /// `AimToolingPointsTargetComponent.AttachChildren` (single object member).
    AttachChildren,
    /// `AttachmentDataAssets` (single object member; group ignored).
    AttachmentDataAssets,
}

impl MeasuredArrayRoute {
    /// Every route, in declaration order.
    #[cfg(test)]
    pub(super) const ALL: [Self; 18] = [
        Self::AllPlayersObfuscatedPlayerInformation,
        Self::TrackedRewards,
        Self::SelectedV2,
        Self::KillData,
        Self::ServerActiveEffects,
        Self::RequestedIgnoreActors,
        Self::ActiveBlinds,
        Self::NetworkedProjectilePath,
        Self::FocusProjectiles,
        Self::VisibleCharacterOverrides,
        Self::AuthUsingCharacters,
        Self::SpawnedAttributes,
        Self::SpottedCharactersOnDeath,
        Self::AbilityEffectLocations,
        Self::ActorListActors,
        Self::PlayspaceAuthPlayspaces,
        Self::AttachChildren,
        Self::AttachmentDataAssets,
    ];

    /// Whether a leaf this route's rules refuse drops the whole array
    /// (counted in `array_leaf_decode_errors`) instead of leaving it raw.
    pub(super) const fn is_all_or_nothing(self) -> bool {
        matches!(
            self,
            Self::ActiveBlinds
                | Self::VisibleCharacterOverrides
                | Self::AuthUsingCharacters
                | Self::SpawnedAttributes
        )
    }

    const fn bit(self) -> u32 {
        1 << (self as u8)
    }
}

/// Which nested-array wire layout family a replay branch uses.
///
/// Releases 13.10 and later move the members of the combat-round and
/// life-change struct arrays, so those arrays decode with a second schema
/// ([`Self::Release1310`]). Every supported branch is classified by name in
/// [`Self::pinned`], so a new build must be placed in a family deliberately.
/// Pinned by `layouts_are_pinned_for_every_supported_branch`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum NestedArrayLayout {
    /// 11.06-13.09 member layout, and the fallback for an unregistered branch.
    Legacy,
    /// The 13.10, 13.11 and China 13.11 member layout.
    Release1310,
}

impl NestedArrayLayout {
    /// The family measured for `branch`; `None` for a branch with no pin, which
    /// the tests pin as exactly the branches `vrf_transform` does not register.
    /// No wildcard arm covers a supported branch: each is listed.
    pub(super) fn pinned(branch: &str) -> Option<Self> {
        match branch {
            "++Ares-Core+release-11.06"
            | "++Ares-Core+release-11.07"
            | "++Ares-Core+release-11.08"
            | "++Ares-Core+release-11.09"
            | "++Ares-Core+release-11.10"
            | "++Ares-Core+release-11.11"
            | "++Ares-Core+release-12.00"
            | "++Ares-Core+release-12.01"
            | "++Ares-Core+release-12.02"
            | "++Ares-Core+release-12.03"
            | "++Ares-Core+release-12.04"
            | "++Ares-Core+release-12.05"
            | "++Ares-Core+release-12.06"
            | "++Ares-Core+release-12.07"
            | "++Ares-Core+release-12.08"
            | "++Ares-Core+release-12.09"
            | "++Ares-Core+release-12.10"
            | "++Ares-Core+release-12.11"
            | "++Ares-Core+release-13.00"
            | "++Ares-Core+release-13.01"
            | "++Ares-Core+release-13.02"
            | "++Ares-Core+release-13.04"
            | "++Ares-Core+release-13.05"
            | "++Ares-Core+release-13.06"
            | "++Ares-Core+release-13.08"
            | "++Ares-Core+release-13.09" => Some(Self::Legacy),
            "++Ares-Core+release-13.10"
            | "++Ares-Core+release-13.11"
            | "++Ares-Core+release-china-13.11" => Some(Self::Release1310),
            _ => None,
        }
    }

    /// The layout to decode `branch` with: an unpinned branch keeps the legacy
    /// layout, as it did before the family was named (its routes stay off
    /// through [`MeasuredArrayRoutes::for_branch`] as well).
    pub(super) fn for_branch(branch: &str) -> Self {
        Self::pinned(branch).unwrap_or(Self::Legacy)
    }

    /// Whether the 13.10 member layouts apply.
    pub(super) const fn is_release_1310(self) -> bool {
        matches!(self, Self::Release1310)
    }
}

/// A replay branch's admitted routes and nested-array layout, both resolved
/// from the branch string. A pass computes it once; resolving it per packet
/// compared the branch against every pinned name 530,000 times per replay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ArrayRoutePlan {
    routes: MeasuredArrayRoutes,
    layout: NestedArrayLayout,
}

impl ArrayRoutePlan {
    /// The plan for `branch`; an unknown branch admits no route and keeps the
    /// legacy layout.
    pub(crate) fn for_branch(branch: &str) -> Self {
        Self {
            routes: MeasuredArrayRoutes::for_branch(branch),
            layout: NestedArrayLayout::for_branch(branch),
        }
    }

    pub(super) const fn routes(self) -> MeasuredArrayRoutes {
        self.routes
    }

    pub(super) const fn layout(self) -> NestedArrayLayout {
        self.layout
    }
}

/// The set of routes admitted for one replay branch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) struct MeasuredArrayRoutes(u32);

impl MeasuredArrayRoutes {
    /// No route: every parent stays one raw row, and no child is emitted.
    pub(super) const NONE: Self = Self(0);

    const fn of(routes: &[MeasuredArrayRoute]) -> Self {
        let mut bits = 0;
        let mut i = 0;
        while i < routes.len() {
            bits |= routes[i].bit();
            i += 1;
        }
        Self(bits)
    }

    /// The routes admitted for `branch` (the header's branch string); an unknown
    /// branch admits nothing. Pinned by `routes_are_pinned_for_every_supported_branch`.
    /// Legacy entries: all 48 11.06-12.09 replays (three per build) and the
    /// single public 12.10/12.11/13.00 fixtures, main stream and checkpoints.
    /// Held back:
    ///
    /// - `AllPlayersObfuscatedPlayerInformation`, `TrackedRewards` < 12.04: handles +3.
    /// - `SelectedV2` 11.06-11.08: a zero-width `DynamicMappings` at 13 moves the nested array.
    /// - `ActiveBlinds`, every legacy build: `SourceID`/`EffectID` swapped through 12.04,
    ///   9-bit hardcoded-name `SourceID`s from 12.05; refusals move `array_leaf_decode_errors`.
    /// - Any route with no child observed on a build (the path on 11.06, 12.06, 12.07, 13.08).
    ///
    /// See BUILD_VERIFICATION.md for the 13.11 check of all nine routes.
    ///
    /// The three property-array routes (`VisibleCharacterOverrides`,
    /// `AuthUsingCharacters`, `SpawnedAttributes`) are admitted separately, by
    /// [`Self::property_routes`].
    pub(super) fn for_branch(branch: &str) -> Self {
        Self(
            Self::structured_routes(branch).0
                | Self::property_routes(branch).0
                | Self::nested_routes(branch).0,
        )
    }

    /// The two routes added after the property arrays: the RPC parameter array
    /// `SoundTheAlarm.SpottedCharactersOnDeath` and the `EffectLocations`
    /// vectors inside `AbilityCastsThisRound`. A build is listed only where a
    /// replay carried the array and every counter stayed at zero.
    fn nested_routes(branch: &str) -> Self {
        use MeasuredArrayRoute::{AbilityEffectLocations, SpottedCharactersOnDeath};
        match branch {
            "++Ares-Core+release-11.06"
            | "++Ares-Core+release-11.07"
            | "++Ares-Core+release-11.08"
            | "++Ares-Core+release-11.09"
            | "++Ares-Core+release-11.10"
            | "++Ares-Core+release-11.11"
            | "++Ares-Core+release-12.00"
            | "++Ares-Core+release-12.01"
            | "++Ares-Core+release-12.02"
            | "++Ares-Core+release-12.03"
            | "++Ares-Core+release-12.04"
            | "++Ares-Core+release-12.05"
            | "++Ares-Core+release-12.06"
            | "++Ares-Core+release-12.07"
            | "++Ares-Core+release-12.08"
            | "++Ares-Core+release-12.09"
            | "++Ares-Core+release-13.01"
            | "++Ares-Core+release-13.02"
            | "++Ares-Core+release-13.04"
            | "++Ares-Core+release-13.05"
            | "++Ares-Core+release-13.06"
            | "++Ares-Core+release-13.08"
            | "++Ares-Core+release-13.09"
            | "++Ares-Core+release-13.10"
            | "++Ares-Core+release-13.11"
            | "++Ares-Core+release-china-13.11" => {
                Self::of(&[SpottedCharactersOnDeath, AbilityEffectLocations])
            }
            _ => Self::NONE,
        }
    }

    /// The object-reference property arrays, on the builds a replay carried
    /// them with every array counter at zero (the rest stay off).
    /// `SpawnedAttributes` is on all 29 builds; `AuthUsingCharacters`,
    /// `AttachChildren` and `AttachmentDataAssets` are unobserved on 12.10,
    /// 12.11 and 13.00; `VisibleCharacterOverrides` is unobserved on 11.09,
    /// 12.06, 12.09, 12.10, 12.11 and 13.00.
    fn property_routes(branch: &str) -> Self {
        use MeasuredArrayRoute::{
            AttachChildren, AttachmentDataAssets, AuthUsingCharacters, SpawnedAttributes,
            VisibleCharacterOverrides,
        };
        const ALL3: &[MeasuredArrayRoute] = &[
            VisibleCharacterOverrides,
            AuthUsingCharacters,
            SpawnedAttributes,
            AttachChildren,
            AttachmentDataAssets,
        ];
        const NO_VISIBLE: &[MeasuredArrayRoute] = &[
            AuthUsingCharacters,
            SpawnedAttributes,
            AttachChildren,
            AttachmentDataAssets,
        ];
        const ONLY_SPAWNED: &[MeasuredArrayRoute] = &[SpawnedAttributes];
        match branch {
            "++Ares-Core+release-11.06"
            | "++Ares-Core+release-11.07"
            | "++Ares-Core+release-11.08"
            | "++Ares-Core+release-11.10"
            | "++Ares-Core+release-11.11"
            | "++Ares-Core+release-12.00"
            | "++Ares-Core+release-12.01"
            | "++Ares-Core+release-12.02"
            | "++Ares-Core+release-12.03"
            | "++Ares-Core+release-12.04"
            | "++Ares-Core+release-12.05"
            | "++Ares-Core+release-12.07"
            | "++Ares-Core+release-12.08"
            | "++Ares-Core+release-13.01"
            | "++Ares-Core+release-13.02"
            | "++Ares-Core+release-13.04"
            | "++Ares-Core+release-13.05"
            | "++Ares-Core+release-13.06"
            | "++Ares-Core+release-13.08"
            | "++Ares-Core+release-13.09"
            | "++Ares-Core+release-13.10"
            | "++Ares-Core+release-13.11"
            | "++Ares-Core+release-china-13.11" => Self::of(ALL3),
            "++Ares-Core+release-11.09"
            | "++Ares-Core+release-12.06"
            | "++Ares-Core+release-12.09" => Self::of(NO_VISIBLE),
            "++Ares-Core+release-12.10"
            | "++Ares-Core+release-12.11"
            | "++Ares-Core+release-13.00" => Self::of(ONLY_SPAWNED),
            _ => Self::NONE,
        }
    }

    /// The nine structured-array routes.
    fn structured_routes(branch: &str) -> Self {
        use MeasuredArrayRoute::{
            ActiveBlinds, ActorListActors, AllPlayersObfuscatedPlayerInformation as PlayerInfo,
            FocusProjectiles, KillData, NetworkedProjectilePath as ProjectilePath,
            PlayspaceAuthPlayspaces, RequestedIgnoreActors, SelectedV2, ServerActiveEffects,
            TrackedRewards,
        };
        match branch {
            "++Ares-Core+release-13.11" | "++Ares-Core+release-china-13.11" => Self::of(&[
                PlayerInfo,
                TrackedRewards,
                SelectedV2,
                KillData,
                ServerActiveEffects,
                RequestedIgnoreActors,
                ActiveBlinds,
                ProjectilePath,
                FocusProjectiles,
                ActorListActors,
                PlayspaceAuthPlayspaces,
            ]),
            "++Ares-Core+release-11.06" => Self::of(&[
                KillData,
                ServerActiveEffects,
                RequestedIgnoreActors,
                FocusProjectiles,
                ActorListActors,
                PlayspaceAuthPlayspaces,
            ]),
            "++Ares-Core+release-11.07" | "++Ares-Core+release-11.08" => Self::of(&[
                KillData,
                ServerActiveEffects,
                RequestedIgnoreActors,
                ProjectilePath,
                FocusProjectiles,
                ActorListActors,
                PlayspaceAuthPlayspaces,
            ]),
            "++Ares-Core+release-11.09"
            | "++Ares-Core+release-11.10"
            | "++Ares-Core+release-11.11"
            | "++Ares-Core+release-12.00"
            | "++Ares-Core+release-12.01"
            | "++Ares-Core+release-12.02"
            | "++Ares-Core+release-12.03" => Self::of(&[
                SelectedV2,
                KillData,
                ServerActiveEffects,
                RequestedIgnoreActors,
                ProjectilePath,
                FocusProjectiles,
                ActorListActors,
                PlayspaceAuthPlayspaces,
            ]),
            "++Ares-Core+release-12.04" => Self::of(&[
                PlayerInfo,
                TrackedRewards,
                SelectedV2,
                KillData,
                ServerActiveEffects,
                RequestedIgnoreActors,
                ProjectilePath,
                FocusProjectiles,
                ActorListActors,
                PlayspaceAuthPlayspaces,
            ]),
            // FocusProjectiles: every character PC declares the array (45/46
            // on 12.04+, 47/48 on 11.06-12.03) and every parent parsed on
            // every build except 12.10, 12.11 and 13.00, whose fixtures carry
            // no character PC and stay off.
            "++Ares-Core+release-12.05"
            | "++Ares-Core+release-12.08"
            | "++Ares-Core+release-12.09" => Self::of(&[
                PlayerInfo,
                TrackedRewards,
                SelectedV2,
                KillData,
                ServerActiveEffects,
                RequestedIgnoreActors,
                ProjectilePath,
                FocusProjectiles,
                ActorListActors,
                PlayspaceAuthPlayspaces,
            ]),
            "++Ares-Core+release-12.06" => Self::of(&[
                PlayerInfo,
                TrackedRewards,
                SelectedV2,
                KillData,
                ServerActiveEffects,
                RequestedIgnoreActors,
                FocusProjectiles,
                ActorListActors,
                PlayspaceAuthPlayspaces,
            ]),
            "++Ares-Core+release-12.07" => Self::of(&[
                PlayerInfo,
                TrackedRewards,
                SelectedV2,
                KillData,
                ServerActiveEffects,
                RequestedIgnoreActors,
                FocusProjectiles,
                ActorListActors,
                PlayspaceAuthPlayspaces,
            ]),
            "++Ares-Core+release-12.10"
            | "++Ares-Core+release-12.11"
            | "++Ares-Core+release-13.00" => Self::of(&[
                PlayerInfo,
                TrackedRewards,
                SelectedV2,
                ServerActiveEffects,
                PlayspaceAuthPlayspaces,
            ]),
            // The builds every route was first measured on.
            "++Ares-Core+release-13.01"
            | "++Ares-Core+release-13.02"
            | "++Ares-Core+release-13.04"
            | "++Ares-Core+release-13.05"
            | "++Ares-Core+release-13.06"
            | "++Ares-Core+release-13.10" => Self::of(&[
                PlayerInfo,
                TrackedRewards,
                SelectedV2,
                KillData,
                ServerActiveEffects,
                RequestedIgnoreActors,
                ActiveBlinds,
                ProjectilePath,
                FocusProjectiles,
                ActorListActors,
                PlayspaceAuthPlayspaces,
            ]),
            "++Ares-Core+release-13.09" => Self::of(&[
                PlayerInfo,
                TrackedRewards,
                SelectedV2,
                KillData,
                ServerActiveEffects,
                RequestedIgnoreActors,
                ActiveBlinds,
                ProjectilePath,
                FocusProjectiles,
                ActorListActors,
                PlayspaceAuthPlayspaces,
            ]),
            // The one sample declares no MulticastSetPath group: the path is unobserved.
            "++Ares-Core+release-13.08" => Self::of(&[
                PlayerInfo,
                TrackedRewards,
                SelectedV2,
                KillData,
                ServerActiveEffects,
                RequestedIgnoreActors,
                ActiveBlinds,
                FocusProjectiles,
                ActorListActors,
                PlayspaceAuthPlayspaces,
            ]),
            _ => Self::NONE,
        }
    }

    /// Whether `route` may expand its parent on this branch.
    pub(super) fn admits(self, route: MeasuredArrayRoute) -> bool {
        self.0 & route.bit() != 0
    }
}

#[cfg(test)]
mod tests {
    use super::MeasuredArrayRoute as Route;
    use super::MeasuredArrayRoutes;
    use super::NestedArrayLayout::{self, Legacy, Release1310};
    use Route::{
        ActiveBlinds, ActorListActors, AllPlayersObfuscatedPlayerInformation as PlayerInfo,
        AttachChildren, AttachmentDataAssets, FocusProjectiles, KillData,
        NetworkedProjectilePath as ProjectilePath, PlayspaceAuthPlayspaces, RequestedIgnoreActors,
        SelectedV2, ServerActiveEffects, TrackedRewards,
    };

    /// 13.09: every structured route.
    const ALL: &[Route] = &[
        PlayerInfo,
        TrackedRewards,
        SelectedV2,
        KillData,
        ServerActiveEffects,
        RequestedIgnoreActors,
        ActiveBlinds,
        ProjectilePath,
        FocusProjectiles,
        ActorListActors,
        PlayspaceAuthPlayspaces,
    ];
    /// 11.06: the path is unobserved and SelectedV2's layout differs.
    const B1106: &[Route] = &[
        KillData,
        ServerActiveEffects,
        RequestedIgnoreActors,
        FocusProjectiles,
        ActorListActors,
        PlayspaceAuthPlayspaces,
    ];
    /// 11.07-11.08: SelectedV2's nested attachment handle moved.
    const B1107: &[Route] = &[
        KillData,
        ServerActiveEffects,
        RequestedIgnoreActors,
        ProjectilePath,
        FocusProjectiles,
        ActorListActors,
        PlayspaceAuthPlayspaces,
    ];
    /// 11.09-12.03: the OwnerExclusivePlayerInfo handles are shifted by +3.
    const B1109: &[Route] = &[
        SelectedV2,
        KillData,
        ServerActiveEffects,
        RequestedIgnoreActors,
        ProjectilePath,
        FocusProjectiles,
        ActorListActors,
        PlayspaceAuthPlayspaces,
    ];
    /// 12.04: everything but ActiveBlinds.
    const B1204: &[Route] = &[
        PlayerInfo,
        TrackedRewards,
        SelectedV2,
        KillData,
        ServerActiveEffects,
        RequestedIgnoreActors,
        ProjectilePath,
        FocusProjectiles,
        ActorListActors,
        PlayspaceAuthPlayspaces,
    ];
    /// 12.05, 12.08 and 12.09 qualify FocusProjectiles but not ActiveBlinds.
    const B1205: &[Route] = &[
        PlayerInfo,
        TrackedRewards,
        SelectedV2,
        KillData,
        ServerActiveEffects,
        RequestedIgnoreActors,
        ProjectilePath,
        FocusProjectiles,
        ActorListActors,
        PlayspaceAuthPlayspaces,
    ];
    /// 13.01-13.06, 13.10, 13.11 and china 13.11: every structured route.
    const B1311: &[Route] = &[
        PlayerInfo,
        TrackedRewards,
        SelectedV2,
        KillData,
        ServerActiveEffects,
        RequestedIgnoreActors,
        ActiveBlinds,
        ProjectilePath,
        FocusProjectiles,
        ActorListActors,
        PlayspaceAuthPlayspaces,
    ];
    /// 12.07: no projectile path in any sample.
    const B1207: &[Route] = &[
        PlayerInfo,
        TrackedRewards,
        SelectedV2,
        KillData,
        ServerActiveEffects,
        RequestedIgnoreActors,
        FocusProjectiles,
        ActorListActors,
        PlayspaceAuthPlayspaces,
    ];
    /// 12.06: as 12.07.
    const B1206: &[Route] = &[
        PlayerInfo,
        TrackedRewards,
        SelectedV2,
        KillData,
        ServerActiveEffects,
        RequestedIgnoreActors,
        FocusProjectiles,
        ActorListActors,
        PlayspaceAuthPlayspaces,
    ];
    /// 12.10, 12.11 and 13.00: the only four routes their one fixture holds.
    const FIXTURE: &[Route] = &[
        PlayerInfo,
        TrackedRewards,
        SelectedV2,
        ServerActiveEffects,
        PlayspaceAuthPlayspaces,
    ];
    /// 13.08: every route but the path, which its one sample never declares,
    /// plus FocusProjectiles.
    const B1308: &[Route] = &[
        PlayerInfo,
        TrackedRewards,
        SelectedV2,
        KillData,
        ServerActiveEffects,
        RequestedIgnoreActors,
        ActiveBlinds,
        FocusProjectiles,
        ActorListActors,
        PlayspaceAuthPlayspaces,
    ];

    /// Every supported branch and the routes it admits, in the order of
    /// `vrf_transform::ALL_VERSIONS`. A change to the gate is a change to this
    /// table, made together with the measurement that justifies it.
    const PINNED: &[(&str, &[Route])] = &[
        ("++Ares-Core+release-11.06", B1106),
        ("++Ares-Core+release-11.07", B1107),
        ("++Ares-Core+release-11.08", B1107),
        ("++Ares-Core+release-11.09", B1109),
        ("++Ares-Core+release-11.10", B1109),
        ("++Ares-Core+release-11.11", B1109),
        ("++Ares-Core+release-12.00", B1109),
        ("++Ares-Core+release-12.01", B1109),
        ("++Ares-Core+release-12.02", B1109),
        ("++Ares-Core+release-12.03", B1109),
        ("++Ares-Core+release-12.04", B1204),
        ("++Ares-Core+release-12.05", B1205),
        ("++Ares-Core+release-12.06", B1206),
        ("++Ares-Core+release-12.07", B1207),
        ("++Ares-Core+release-12.08", B1205),
        ("++Ares-Core+release-12.09", B1205),
        ("++Ares-Core+release-12.10", FIXTURE),
        ("++Ares-Core+release-12.11", FIXTURE),
        ("++Ares-Core+release-13.00", FIXTURE),
        ("++Ares-Core+release-13.01", B1311),
        ("++Ares-Core+release-13.02", B1311),
        ("++Ares-Core+release-13.04", B1311),
        ("++Ares-Core+release-13.05", B1311),
        ("++Ares-Core+release-13.06", B1311),
        ("++Ares-Core+release-13.08", B1308),
        ("++Ares-Core+release-13.09", ALL),
        ("++Ares-Core+release-13.10", B1311),
        ("++Ares-Core+release-13.11", B1311),
        ("++Ares-Core+release-china-13.11", B1311),
    ];

    #[test]
    fn routes_are_pinned_for_every_supported_branch() {
        // One row per supported branch: a newly supported build must be
        // placed in the table deliberately, even if it admits nothing.
        let supported: Vec<&str> = vrf_transform::ALL_VERSIONS
            .iter()
            .map(|version| version.branch())
            .collect();
        let pinned: Vec<&str> = PINNED.iter().map(|(branch, _)| *branch).collect();
        assert_eq!(pinned, supported);

        for (branch, routes) in PINNED {
            let admitted = MeasuredArrayRoutes::for_branch(branch);
            for route in Route::ALL {
                if PROPERTY_ROUTES.contains(&route) || NESTED_ROUTES.contains(&route) {
                    continue;
                }
                assert_eq!(
                    admitted.admits(route),
                    routes.contains(&route),
                    "{branch}: {route:?}"
                );
            }
        }
    }

    /// The property-array routes, pinned apart from the structured ones.
    const PROPERTY_ROUTES: [Route; 5] = [
        Route::VisibleCharacterOverrides,
        Route::AuthUsingCharacters,
        Route::SpawnedAttributes,
        AttachChildren,
        AttachmentDataAssets,
    ];

    /// The two nested/parameter-array routes, pinned apart from the rest.
    const NESTED_ROUTES: [Route; 2] = [
        Route::SpottedCharactersOnDeath,
        Route::AbilityEffectLocations,
    ];

    /// Every build whose replays declared and parsed both nested routes clean;
    /// 12.10, 12.11 and 13.00 never declared them.
    #[test]
    fn nested_routes_are_pinned_for_every_supported_branch() {
        let off = [
            "++Ares-Core+release-12.10",
            "++Ares-Core+release-12.11",
            "++Ares-Core+release-13.00",
        ];
        let mut on = 0;
        for version in vrf_transform::ALL_VERSIONS {
            let branch = version.branch();
            let admitted = MeasuredArrayRoutes::for_branch(branch);
            for route in NESTED_ROUTES {
                assert_eq!(
                    admitted.admits(route),
                    !off.contains(&branch),
                    "{branch}: {route:?}"
                );
            }
            on += usize::from(!off.contains(&branch));
        }
        assert_eq!(on, vrf_transform::ALL_VERSIONS.len() - off.len());
        assert!(on > 0);
    }

    /// `(build, VisibleCharacterOverrides, AuthUsingCharacters, SpawnedAttributes,
    /// AttachChildren, AttachmentDataAssets)` for every supported branch: each
    /// `false` is a build whose replays never carried that array, so the route
    /// stays off there.
    const PROPERTY_PINNED: &[(&str, bool, bool, bool, bool, bool)] = &[
        ("++Ares-Core+release-11.06", true, true, true, true, true),
        ("++Ares-Core+release-11.07", true, true, true, true, true),
        ("++Ares-Core+release-11.08", true, true, true, true, true),
        ("++Ares-Core+release-11.09", false, true, true, true, true),
        ("++Ares-Core+release-11.10", true, true, true, true, true),
        ("++Ares-Core+release-11.11", true, true, true, true, true),
        ("++Ares-Core+release-12.00", true, true, true, true, true),
        ("++Ares-Core+release-12.01", true, true, true, true, true),
        ("++Ares-Core+release-12.02", true, true, true, true, true),
        ("++Ares-Core+release-12.03", true, true, true, true, true),
        ("++Ares-Core+release-12.04", true, true, true, true, true),
        ("++Ares-Core+release-12.05", true, true, true, true, true),
        ("++Ares-Core+release-12.06", false, true, true, true, true),
        ("++Ares-Core+release-12.07", true, true, true, true, true),
        ("++Ares-Core+release-12.08", true, true, true, true, true),
        ("++Ares-Core+release-12.09", false, true, true, true, true),
        (
            "++Ares-Core+release-12.10",
            false,
            false,
            true,
            false,
            false,
        ),
        (
            "++Ares-Core+release-12.11",
            false,
            false,
            true,
            false,
            false,
        ),
        (
            "++Ares-Core+release-13.00",
            false,
            false,
            true,
            false,
            false,
        ),
        ("++Ares-Core+release-13.01", true, true, true, true, true),
        ("++Ares-Core+release-13.02", true, true, true, true, true),
        ("++Ares-Core+release-13.04", true, true, true, true, true),
        ("++Ares-Core+release-13.05", true, true, true, true, true),
        ("++Ares-Core+release-13.06", true, true, true, true, true),
        ("++Ares-Core+release-13.08", true, true, true, true, true),
        ("++Ares-Core+release-13.09", true, true, true, true, true),
        ("++Ares-Core+release-13.10", true, true, true, true, true),
        ("++Ares-Core+release-13.11", true, true, true, true, true),
        (
            "++Ares-Core+release-china-13.11",
            true,
            true,
            true,
            true,
            true,
        ),
    ];

    #[test]
    fn property_routes_are_pinned_for_every_supported_branch() {
        let supported: Vec<&str> = vrf_transform::ALL_VERSIONS
            .iter()
            .map(|version| version.branch())
            .collect();
        let pinned: Vec<&str> = PROPERTY_PINNED.iter().map(|row| row.0).collect();
        assert_eq!(pinned, supported);
        for &(branch, visible, auth, spawned, attach, assets) in PROPERTY_PINNED {
            let admitted = MeasuredArrayRoutes::for_branch(branch);
            assert_eq!(
                admitted.admits(Route::VisibleCharacterOverrides),
                visible,
                "{branch}"
            );
            assert_eq!(
                admitted.admits(Route::AuthUsingCharacters),
                auth,
                "{branch}"
            );
            assert_eq!(
                admitted.admits(Route::SpawnedAttributes),
                spawned,
                "{branch}"
            );
            assert_eq!(admitted.admits(AttachChildren), attach, "{branch}");
            assert_eq!(admitted.admits(AttachmentDataAssets), assets, "{branch}");
        }
        // Not vacuous: each route is on somewhere and off somewhere.
        for column in [
            |r: &(&str, bool, bool, bool, bool, bool)| r.1,
            |r: &(&str, bool, bool, bool, bool, bool)| r.2,
            |r: &(&str, bool, bool, bool, bool, bool)| r.4,
            |r: &(&str, bool, bool, bool, bool, bool)| r.5,
        ] {
            assert!(PROPERTY_PINNED.iter().any(column));
            assert!(!PROPERTY_PINNED.iter().all(column));
        }
    }

    /// Every supported branch and its nested-array layout family, in the order
    /// of `vrf_transform::ALL_VERSIONS`. A new build is a new row here, with
    /// the measurement that puts it in a family.
    const LAYOUTS: &[(&str, NestedArrayLayout)] = &[
        ("++Ares-Core+release-11.06", Legacy),
        ("++Ares-Core+release-11.07", Legacy),
        ("++Ares-Core+release-11.08", Legacy),
        ("++Ares-Core+release-11.09", Legacy),
        ("++Ares-Core+release-11.10", Legacy),
        ("++Ares-Core+release-11.11", Legacy),
        ("++Ares-Core+release-12.00", Legacy),
        ("++Ares-Core+release-12.01", Legacy),
        ("++Ares-Core+release-12.02", Legacy),
        ("++Ares-Core+release-12.03", Legacy),
        ("++Ares-Core+release-12.04", Legacy),
        ("++Ares-Core+release-12.05", Legacy),
        ("++Ares-Core+release-12.06", Legacy),
        ("++Ares-Core+release-12.07", Legacy),
        ("++Ares-Core+release-12.08", Legacy),
        ("++Ares-Core+release-12.09", Legacy),
        ("++Ares-Core+release-12.10", Legacy),
        ("++Ares-Core+release-12.11", Legacy),
        ("++Ares-Core+release-13.00", Legacy),
        ("++Ares-Core+release-13.01", Legacy),
        ("++Ares-Core+release-13.02", Legacy),
        ("++Ares-Core+release-13.04", Legacy),
        ("++Ares-Core+release-13.05", Legacy),
        ("++Ares-Core+release-13.06", Legacy),
        ("++Ares-Core+release-13.08", Legacy),
        ("++Ares-Core+release-13.09", Legacy),
        ("++Ares-Core+release-13.10", Release1310),
        ("++Ares-Core+release-13.11", Release1310),
        ("++Ares-Core+release-china-13.11", Release1310),
    ];

    #[test]
    fn layouts_are_pinned_for_every_supported_branch() {
        let supported: Vec<&str> = vrf_transform::ALL_VERSIONS
            .iter()
            .map(|version| version.branch())
            .collect();
        let pinned: Vec<&str> = LAYOUTS.iter().map(|(branch, _)| *branch).collect();
        assert_eq!(
            pinned, supported,
            "classify every registered build's layout family"
        );
        for (branch, layout) in LAYOUTS {
            assert_eq!(NestedArrayLayout::pinned(branch), Some(*layout), "{branch}");
            assert_eq!(NestedArrayLayout::for_branch(branch), *layout, "{branch}");
            assert_eq!(layout.is_release_1310(), *layout == Release1310, "{branch}");
        }
        // Not vacuous: both families are in use.
        assert!(LAYOUTS.iter().any(|(_, layout)| *layout == Legacy));
        assert!(LAYOUTS.iter().any(|(_, layout)| *layout == Release1310));
    }

    #[test]
    fn unknown_branches_have_no_pinned_layout_and_decode_legacy() {
        for branch in [
            "",
            "13.11",
            "++Ares-Core+release-13.07",
            "++Ares-Core+release-13.12",
            "++Ares-Core+release-china-13.12",
            "++Ares-Core+release-china-13.10",
            "++Ares-Core+release-13.11 ",
        ] {
            assert_eq!(NestedArrayLayout::pinned(branch), None, "{branch:?}");
            assert_eq!(NestedArrayLayout::for_branch(branch), Legacy, "{branch:?}");
        }
    }

    #[test]
    fn unknown_branches_admit_no_route() {
        for branch in [
            "",
            "13.05",
            "++Ares-Core+release-13.07",
            "++Ares-Core+release-13.12",
            "++Ares-Core+release-12.12",
            "++Ares-Core+release-13.05 ",
        ] {
            let admitted = MeasuredArrayRoutes::for_branch(branch);
            assert_eq!(admitted, MeasuredArrayRoutes::NONE, "{branch:?}");
            for route in Route::ALL {
                assert!(!admitted.admits(route), "{branch:?}: {route:?}");
            }
        }
    }
}

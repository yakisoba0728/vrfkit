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

    /// Require exact framing and an admitted declaration and width for every
    /// member before emitting any children. Once admitted, a value decode
    /// failure leaves that child's raw bytes intact.
    pub(super) const fn requires_exact_members(self) -> bool {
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
/// `ArrayRoutePlan::pinned`. The independent layout test requires a pin
/// for each newly supported build.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum NestedArrayLayout {
    /// 11.06-13.09 member layout, and the fallback for an unregistered branch.
    Legacy,
    /// The 13.10, 13.11 and China 13.11 member layout.
    Release1310,
}

impl NestedArrayLayout {
    /// Whether the 13.10 member layouts apply.
    pub(super) const fn is_release_1310(self) -> bool {
        matches!(self, Self::Release1310)
    }
}

/// A replay branch's admitted routes and nested-array layout, both resolved
/// from the branch string once per pass. Looking up the branch per packet
/// repeated this work 530,000 times on the reference replay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ArrayRoutePlan {
    routes: MeasuredArrayRoutes,
    layout: NestedArrayLayout,
}

impl ArrayRoutePlan {
    /// An unknown branch admits no measured route and keeps the legacy layout.
    pub(crate) fn for_branch(branch: &str) -> Self {
        Self::pinned(branch).unwrap_or(Self {
            routes: MeasuredArrayRoutes::NONE,
            layout: NestedArrayLayout::Legacy,
        })
    }

    /// Each supported branch selects both a wire layout and a positive list
    /// of measured routes. The independent test tables pin all 18 decisions
    /// per branch, including routes missing from a single-build fixture.
    fn pinned(branch: &str) -> Option<Self> {
        use MeasuredArrayRoute::{
            AbilityEffectLocations, ActiveBlinds, ActorListActors,
            AllPlayersObfuscatedPlayerInformation, AttachChildren, AttachmentDataAssets,
            AuthUsingCharacters, FocusProjectiles, KillData, NetworkedProjectilePath as Path,
            PlayspaceAuthPlayspaces, RequestedIgnoreActors, SelectedV2, ServerActiveEffects,
            SpawnedAttributes, SpottedCharactersOnDeath, TrackedRewards,
            VisibleCharacterOverrides as Visible,
        };
        use NestedArrayLayout::{Legacy, Release1310};

        const COMMON: MeasuredArrayRoutes = MeasuredArrayRoutes::NONE.with(&[
            ServerActiveEffects,
            SpawnedAttributes,
            PlayspaceAuthPlayspaces,
        ]);
        // The 12.10, 12.11 and 13.00 fixtures carry no character PC.
        const FIXTURES: MeasuredArrayRoutes = COMMON.with(&[
            AllPlayersObfuscatedPlayerInformation,
            TrackedRewards,
            SelectedV2,
        ]);
        const CHARACTERS: MeasuredArrayRoutes = COMMON.with(&[
            KillData,
            RequestedIgnoreActors,
            FocusProjectiles,
            ActorListActors,
            AuthUsingCharacters,
            AttachChildren,
            AttachmentDataAssets,
            SpottedCharactersOnDeath,
            AbilityEffectLocations,
        ]);
        // DynamicMappings shifts the nested SelectedV2 handle on 11.06-11.08.
        const SELECTED: MeasuredArrayRoutes = CHARACTERS.with(&[SelectedV2]);
        // The two OwnerExclusivePlayerInfo arrays use different handles before 12.04.
        const OWNER: MeasuredArrayRoutes =
            SELECTED.with(&[AllPlayersObfuscatedPlayerInformation, TrackedRewards]);
        // Through 12.04 the SourceID and EffectID handles are swapped.
        // Later 12.x builds have a hardcoded SourceID with a different width.
        const BLINDS: MeasuredArrayRoutes = OWNER.with(&[ActiveBlinds]);
        const FULL: MeasuredArrayRoutes = BLINDS.with(&[Path, Visible]);

        // Include Path and Visible only where the samples carried them.
        let (layout, routes) = match branch {
            "++Ares-Core+release-11.06" => (Legacy, CHARACTERS.with(&[Visible])),
            "++Ares-Core+release-11.07" | "++Ares-Core+release-11.08" => {
                (Legacy, CHARACTERS.with(&[Path, Visible]))
            }
            "++Ares-Core+release-11.09" => (Legacy, SELECTED.with(&[Path])),
            "++Ares-Core+release-11.10"
            | "++Ares-Core+release-11.11"
            | "++Ares-Core+release-12.00"
            | "++Ares-Core+release-12.01"
            | "++Ares-Core+release-12.02"
            | "++Ares-Core+release-12.03" => (Legacy, SELECTED.with(&[Path, Visible])),
            "++Ares-Core+release-12.04"
            | "++Ares-Core+release-12.05"
            | "++Ares-Core+release-12.08" => (Legacy, OWNER.with(&[Path, Visible])),
            "++Ares-Core+release-12.06" => (Legacy, OWNER),
            "++Ares-Core+release-12.07" => (Legacy, OWNER.with(&[Visible])),
            "++Ares-Core+release-12.09" => (Legacy, OWNER.with(&[Path])),
            "++Ares-Core+release-12.10"
            | "++Ares-Core+release-12.11"
            | "++Ares-Core+release-13.00" => (Legacy, FIXTURES),
            "++Ares-Core+release-13.01"
            | "++Ares-Core+release-13.02"
            | "++Ares-Core+release-13.04"
            | "++Ares-Core+release-13.05"
            | "++Ares-Core+release-13.06"
            | "++Ares-Core+release-13.09" => (Legacy, FULL),
            "++Ares-Core+release-13.08" => (Legacy, BLINDS.with(&[Visible])),
            "++Ares-Core+release-13.10"
            | "++Ares-Core+release-13.11"
            | "++Ares-Core+release-china-13.11" => (Release1310, FULL),
            _ => return None,
        };
        Some(Self { layout, routes })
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

    const fn with(self, routes: &[MeasuredArrayRoute]) -> Self {
        let mut bits = self.0;
        let mut i = 0;
        while i < routes.len() {
            bits |= routes[i].bit();
            i += 1;
        }
        Self(bits)
    }

    /// Whether `route` may expand its parent on this branch.
    pub(super) fn admits(self, route: MeasuredArrayRoute) -> bool {
        self.0 & route.bit() != 0
    }
}

#[cfg(test)]
mod tests {
    use super::MeasuredArrayRoute as Route;
    use super::NestedArrayLayout::{self, Legacy, Release1310};
    use super::{ArrayRoutePlan, MeasuredArrayRoutes};
    use Route::{
        ActiveBlinds, ActorListActors, AllPlayersObfuscatedPlayerInformation as PlayerInfo,
        AttachChildren, AttachmentDataAssets, FocusProjectiles, KillData,
        NetworkedProjectilePath as ProjectilePath, PlayspaceAuthPlayspaces, RequestedIgnoreActors,
        SelectedV2, ServerActiveEffects, TrackedRewards,
    };

    /// Every structured route was measured on these builds.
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
    /// 12.04, 12.05, 12.08 and 12.09 admit every structured route except ActiveBlinds.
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
    /// 12.06 and 12.07 have no projectile path in any sample.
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
    /// 12.10, 12.11 and 13.00: the five structured routes in each fixture.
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
        ("++Ares-Core+release-12.05", B1204),
        ("++Ares-Core+release-12.06", B1207),
        ("++Ares-Core+release-12.07", B1207),
        ("++Ares-Core+release-12.08", B1204),
        ("++Ares-Core+release-12.09", B1204),
        ("++Ares-Core+release-12.10", FIXTURE),
        ("++Ares-Core+release-12.11", FIXTURE),
        ("++Ares-Core+release-13.00", FIXTURE),
        ("++Ares-Core+release-13.01", ALL),
        ("++Ares-Core+release-13.02", ALL),
        ("++Ares-Core+release-13.04", ALL),
        ("++Ares-Core+release-13.05", ALL),
        ("++Ares-Core+release-13.06", ALL),
        ("++Ares-Core+release-13.08", B1308),
        ("++Ares-Core+release-13.09", ALL),
        ("++Ares-Core+release-13.10", ALL),
        ("++Ares-Core+release-13.11", ALL),
        ("++Ares-Core+release-china-13.11", ALL),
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
            let admitted = ArrayRoutePlan::for_branch(branch).routes();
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
            let admitted = ArrayRoutePlan::for_branch(branch).routes();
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
            let admitted = ArrayRoutePlan::for_branch(branch).routes();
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
            assert_eq!(
                ArrayRoutePlan::pinned(branch).map(|p| p.layout()),
                Some(*layout),
                "{branch}"
            );
            assert_eq!(
                ArrayRoutePlan::for_branch(branch).layout(),
                *layout,
                "{branch}"
            );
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
            assert_eq!(ArrayRoutePlan::pinned(branch), None, "{branch:?}");
            assert_eq!(
                ArrayRoutePlan::for_branch(branch).layout(),
                Legacy,
                "{branch:?}"
            );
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
            let admitted = ArrayRoutePlan::for_branch(branch).routes();
            assert_eq!(admitted, MeasuredArrayRoutes::NONE, "{branch:?}");
            for route in Route::ALL {
                assert!(!admitted.admits(route), "{branch:?}: {route:?}");
            }
        }
    }
}

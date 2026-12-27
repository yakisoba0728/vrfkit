//! Per-branch admissions for checksum-gated structured arrays.

use vrf_decode::continuous_effects::Layout as EffectLayout;

/// Which walker can accept this declaration. An RPC parameter or nested
/// member must never become a flattened property on a checksum match.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RouteSource {
    Property,
    Rpc,
    Nested,
}

// Keep the wire identity, bit position, manifest counter and printed label
// together. The checksum dispatch is a match on purpose: a new route with
// the same checksum must resolve that ambiguity explicitly.
macro_rules! measured_routes {
    ($count:literal; $(
        $route:ident => $counter:ident, $label:literal,
        $source:ident($group:literal, $name:literal, $checksum:literal);
    )+) => {
        const _: () = assert!($count <= u32::BITS);

        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub(super) enum MeasuredArrayRoute {
            $($route,)+
        }

        impl MeasuredArrayRoute {
            #[cfg(test)]
            pub(super) const ALL: [Self; $count] = [$(Self::$route,)+];

            const DESCRIPTORS: [(RouteSource, &'static str, &'static str); $count] = [
                $((RouteSource::$source, $group, $name),)+
            ];

            #[deny(unreachable_patterns)]
            pub(super) fn lookup(
                source: RouteSource,
                group: &str,
                name: &str,
                checksum: Option<u32>,
            ) -> Option<Self> {
                let route = match checksum? {
                    $($checksum => Self::$route,)+
                    _ => return None,
                };
                let (kind, owner, field) = Self::DESCRIPTORS[route as usize];
                (kind == source && field == name && (owner == "*" || owner == group))
                    .then_some(route)
            }
        }

        impl super::ExportStats {
            pub(super) fn route_children(&mut self, route: MeasuredArrayRoute) -> &mut u64 {
                match route {
                    $(MeasuredArrayRoute::$route => &mut self.$counter,)+
                }
            }

            #[cfg(feature = "export")]
            pub(crate) fn route_counts(&self) -> [(&'static str, u64); $count] {
                [$(($label, self.$counter),)+]
            }
        }
    };
}

// "*" accepts any declaring group. FocusProjectiles still checks both live
// declarations. The branch and member layout gates apply to every route.
measured_routes! { 18;
    AllPlayersObfuscatedPlayerInformation => route_children_player_information, "player info",
        Property("/Script/ShooterGame.OwnerExclusivePlayerInfo", "AllPlayersObfuscatedPlayerInformation", 1_349_268_968);
    TrackedRewards => route_children_tracked_rewards, "rewards",
        Property("/Script/ShooterGame.OwnerExclusivePlayerInfo", "TrackedRewards", 976_048_801);
    SelectedV2 => route_children_selected_v2, "selected",
        Property("/Script/ShooterGame.PersonalizationComponent", "SelectedV2", 4_218_721_055);
    KillData => route_children_kill_data, "kills",
        Property("/Script/ShooterGame.PlayerMatchStatsComponent", "KillData", 1_493_759_848);
    ServerActiveEffects => route_children_server_active_effects, "active effects",
        Property("/Script/ShooterGame.EffectManagerComponent", "ServerActiveEffects", 3_301_618_856);
    RequestedIgnoreActors => route_children_requested_ignore_actors, "ignore actors",
        Property("/Script/ShooterGame.FiniteSpeedMovementComponent", "RequestedIgnoreActors", 1_063_739_204);
    ActiveBlinds => route_children_active_blinds, "blinds",
        Property("/Script/ShooterGame.BlindManagerComponent", "ActiveBlinds", 3_853_965_310);
    NetworkedProjectilePath => route_children_projectile_path, "projectile path",
        Rpc("/Script/ShooterGame.PrecalculatedProjectileMovementComponent:MulticastSetPath", "NetworkedProjectilePath", 2_930_105_559);
    FocusProjectiles => route_children_focus_projectiles, "focus projectiles",
        Property("*", "FocusProjectiles", 957_945_936);
    VisibleCharacterOverrides => route_children_visible_character_overrides, "visible overrides",
        Property("/Script/ShooterGame.ShooterCharacterVisionComponent", "VisibleCharacterOverrides", 2_906_939_783);
    AuthUsingCharacters => route_children_auth_using_characters, "using characters",
        Property("/Script/ShooterGame.UsableComponent", "AuthUsingCharacters", 2_354_322_982);
    SpawnedAttributes => route_children_spawned_attributes, "spawned attributes",
        Property("/Script/ShooterGame.AresAbilitySystemComponent", "SpawnedAttributes", 3_532_347_751);
    SpottedCharactersOnDeath => route_children_spotted_characters, "spotted characters",
        Rpc("/Game/GameModes/Bomb/BombGameState.BombGameState_C:SoundTheAlarm", "SpottedCharactersOnDeath", 3_592_556_648);
    AbilityEffectLocations => route_children_ability_effect_locations, "effect locations",
        Nested("/Game/Characters/_Core/Comp_AbilityStatisticsReplicator.Comp_AbilityStatisticsReplicator_C", "EffectLocations_43_87E1E5154C2FB9C8A2D7FABF07AB5AF2", 4_177_120_669);
    ActorListActors => route_children_actor_list_actors, "actor list actors",
        Property("/Script/ShooterGame.ActorListTransitionContext", "Actors", 898_531_397);
    PlayspaceAuthPlayspaces => route_children_playspace_auth_playspaces, "playspace auth playspaces",
        Property("/Script/ShooterGame.PlayspaceComponent", "AuthPlayspaces", 3_019_321_445);
    AttachChildren => route_children_attach_children, "attach children",
        Property("/Script/InputTooling.AimToolingPointsTargetComponent", "AttachChildren", 810_359_350);
    AttachmentDataAssets => route_children_attachment_data_assets, "attachment data assets",
        Property("*", "AttachmentDataAssets", 1_096_870_928);
}

impl MeasuredArrayRoute {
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

/// Combat rounds and life changes shift member handles at 13.10.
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

/// Route and layout decisions cached once per replay pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ArrayRoutePlan {
    routes: MeasuredArrayRoutes,
    layout: NestedArrayLayout,
    pub(super) effects: Option<EffectLayout>,
}

impl ArrayRoutePlan {
    pub(super) const NONE: Self = Self {
        routes: MeasuredArrayRoutes::NONE,
        layout: NestedArrayLayout::Legacy,
        effects: None,
    };

    pub(crate) fn for_branch(branch: &str) -> Self {
        Self::pinned(branch).unwrap_or(Self::NONE)
    }

    /// Unknown builds have no admitted routes.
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
            ActiveBlinds,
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
        const FULL: MeasuredArrayRoutes = OWNER.with(&[Path, Visible]);

        // Include Path and Visible only where the samples carried them.
        let (layout, routes) = match branch {
            "++Ares-Core+release-11.06" => (Legacy, CHARACTERS.with(&[Visible])),
            "++Ares-Core+release-11.07" | "++Ares-Core+release-11.08" => {
                (Legacy, CHARACTERS.with(&[Path, Visible]))
            }
            "++Ares-Core+release-11.09"
            | "++Ares-Core+release-11.10"
            | "++Ares-Core+release-11.11"
            | "++Ares-Core+release-12.00"
            | "++Ares-Core+release-12.01"
            | "++Ares-Core+release-12.02"
            | "++Ares-Core+release-12.03" => (Legacy, SELECTED.with(&[Path, Visible])),
            "++Ares-Core+release-12.04"
            | "++Ares-Core+release-12.05"
            | "++Ares-Core+release-12.08"
            | "++Ares-Core+release-12.09" => (Legacy, FULL),
            "++Ares-Core+release-12.06" | "++Ares-Core+release-12.07" => {
                (Legacy, OWNER.with(&[Visible]))
            }
            "++Ares-Core+release-12.10"
            | "++Ares-Core+release-12.11"
            | "++Ares-Core+release-13.00" => (Legacy, FIXTURES),
            "++Ares-Core+release-13.01"
            | "++Ares-Core+release-13.02"
            | "++Ares-Core+release-13.04"
            | "++Ares-Core+release-13.05"
            | "++Ares-Core+release-13.06"
            | "++Ares-Core+release-13.08"
            | "++Ares-Core+release-13.09" => (Legacy, FULL),
            "++Ares-Core+release-13.10"
            | "++Ares-Core+release-13.11"
            | "++Ares-Core+release-china-13.11" => (Release1310, FULL),
            _ => return None,
        };
        Some(Self {
            layout,
            routes,
            effects: EffectLayout::for_branch(branch),
        })
    }

    /// Only the newer connection parent is expanded into child rows.
    pub(crate) fn connection_parent(branch: &str) -> Option<u32> {
        let routes = Self::pinned(branch)?.routes;
        Some(
            if routes.admits(MeasuredArrayRoute::AllPlayersObfuscatedPlayerInformation) {
                47
            } else {
                50
            },
        )
    }

    /// The three short fixtures wrote initial round reports only.
    pub(crate) fn supports_combat_participants(branch: &str) -> bool {
        Self::pinned(branch).is_some()
            && !matches!(
                branch,
                "++Ares-Core+release-12.10"
                    | "++Ares-Core+release-12.11"
                    | "++Ares-Core+release-13.00"
            )
    }

    pub(crate) fn supports_kill_data(self) -> bool {
        self.routes.admits(MeasuredArrayRoute::KillData)
    }

    /// A known branch can carry skeletal registrations without any
    /// measured points attachments. Unknown branches supply neither.
    pub(crate) fn target_points(branch: &str) -> Option<bool> {
        Some(
            Self::pinned(branch)?
                .routes
                .admits(MeasuredArrayRoute::AttachChildren),
        )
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

    #[test]
    #[cfg(feature = "export")]
    fn route_descriptors_follow_manifest_order_and_print_each_total_once() {
        let mut stats = super::super::ExportStats::default();
        for (i, route) in Route::ALL.into_iter().enumerate() {
            *stats.route_children(route) = i as u64 + 1;
        }
        let manifest = stats
            .counters()
            .into_iter()
            .filter(|(key, _)| key.starts_with("route_children_"))
            .map(|(_, value)| value)
            .collect::<Vec<_>>();
        let summary = stats.route_counts();
        assert_eq!(manifest, summary.map(|(_, count)| count));
        let lines = crate::report::route_children(&stats);
        let printed = lines.split(" / ").collect::<Vec<_>>();
        assert_eq!(printed.len(), Route::ALL.len());
        for (i, (label, _)) in summary.into_iter().enumerate() {
            assert_eq!(printed[i], format!("{} {label}", i + 1));
        }
    }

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
        ActiveBlinds,
        FocusProjectiles,
        ActorListActors,
        PlayspaceAuthPlayspaces,
    ];
    /// 11.07-11.08: SelectedV2's nested attachment handle moved.
    const B1107: &[Route] = &[
        KillData,
        ServerActiveEffects,
        RequestedIgnoreActors,
        ActiveBlinds,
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
        ActiveBlinds,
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
        ActiveBlinds,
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

    type Pin = (&'static str, &'static [Route], [bool; 5], NestedArrayLayout);
    const PROPERTIES: [bool; 5] = [true; 5];
    const SPAWN_ONLY: [bool; 5] = [false, false, true, false, false];

    // Expectations are independent of the production masks.
    const PINNED: &[Pin] = &[
        ("++Ares-Core+release-11.06", B1106, PROPERTIES, Legacy),
        ("++Ares-Core+release-11.07", B1107, PROPERTIES, Legacy),
        ("++Ares-Core+release-11.08", B1107, PROPERTIES, Legacy),
        ("++Ares-Core+release-11.09", B1109, PROPERTIES, Legacy),
        ("++Ares-Core+release-11.10", B1109, PROPERTIES, Legacy),
        ("++Ares-Core+release-11.11", B1109, PROPERTIES, Legacy),
        ("++Ares-Core+release-12.00", B1109, PROPERTIES, Legacy),
        ("++Ares-Core+release-12.01", B1109, PROPERTIES, Legacy),
        ("++Ares-Core+release-12.02", B1109, PROPERTIES, Legacy),
        ("++Ares-Core+release-12.03", B1109, PROPERTIES, Legacy),
        ("++Ares-Core+release-12.04", ALL, PROPERTIES, Legacy),
        ("++Ares-Core+release-12.05", ALL, PROPERTIES, Legacy),
        ("++Ares-Core+release-12.06", B1207, PROPERTIES, Legacy),
        ("++Ares-Core+release-12.07", B1207, PROPERTIES, Legacy),
        ("++Ares-Core+release-12.08", ALL, PROPERTIES, Legacy),
        ("++Ares-Core+release-12.09", ALL, PROPERTIES, Legacy),
        ("++Ares-Core+release-12.10", FIXTURE, SPAWN_ONLY, Legacy),
        ("++Ares-Core+release-12.11", FIXTURE, SPAWN_ONLY, Legacy),
        ("++Ares-Core+release-13.00", FIXTURE, SPAWN_ONLY, Legacy),
        ("++Ares-Core+release-13.01", ALL, PROPERTIES, Legacy),
        ("++Ares-Core+release-13.02", ALL, PROPERTIES, Legacy),
        ("++Ares-Core+release-13.04", ALL, PROPERTIES, Legacy),
        ("++Ares-Core+release-13.05", ALL, PROPERTIES, Legacy),
        ("++Ares-Core+release-13.06", ALL, PROPERTIES, Legacy),
        ("++Ares-Core+release-13.08", ALL, PROPERTIES, Legacy),
        ("++Ares-Core+release-13.09", ALL, PROPERTIES, Legacy),
        ("++Ares-Core+release-13.10", ALL, PROPERTIES, Release1310),
        ("++Ares-Core+release-13.11", ALL, PROPERTIES, Release1310),
        (
            "++Ares-Core+release-china-13.11",
            ALL,
            PROPERTIES,
            Release1310,
        ),
    ];

    fn pinned() -> &'static [Pin] {
        let supported = vrf_transform::ALL_VERSIONS.iter().map(|v| v.branch());
        assert_eq!(
            PINNED.iter().map(|p| p.0).collect::<Vec<_>>(),
            supported.collect::<Vec<_>>()
        );
        PINNED
    }

    #[test]
    fn routes_are_pinned_for_every_supported_branch() {
        for &(branch, routes, ..) in pinned() {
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

    #[test]
    fn property_routes_are_pinned_for_every_supported_branch() {
        for &(branch, _, expected, _) in pinned() {
            let admitted = ArrayRoutePlan::for_branch(branch).routes();
            for (route, enabled) in PROPERTY_ROUTES.into_iter().zip(expected) {
                assert_eq!(admitted.admits(route), enabled, "{branch} {route:?}");
            }
        }
        for (i, route) in PROPERTY_ROUTES.into_iter().enumerate() {
            assert!(PINNED.iter().any(|p| p.2[i]));
            assert_eq!(
                PINNED.iter().all(|p| p.2[i]),
                route == Route::SpawnedAttributes
            );
        }
    }

    #[test]
    fn layouts_are_pinned_for_every_supported_branch() {
        for &(branch, _, _, layout) in pinned() {
            assert_eq!(
                ArrayRoutePlan::pinned(branch).map(|p| p.layout()),
                Some(layout),
                "{branch}"
            );
            assert_eq!(
                ArrayRoutePlan::for_branch(branch).layout(),
                layout,
                "{branch}"
            );
            assert_eq!(layout.is_release_1310(), layout == Release1310, "{branch}");
        }
        for layout in [Legacy, Release1310] {
            assert!(PINNED.iter().any(|p| p.3 == layout));
        }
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

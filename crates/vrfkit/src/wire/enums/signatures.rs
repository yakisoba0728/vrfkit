//! Measured descriptors. Static spellings are verified during compilation.
//! Generated Blueprint fields must include their live suffix in the check.

use vrf_schema::enum_checksum;

/// Reflection identity. The displayed property omits any generated suffix.
/// A fitting C++ spelling is not evidence for the names of numeric values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct Signature {
    pub property: &'static str,
    pub cpp_type: &'static str,
    pub parent: u32,
    pub compatible_checksum: u32,
    pub width: u8,
    pub nested: bool,
    /// The reflection name includes a generated suffix after `property`.
    pub generated: bool,
}

impl Signature {
    /// Recompute the checksum from the complete live name. The four
    /// hardcoded FNames are rendered numerically by the schema reader.
    #[must_use]
    pub fn verifies(&self, rendered: &str) -> bool {
        let name = match rendered {
            "200" if self.compatible_checksum == 2250887200 => "State",
            "215" => "Role",
            "216" => "RemoteRole",
            "241" => "Team",
            name => name,
        };
        (if self.generated {
            name.strip_prefix(self.property)
                .is_some_and(|s| super::super::generated_name(s, "_"))
        } else {
            self.property == name
        }) && enum_checksum(name, self.cpp_type, self.parent, self.width)
            == Some(self.compatible_checksum)
    }

    pub(super) fn rendered(self) -> &'static str {
        match self.compatible_checksum {
            2250887200 => "200",
            1710918439 => "215",
            4109980037 => "216",
            965928656 => "241",
            _ => self.property,
        }
    }

    pub(super) fn accepts(self, name: &str) -> bool {
        if self.generated {
            self.verifies(name)
        } else {
            self.rendered() == name
        }
    }

    /// Whether the value has been observed for this specific declaration.
    /// An unseen code can still be a valid integer of the measured width.
    #[must_use]
    pub fn observed(self, value: u8) -> bool {
        observed(self.compatible_checksum, value)
    }
}

const fn generated(crc: u32) -> bool {
    matches!(
        crc,
        // Cast slot, phase and both statistic declarations.
        4228208913 | 2267879547 | 1046360960 | 2902927578
        // Particle variant and time dilation in five independent structs.
        | 1865242507 | 1469509420 | 4092523408 | 3249809017 | 3773712020
        | 3109464256 | 1785262224 | 585227713 | 1747296000 | 384910933
    )
}

macro_rules! signatures {
    ($(($crc:literal, $name:literal, $cpp:literal, $parent:literal, $width:literal, $nested:literal, $codes:pat),)+) => {
        /// Find a measured descriptor. A checksum alone does not select a decoder.
        #[must_use]
        pub const fn signature(crc: u32) -> Option<&'static Signature> {
            match crc {
                $($crc => Some(&Signature {
                    property: $name, cpp_type:$cpp, parent:$parent,
                    compatible_checksum:$crc, width:$width, nested:$nested,
                    generated: const { generated($crc) },
                }),)+
                _ => None,
            }
        }

        fn observed(crc: u32, code: u8) -> bool {
            match crc {
                $($crc => matches!(code, $codes),)+
                _=>false,
            }
        }

        $(const _: () = {
            let sig=signature($crc).unwrap();
            if !sig.generated {
                assert!(matches!(enum_checksum($name,$cpp,$parent,$width),Some($crc)));
            }
        };)+

        pub(super) const CHECKSUMS: &[u32] = &[$($crc,)+];
    };
}

#[rustfmt::skip]
signatures! {
    (916064802, "AddedCompatibility", "EAresItemSlot", 0, 8, false, 1),
    (117149320, "TargetSlot", "EAresItemSlot", 3445281665, 8, true, 14..=16),
    (615017706, "AddedCompatibility", "EAresItemSlot", 3445281665, 8, true, 0..=1),
    (1744653283, "VariantColor", "EAresParticleVariantColor", 0, 3, false, 1..=3),
    (1865242507, "Variant_87", "EAresParticleVariantColor", 2477473199, 3, true, 0..=3),
    (1469509420, "Variant_87", "EAresParticleVariantColor", 507684172, 3, true, 0 | 2..=3),
    (4092523408, "Variant_87", "EAresParticleVariantColor", 3233482759, 3, true, 0..=3),
    (3249809017, "Variant_87", "EAresParticleVariantColor", 1658024473, 3, true, 0..=3),
    (3773712020, "Variant_87", "EAresParticleVariantColor", 2845895341, 3, true, 0 | 2..=3),
    (3109464256, "TimeDilationOverrideBehaviour_91", "TEnumAsByte<EAres_ParticleTimeDilationOverrideBehaviour>", 2477473199, 2, true, 0),
    (1785262224, "TimeDilationOverrideBehaviour_91", "TEnumAsByte<EAres_ParticleTimeDilationOverrideBehaviour>", 507684172, 2, true, 0),
    (585227713, "TimeDilationOverrideBehaviour_91", "TEnumAsByte<EAres_ParticleTimeDilationOverrideBehaviour>", 3233482759, 2, true, 0),
    (1747296000, "TimeDilationOverrideBehaviour_91", "TEnumAsByte<EAres_ParticleTimeDilationOverrideBehaviour>", 1658024473, 2, true, 0),
    (384910933, "TimeDilationOverrideBehaviour_91", "TEnumAsByte<EAres_ParticleTimeDilationOverrideBehaviour>", 2845895341, 2, true, 0),
    (1168757683, "DoorState", "EAresDoorState", 1562472373, 3, false, 0..=3),
    (3431642597, "Transition", "EAresDoorTransition", 1562472373, 2, false, 0..=1),
    (2380676387, "Status", "EGroundVolumeFragmentStatus", 1254803148, 3, true, 0..=3),
    (2280432031, "Status", "EMissionStatus", 1190129640, 8, false, 1..=2),
    (3401222917, "Status", "EObjectiveStatus", 4138210737, 8, false, 1..=2),
    (2250887200, "State", "TEnumAsByte<SmokeState>", 0, 3, false, 1),
    (4096927958, "ExternalSlot", "EAresItemSlot", 0, 8, false, 4),
    (2902927578, "Statistic_2", "TEnumAsByte<ECharacterAbilityStatisticList>", 2611805390, 7, true, 0..=10 | 12..=19 | 25 | 27 | 35 | 36 | 50..=51 | 53 | 56..=57 | 62 | 65),
    (1046360960, "Statistic_2", "ECharacterAbilityStatisticList", 2611805390, 7, true, 0..=10 | 12..=19 | 25 | 27 | 35 | 36 | 50..=51 | 53 | 56..=57 | 62 | 65 | 67..=68 | 73),
    (2591136279, "StopEffectType", "EStopEffectType", 0, 2, false, 1),
    (2146801015, "Priority", "EVOLinePriority", 0, 3, false, 1..=6),
    (4213044345, "CooldownOption", "EZoomCooldownOption", 2303398978, 2, false, 0..=1),
    (2753932650, "CommActionEnum", "TEnumAsByte<NonVerbalCommTypesEnum>", 0, 7, false, 4 | 6..=7 | 9..=10 | 14..=18 | 35..=36 | 39 | 41..=45 | 58 | 61 | 64 | 66 | 75 | 80..=81 | 83 | 85..=88 | 96..=97),
    (965928656, "Team", "EAresTeam", 0, 8, false, 0..=1),
    (1266963872, "BombTickState", "TEnumAsByte<EBombTickState>", 0, 3, false, 1..=4),
    (3577416193, "Priority", "TEnumAsByte<VOPriorityEnum>", 0, 3, false, 1..=3 | 5),
    (2305320373, "RequestState", "EAresGunRequestState", 858683953, 2, false, 0..=1),
    (620092719, "TeamRole", "EAresTeamRole", 0, 3, false, 1),
    (3396208747, "TeamRole", "EAresTeamRole", 3706871991, 3, false, 1..=2),
    (17080206, "InitialRole", "EAresTeamRole", 3706871991, 3, false, 1..=2),
    (1595458491, "TargetSlot", "EAresItemSlot", 0, 8, false, 12..=15),
    (43859490, "TraceChannel", "TEnumAsByte<ECollisionChannel>", 0, 6, false, 2),
    (299573704, "CurrentState", "EVoteState", 0, 3, false, 1..=4),
    (2657460252, "EquipSpeedOverride", "EEquipSpeed", 0, 3, false, 0 | 3),
    (3239582843, "Type", "EAresRoundBannerType", 341672381, 3, false, 0..=5),
    (330103867, "New State", "EAresDoorState", 0, 3, false, 1..=3),
    (3444119641, "NewState", "EAresDoorState", 0, 3, false, 1..=3),
    (1474932876, "Old State", "EAresDoorState", 0, 3, false, 1..=3),
    (3282858577, "OldState", "EAresDoorState", 0, 3, false, 1..=3),
    (2716306929, "Type", "EAresRoundBannerType", 580549937, 3, false, 0..=5),
    (419838340, "AuthCurrentState", "ETrapState", 0, 3, false, 1..=5),
    (3720275287, "EquipSpeed", "EEquipSpeed", 0, 3, false, 1),
    (1264531017, "SpeedUnit", "ESplineMovementSpeedUnit", 0, 2, false, 0..=1),
    (1114084337, "RegionalDamage", "EAresRegionalDamage", 1947608646, 8, false, 5),
    (603356211, "RegionalDamage", "EAresRegionalDamage", 1211885522, 8, false, 0..=2),
    (1194457553, "NewState", "ETrapState", 0, 3, false, 2 | 4..=6),
    (3603434984, "DownedTimerState", "EDownedTimerState", 0, 2, false, 0..=2),
    (3610393292, "NewGamePhase", "EAresGamePhase", 0, 8, false, 2..=5),
    (324659959, "RequestState", "EAresGunRequestState", 629964580, 2, false, 0),
    (1899373293, "MatchTimeoutState", "EAresMatchTimeoutState", 4262375574, 3, false, 0..=2),
    (2270825073, "AllianceFilter", "TEnumAsByte<EAresAlliance>", 0, 3, false, 1 | 3),
    (4109980037, "RemoteRole", "TEnumAsByte<ENetRole>", 0, 3, false, 1..=2),
    (1710918439, "Role", "TEnumAsByte<ENetRole>", 0, 3, false, 3),
    (3263282135, "ModuleType", "EForceModuleType", 1037888158, 3, false, 0..=2),
    (107481604, "EquipSource", "EEquipSource", 0, 4, false, 0..=2 | 4..=6 | 9),
    (3151779304, "AuthEquipSpeed", "EEquipSpeed", 0, 3, false, 0..=2),
    (678560378, "AutoEquipSpeed", "EEquipSpeed", 0, 3, false, 0..=2),
    (4009348978, "RegionalDamage", "EAresRegionalDamage", 1880502250, 8, false, 0..=2 | 5),
    (1857516780, "RegionalDamage", "EAresRegionalDamage", 1789087146, 8, false, 5),
    (985368745, "UseFinishType", "EUseFinishType", 2337057398, 2, false, 0..=2),
    (3954716686, "NewPhase", "EAresGamePhase", 0, 8, false, 2..=6),
    (2048697847, "PurchasableTransactionSource", "EInventoryTransaction", 0, 5, false, 2 | 12 | 14),
    (377304267, "BombState", "TEnumAsByte<EAresBombStates>", 0, 4, false, 0..=6),
    (3848100358, "OldPhase", "EAresGamePhase", 0, 8, false, 1..=6),
    (959494593, "Phase", "EAresGamePhase", 0, 8, false, 1..=2),
    (2721616182, "PlantSite", "TEnumAsByte<BombSiteEnum>", 0, 2, false, 1..=2),
    (1734112453, "BombDefuseState", "TEnumAsByte<BombDefusingState>", 0, 2, false, 0..=2),
    (1767712565, "PlantedAtSite", "TEnumAsByte<BombSiteEnum>", 0, 2, false, 1..=2),
    (1086860633, "CompletionState", "EMatchCompletionState", 1977073318, 4, false, 1 | 5..=6),

    (1378464178, "AssistType", "EAresAssistType", 426317549, 5, true, 0..=15),
    (4074180758, "GamePhase", "EAresGamePhase", 3246620999, 8, true, 2..=5 | 254),
    (2237993796, "Region", "EAresRegionalDamage", 3770526108, 8, true, 0..=2 | 5),
    (6302035, "Region", "EAresRegionalDamage", 3819518531, 8, true, 0..=2 | 5),
    (4144175145, "GamePhase", "EAresGamePhase", 2655781272, 8, true, 2..=5 | 254),
    (3500230988, "GamePhase", "EAresGamePhase", 3992278563, 8, true, 2..=5),
    (2063140407, "GamePhase", "EAresGamePhase", 1714215072, 8, true, 2..=5 | 254),
    (1930347418, "GamePhase", "EAresGamePhase", 4113976507, 8, true, 2..=5),
    (2394924769, "ConnectionStatus", "EConnectionStatus", 1861471231, 3, true, 1..=4),
    (115065496, "GamePhase", "EAresGamePhase", 1618826215, 8, true, 2..=5 | 254),
    (1731223731, "GamePhase", "EAresGamePhase", 3648181842, 8, true, 4..=5 | 254),
    (2349523235, "GamePhase", "EAresGamePhase", 302131849, 8, true, 2 | 4..=5 | 254),
    (3229265809, "DamageRegion", "EAresRegionalDamage", 895438692, 8, true, 0..=2 | 5),
    (1118571008, "Source", "ERewardSource", 2893392948, 3, true, 0..=3),
    (3589631714, "RewardGrantStrategy", "EAresRewardGrantStrategy", 2893392948, 2, true, 0..=1),
    (1038463158, "Type", "EAbilityTuningValueType", 2149152977, 3, true, 0..=3),
    (4228208913, "Slot_12", "EAresItemSlot", 580831892, 8, true, 0 | 3..=5 | 9),
    (2267879547, "RoundPhase_25", "EAresGamePhase", 580831892, 8, true, 2..=5),
    (4140995033, "AllianceFilter", "TEnumAsByte<EAresAlliance>", 965586717, 3, true, 0 | 3),
    (933158172, "RoundResult", "EAresRoundOutcome", 2344899009, 4, true, 0..=3 | 5),
    (3386225255, "WinningTeamMode", "EAresRoundWinningTeamMode", 2344899009, 3, true, 1),
    (1956960439, "WinningTeamRole", "EAresTeamRole", 2344899009, 3, true, 1..=2),
    (2922277532, "Status", "ENodeStatus", 2244131408, 3, true, 0 | 2..=4),
    (2697682273, "ModuleType", "EForceModuleType", 114903008, 3, true, 0..=3),
    (3629164937, "AssistType", "EAresAssistType", 2328598778, 5, true, 1..=15),
    (2303278884, "TeamRole", "EAresTeamRole", 317912611, 3, true, 1..=2),
    (188413519, "TeamOutcome", "EAresRoundTeamOutcome", 317912611, 3, true, 1..=2),
    (1663795092, "TeamRole", "EAresTeamRole", 699197927, 3, true, 1..=2),
    (3499119048, "InitialRole", "EAresTeamRole", 699197927, 3, true, 1..=2),
}

/// Descriptor for the generated two-bit member at relative slot 27. Each
/// particle array has its own struct seed. This lookup alone establishes
/// neither the receiver nor the presence of a write.
#[must_use]
pub const fn particle_time_dilation(root_checksum: u32) -> Option<&'static Signature> {
    signature(match root_checksum {
        2128990497 => 3109464256,
        641767524 => 1785262224,
        1307891182 => 585227713,
        3082188509 => 1747296000,
        1006746728 => 384910933,
        _ => return None,
    })
}

/// Three-bit variant at relative slot 26. The standalone VariantColor
/// declaration has its own checksum and requires a scalar receiver.
#[must_use]
pub const fn particle_variant(root_checksum: u32) -> Option<&'static Signature> {
    signature(match root_checksum {
        2128990497 => 1865242507,
        641767524 => 1469509420,
        1307891182 => 4092523408,
        3082188509 => 3249809017,
        1006746728 => 3773712020,
        _ => return None,
    })
}

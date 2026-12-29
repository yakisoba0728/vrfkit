//! Wire observations, in public counter order. Array expansion is independent.

macro_rules! routes {
    ($($item:ident),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
        #[repr(u8)]
        pub enum Route { $($item,)+ }

        impl Route {
            pub const ALL: &'static [Route] = &[$(Self::$item,)+];

            pub fn all() -> impl ExactSizeIterator<Item = Self> + DoubleEndedIterator {
                Self::ALL.iter().copied()
            }

            pub const fn name(self) -> &'static str {
                match self { $(Self::$item => stringify!($item),)+ }
            }

            pub fn for_name(name: &str) -> Option<Self> {
                match name { $(stringify!($item) => Some(Self::$item),)+ _ => None }
            }
        }
    };
}

impl Route {
    /// Word offset from the skin declaration and the A-D checksums of a GUID.
    pub const fn asset_words(self) -> Option<(u32, [u32; 4])> {
        Some(match self {
            Self::Skin => (0, [2532819111, 2485766016, 2510043805, 2442512846]),
            Self::SkinLevel => (4, [2011439597, 1966745290, 1955584983, 1887840388]),
            Self::Charm => (8, [1821125254, 1850879393, 1877463228, 1810768879]),
            Self::CharmLevel => (12, [1549545052, 1585588603, 1597494374, 1530799925]),
            Self::AttachmentDataAssetIds => (17, [2752137043, 2798927988, 2808200553, 2741521978]),
            Self::Chroma => (22, [3254042276, 3274357123, 3265217694, 3331766221]),
            _ => return None,
        })
    }
}

routes! {
    SlotModifiers, MultiContents, AttachmentDataAssetIds, TeamSwitches, AllSwitches,
    SpecificAllies, PredictedForceModules, ForceCleanup, Skin, SkinLevel, Charm,
    CharmLevel, Chroma, TrackedRewards, InputCapture, EffectStop, MeleeImpact,
    ActiveEffects, AbilityTunings, HaloAction, BombBeep, ZoomTransition,
    ZoomCooldown, VoiceEvent, VoicePriority, GameplayEffects, DamageBase,
    DamagePoint, Heal, OverhealDecay, SectionLifeChange, ActiveBlinds, SelectedV2,
    RoundResults, TripWire, EntranceResults, ExitResults, ActorList,
    RequestedIgnoreActors, TemporaryDeathBase, TemporaryDeathPoint, DownedBase,
    DownedPoint, RiftReplenishTimes, RiftStartTimer, DebuffRevealedCharacters,
    DebuffRevealedActors, LastRevealSource, ArmorClearOwner, ArmorSetOwner,
    ArmorSetLife, LocationPlay, LocationStop, ResetForRespawn, Resurrect, DeclaredRpc,
}

/// Three families use a live receiver. Each can be bound to an exact key only
/// after checking the actual group. Mage has a separate exact function slot.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Group {
    Exact(&'static str),
    Gun,
    Voice,
    CharacterExceptMage,
}

pub const MAGE: &str = "/Game/Characters/Mage/Mage_PC.Mage_PC_C_ClassNetCache";

impl Group {
    pub fn matches(self, group: &str) -> bool {
        match self {
            Self::Exact(path) => path == group,
            Self::Gun => {
                group.starts_with("/Game/Equippables/Guns/")
                    && group.ends_with("_C")
                    && !group.contains(':')
            }
            Self::Voice => {
                (group.starts_with("/Game/Audio/VOComponent/")
                    || group
                        == "/Game/Characters/_Prototypes/SherryPrototypes/Paprika/AudPaprikaVOComponent.AudPaprikaVOComponent_C_ClassNetCache")
                    && group.ends_with("_ClassNetCache")
            }
            Self::CharacterExceptMage => {
                group != MAGE
                    && group.starts_with("/Game/Characters/")
                    && !group.contains(':')
                    && group
                        .rsplit('/')
                        .next()
                        .and_then(|s| s.split_once('.'))
                        .is_some_and(|(asset, class)| {
                            asset.ends_with("_PC")
                                && class.strip_suffix("_C_ClassNetCache") == Some(asset)
                        })
            }
        }
    }
}

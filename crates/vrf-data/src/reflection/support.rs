//! Supporting class evidence not expressed by a single TSV field.

use super::{Instance, InstanceMethod, InstanceSource, ParameterGroup};
use crate::{BuildMask, Catalog, DeclarationKey, DeclarationKind, Scope, client::ROLE_FIELDS};

impl Instance {
    /// Check registration after joining this row to its actor open. The reader
    /// supplies the live group name, body class from that open and GUID lookup
    /// for this stream. Packet order, channel and lifetime remain reader checks.
    pub fn registered<'a>(
        self,
        name: &str,
        actor: u32,
        object: Option<u32>,
        class: Option<&str>,
        mut guid: impl FnMut(u32) -> Option<(&'a str, Option<u32>)>,
    ) -> bool {
        if actor == 0 || !self.matches_name(name) {
            return false;
        }
        match self.source {
            InstanceSource::Level | InstanceSource::Placed => {
                if actor & 1 == 0 || object.is_some() || class.is_some() {
                    return false;
                }
                let Some((instance, Some(level))) = guid(actor) else {
                    return false;
                };
                let Some(("PersistentLevel", Some(world))) = guid(level) else {
                    return false;
                };
                instance == name && guid(world).is_some_and(|(asset, _)| asset == self.context)
            }
            _ if actor & 1 != 0 || class != Some(self.context) => false,
            InstanceSource::Actor => object.is_none(),
            InstanceSource::Nested => {
                let Some(id) = object.filter(|v| v & 1 != 0) else {
                    return false;
                };
                let Some((component, Some(parent))) = guid(id) else {
                    return false;
                };
                component == name
                    && parent != 0
                    && parent != actor
                    && parent & 1 == 0
                    && guid(parent) == Some(("GroundVolume", Some(actor)))
            }
            InstanceSource::Component | InstanceSource::MapTargeting => {
                let component = if self.source == InstanceSource::MapTargeting {
                    "MapTargetingState"
                } else {
                    name
                };
                object.is_some_and(|id| {
                    id != 0
                        && id != actor
                        && id & 1 == 0
                        && guid(id) == Some((component, Some(actor)))
                })
            }
        }
    }
}

/// Placement evidence for diagnostics only. Neither row grants a class binding.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct UnboundRole {
    pub instance: Instance,
    pub package: &'static str,
    pub coverage: BuildMask,
}

pub const UNBOUND_ROLES: &[UnboundRole] = &[
    UnboundRole {
        instance: Instance {
            name: "StaticMeshActor",
            source: InstanceSource::Placed,
            context: "Plummet_Gameplay",
        },
        package: "/Game/Maps/Plummet/Plummet_Gameplay",
        coverage: BuildMask::parse("-------------------BBBBB--BBB").unwrap(),
    },
    UnboundRole {
        instance: Instance {
            name: "LiveStory_Email_3",
            source: InstanceSource::Level,
            context: "Rook_LiveStory_Permanent",
        },
        package: "/Game/Maps/Rook/Rook_LiveStory_Permanent",
        coverage: BuildMask::parse("--B-----B--------------------").unwrap(),
    },
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Support {
    pub group: ParameterGroup,
    pub fields: &'static [(u32, &'static str, u32)],
}

impl InstanceMethod {
    /// Extra receiver declarations needed before matching the arguments.
    pub fn support(&self) -> Option<Support> {
        match self.instance.name {
            "TrapComp" | "Trap Component" => Some(Support {
                group: ParameterGroup {
                    path: "/Script/ShooterGame.TrapComponent",
                    slots: 4,
                },
                fields: &[(2, "AuthCurrentState", 419_838_340)],
            }),
            "BP_Pot_2" => Some(Support {
                group: ParameterGroup {
                    path: "/Game/VFX/Blueprint/BP_Pot_3.BP_Pot_3_C",
                    slots: 15,
                },
                fields: &ROLE_FIELDS,
            }),
            _ => None,
        }
    }
}

pub const PHASE_SUPPORT: &[DeclarationKey<'static>] = &[
    DeclarationKey::new(
        "/Script/ShooterGame.ShooterGameState:MulticastSetPhase",
        "NewPhase",
        0,
        3_954_716_686,
        DeclarationKind::Parameter,
    )
    .unwrap(),
    DeclarationKey::new(
        "/Script/ShooterGame.AresPlayerController:ClientGamePhaseBegin",
        "NewPhase",
        0,
        3_954_716_686,
        DeclarationKind::Parameter,
    )
    .unwrap(),
];

/// Only two inherited modifier calls have measured handle placeholders.
/// The two boolean groups must agree even for the distinct choice call.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HandleModifier {
    GhostInput,
    CharacterChange,
}

const INPUT: &str = "/Game/GameModes/Modifiers/BaseBoolInputModifier.BaseBoolInputModifier_C:ClientNotifyValueChanged";
const BOOLEAN: &str =
    "/Game/GameModes/Modifiers/BaseBoolModifier.BaseBoolModifier_C:ClientNotifyValueChanged";
const CHOICE: &str =
    "/Game/GameModes/Modifiers/BaseChoicesModifier.BaseChoicesModifier_C:ClientNotifyValueChanged";

impl Catalog {
    pub fn handle_modifier(self, receiver: &str) -> Option<HandleModifier> {
        if self.scope != Scope::Main || self.build.version() != "13.01" {
            return None;
        }
        match receiver {
            "/Game/GameModes/Modifiers/GhostInputModifier.GhostInputModifier_C_ClassNetCache" => {
                Some(HandleModifier::GhostInput)
            }
            "/Game/GameModes/Modifiers/CharacterChangeModifier.CharacterChangeModifier_C_ClassNetCache" => {
                Some(HandleModifier::CharacterChange)
            }
            _ => None,
        }
    }
}

impl HandleModifier {
    pub const fn component(self) -> &'static str {
        match self {
            Self::GhostInput => "GhostInputModifier",
            Self::CharacterChange => "CharacterChangeModifier",
        }
    }

    pub const fn parameters(self) -> ParameterGroup {
        ParameterGroup {
            path: match self {
                Self::GhostInput => INPUT,
                Self::CharacterChange => CHOICE,
            },
            slots: 3,
        }
    }

    pub const fn agreeing(self) -> Option<ParameterGroup> {
        match self {
            Self::GhostInput => Some(ParameterGroup {
                path: BOOLEAN,
                slots: 3,
            }),
            Self::CharacterChange => None,
        }
    }

    /// The caller verifies the registered component and the empty value and
    /// checksum of every placeholder before using these parameter declarations.
    pub fn supported<'a>(
        self,
        paths: impl IntoIterator<Item = &'a str>,
        mut slots: impl FnMut(&str) -> Option<u32>,
        mut field: impl FnMut(&str, u32) -> Option<(&'a str, u32)>,
    ) -> bool {
        let mut declared = |path: &str, second| {
            field(path, 0) == Some(("CallingPlayer", 1_044_773_357))
                && field(path, 1) == Some(second)
                && field(path, 2).is_none()
        };
        [INPUT, BOOLEAN]
            .into_iter()
            .all(|path| slots(path) == Some(3) && declared(path, ("NewValue", 2_686_166_430)))
            && match slots(CHOICE) {
                None => self == Self::GhostInput,
                Some(3) => declared(CHOICE, ("SelectedDisplayName", 1_039_992_496)),
                _ => false,
            }
            && paths.into_iter().all(|p| {
                !p.ends_with(":ClientNotifyValueChanged") || matches!(p, INPUT | BOOLEAN | CHOICE)
            })
    }
}

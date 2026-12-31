//! Shared layout choices used by more than one projection. Only validated
//! build identifiers reach these decisions, including the separate China build.

use super::{BuildId, CHARACTERS};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RoundLayout {
    pub parent: u32,
    pub expanded: bool,
    pub lists: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ModifierLayout {
    Components,
    Inline,
    Shifted,
}

/// The controller's item selection bits and independently measured event forms.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InputLayout {
    pub index_bits: u8,
    pub fourth_in_slot_14: bool,
    pub relinquish: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SelectionLayout {
    WithMappings,
    Standard,
}

impl SelectionLayout {
    pub const fn attachments(self) -> u32 {
        match self {
            Self::WithMappings => 14,
            Self::Standard => 13,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RevealLayout {
    Characters,
    Actors,
    ActorsWithTeam,
}

impl RevealLayout {
    pub const fn source_slot(self) -> u32 {
        match self {
            Self::Characters => 5,
            Self::Actors => 7,
            Self::ActorsWithTeam => 8,
        }
    }
}

impl ModifierLayout {
    pub const fn parent(self) -> u32 {
        match self {
            Self::Components | Self::Inline => 25,
            Self::Shifted => 26,
        }
    }
}

/// The first two fields of an assist are always the type and player. Two
/// three-field layouts use different kinds of equippable reference.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AssistFields {
    Player,
    Instance,
    Class,
    Tagged,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AssistLayout {
    pub point: u32,
    pub base: u32,
    pub fields: AssistFields,
    pub base_measured: bool,
}

impl AssistLayout {
    pub const fn member_count(self) -> u32 {
        match self.fields {
            AssistFields::Player => 2,
            AssistFields::Instance | AssistFields::Class => 3,
            AssistFields::Tagged => 4,
        }
    }
}

impl BuildId {
    pub const fn characters(self) -> bool {
        CHARACTERS.streams(self) != 0
    }

    pub fn rounds(self) -> RoundLayout {
        let version = self.version();
        let parent = match version {
            "11.06" => 88,
            v if v <= "12.05" => 89,
            "12.06" | "12.07" | "12.08" | "13.00" | "13.01" => 92,
            "12.09" | "12.10" | "12.11" => 95,
            "13.02" => 80,
            _ => 81,
        };
        RoundLayout {
            parent,
            expanded: version >= "13.09",
            lists: self.characters(),
        }
    }

    pub fn phase_slot(self) -> u32 {
        match self.version() {
            "13.05" | "13.06" => 115,
            "13.08" => 96,
            v if v >= "13.09" => 103,
            _ => self.rounds().parent + 30,
        }
    }

    pub fn reward_slot(self) -> u32 {
        if self.version() <= "12.03" { 21 } else { 18 }
    }

    pub fn voice_priority_crc(self) -> u32 {
        if self.version() <= "12.07" {
            3_577_416_193
        } else {
            2_146_801_015
        }
    }

    pub fn input(self) -> Option<InputLayout> {
        let v = self.version();
        let index_bits = match v {
            "12.08" | "12.09" | "13.01" | "13.02" | "13.04" | "13.05" | "13.06" => 3,
            "13.10" | "13.11" => 2,
            "12.10" | "12.11" | "13.00" | "13.08" | "13.09" | "china-13.11" => 0,
            _ => return None,
        };
        Some(InputLayout {
            index_bits,
            fourth_in_slot_14: v == "13.11",
            relinquish: !matches!(v, "12.10" | "12.11" | "13.00"),
        })
    }

    pub fn selection(self) -> SelectionLayout {
        if self.version() <= "11.08" {
            SelectionLayout::WithMappings
        } else {
            SelectionLayout::Standard
        }
    }

    pub fn reveal(self) -> Option<RevealLayout> {
        Some(match self.version() {
            "11.08" | "11.10" => RevealLayout::Characters,
            "12.02" | "12.03" | "12.05" | "12.06" | "12.07" | "12.08" | "12.09" | "13.01"
            | "13.02" | "13.04" | "13.05" | "13.06" => RevealLayout::Actors,
            "13.10" | "13.11" | "china-13.11" => RevealLayout::ActorsWithTeam,
            _ => return None,
        })
    }

    pub fn modifiers(self) -> ModifierLayout {
        match self.version() {
            v if v <= "12.03" => ModifierLayout::Components,
            v if v >= "13.09" => ModifierLayout::Shifted,
            _ => ModifierLayout::Inline,
        }
    }

    pub fn damage_assists(self) -> Option<AssistLayout> {
        if !self.characters() {
            return None;
        }
        let version = self.version();
        let fields = match version {
            v if v <= "12.00" => AssistFields::Player,
            v if v <= "12.03" => AssistFields::Instance,
            v if v <= "12.07" => AssistFields::Class,
            _ => AssistFields::Tagged,
        };
        let point = 33 + u32::from(version >= "13.01") + u32::from(version >= "13.10");
        Some(AssistLayout {
            point,
            base: point - 8,
            fields,
            base_measured: !matches!(version, "11.09" | "12.05" | "13.08" | "13.09"),
        })
    }
}

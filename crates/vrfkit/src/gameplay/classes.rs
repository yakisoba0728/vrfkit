//! Exact class links for ability actors, their related objects and four
//! shared objective and pickup classes. The catalog uses agent codenames
//! and ability labels. These labels are independent of physical inventory
//! indices, hotkeys and package folder names.
//!
//! An open can be a dormancy wake. Establish the actor lifetime, ownership
//! and cast independently before counting uses. No timing or radius is
//! inferred from a class.
//!
//! ```
//! use vrfkit::gameplay::classes::{self, Agent, Category};
//! let class = classes::lookup("/Game/GameModes/Bomb/TimedBomb.TimedBomb_C").unwrap();
//! assert_eq!(class.category, Category::Objective);
//! assert!(class.ability.is_none());
//! assert!(Agent::Gumshoe.classes().any(|c| c.category == Category::Trap));
//! ```

use crate::{ActorRecord, ReplayRecords};

macro_rules! directory {
    (Aggrobot) => {
        "AggroBot"
    };
    ($agent:ident) => {
        stringify!($agent)
    };
}

mod assets;
mod catalog;
pub mod client;
pub use assets::Asset;
pub use catalog::CLASSES;

macro_rules! character {
    ($agent:ident) => {
        concat!(
            "/Game/Characters/",
            directory!($agent),
            "/",
            directory!($agent),
            "_PC.",
            directory!($agent),
            "_PC_C"
        )
    };
}

macro_rules! agents {
    ($($agent:ident),+ $(,)?) => {
        /// Agent identities in the measured class catalog.
        #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
        #[non_exhaustive]
        pub enum Agent { $($agent,)+ }

        impl Agent {
            /// Catalog spelling, which can differ from package capitalization.
            #[must_use]
            pub const fn codename(self) -> &'static str {
                match self { $(Self::$agent => stringify!($agent),)+ }
            }

            /// Exact class of this agent's ordinary character body.
            #[must_use]
            pub const fn character_class(self) -> &'static str {
                match self { $(Self::$agent => character!($agent),)+ }
            }

            /// Require the complete body path. Controlled pawns and alternate
            /// forms have their own entries in [`lookup`].
            #[must_use]
            pub fn from_character_class(path: &str) -> Option<Self> {
                match path { $(character!($agent) => Some(Self::$agent),)+ _ => None }
            }
        }
    };
}

agents!(
    Aggrobot,
    BountyHunter,
    Breach,
    Cable,
    Cashew,
    Clay,
    Deadeye,
    Grenadier,
    Guide,
    Gumshoe,
    Hunter,
    Iris,
    Killjoy,
    Mage,
    Nox,
    Pandemic,
    Paprika,
    Phoenix,
    Pine,
    Rift,
    Sarge,
    Sequoia,
    Smonk,
    Sprinter,
    Stealth,
    Terra,
    Thorne,
    Vampire,
    Wraith,
    Wushu,
);

impl Agent {
    /// Catalog entries for this agent in exact path order.
    pub fn classes(self) -> impl Iterator<Item = &'static Class> {
        CLASSES
            .iter()
            .filter(move |c| c.ability.is_some_and(|a| a.agent == self))
    }
}

/// Reference ability slot. There is no numeric conversion to a replay slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Slot {
    Ability1,
    Ability2,
    Grenade,
    Passive,
    Ultimate,
}

/// Catalog association. A shared object can have no ability association.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct Ability {
    pub agent: Agent,
    pub slot: Slot,
}

/// Role of a class in the catalog, independent of its current actor state.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Category {
    Ability,
    AbilityWeapon,
    AlternateForm,
    Arena,
    ArenaCover,
    AttachedEffect,
    ControlledPawn,
    Deployable,
    Effect,
    GroundPickup,
    GroundZone,
    Manager,
    Marker,
    Objective,
    ObjectiveEffect,
    Pickup,
    PickupProjectile,
    Projectile,
    Proxy,
    ReclaimOrb,
    Smoke,
    Summon,
    TeleportAnchor,
    Trail,
    Trap,
    Wall,
    Warning,
    Zone,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Class {
    pub path: &'static str,
    pub category: Category,
    pub ability: Option<Ability>,
}

/// Exact case-sensitive package and class. Bare names and generated
/// subobject aliases require separate evidence and are refused here.
#[must_use]
pub fn lookup(path: &str) -> Option<&'static Class> {
    CLASSES
        .binary_search_by(|c| c.path.cmp(path))
        .ok()
        .map(|i| &CLASSES[i])
}

/// Every catalogued actor open in physical order, including dormancy wakes.
pub fn opens(packet: ReplayRecords<'_>) -> impl Iterator<Item = (&ActorRecord, &'static Class)> {
    packet.actors.iter().filter_map(|actor| {
        if actor.event != "open" {
            return None;
        }
        Some((actor, lookup(actor.class_path.as_deref()?)?))
    })
}

impl super::health::Origin {
    /// Catalog entry for the terminal ability in this checked owner chain.
    #[must_use]
    pub fn ability_class(&self) -> Option<&'static Class> {
        let step = self.steps.last()?;
        if step.actor_net_guid != self.ability_net_guid {
            return None;
        }
        lookup(&step.class_path)
    }
}

impl super::abilities::Possession {
    /// Catalog entry for the controlled pawn that emitted the cast array.
    #[must_use]
    pub fn controlled_class(&self) -> Option<&'static Class> {
        lookup(&self.pawn_class)
    }
}

#[cfg(test)]
mod tests;

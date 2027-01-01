#![forbid(unsafe_code)]

//! Exact classes shared by roster-independent projections. Live roles come
//! from the build-time catalog. A client UI slot or a filename alone never
//! identifies a replay actor.
mod assets;
pub mod client;
pub use assets::Asset;
use vrf_data::client as data;
pub use vrf_data::client::Slot;
use vrf_engine::ReplayRecords;
use vrf_records::ActorRecord;

// Keep the gameplay iterator on Agent while letting vrf-data own the spellings.
macro_rules! agents {
    ($($id:ident),*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        #[non_exhaustive]
        pub enum Agent { $($id),* }

        impl Agent {
            const fn adapt(value: data::Agent) -> Self {
                match value { $(data::Agent::$id => Self::$id),* }
            }
            pub const fn catalog(self) -> data::Agent {
                match self { $(Self::$id => data::Agent::$id),* }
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
    Wushu
);

impl Agent {
    pub const fn codename(self) -> &'static str {
        self.catalog().codename()
    }
    pub const fn character_class(self) -> &'static str {
        self.catalog().character_class()
    }
    pub fn from_character_class(path: &str) -> Option<Self> {
        data::Agent::from_character_class(path).map(Self::adapt)
    }
    pub fn classes(self) -> impl Iterator<Item = &'static Class> {
        CLASSES
            .iter()
            .filter(move |entry| entry.ability.is_some_and(|skill| skill.agent == self))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Ability {
    pub agent: Agent,
    pub slot: Slot,
}

macro_rules! categories {
    ($($role:ident),*) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        #[non_exhaustive]
        pub enum Category { $($role,)* GroundPickup, PickupProjectile, Objective, ObjectiveEffect }
        impl Category {
            const fn adapt(value: data::Role) -> Self {
                match value { $(data::Role::$role => Self::$role),* }
            }
        }
    };
}
categories!(
    Ability,
    AbilityWeapon,
    AlternateForm,
    Arena,
    ArenaCover,
    AttachedEffect,
    ControlledPawn,
    Deployable,
    Effect,
    GroundZone,
    Manager,
    Marker,
    Pickup,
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
    Zone
);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Class {
    pub path: &'static str,
    pub category: Category,
    pub ability: Option<Ability>,
}

const fn standalone(path: &'static str, category: Category) -> Class {
    Class {
        path,
        category,
        ability: None,
    }
}

const WORLD: [Class; 4] = [
    standalone(
        "/Game/GameModes/Bomb/BombDetonationActor_TwoStage.BombDetonationActor_TwoStage_C",
        Category::ObjectiveEffect,
    ),
    standalone(
        "/Game/GameModes/Bomb/TimedBomb.TimedBomb_C",
        Category::Objective,
    ),
    standalone(
        "/Game/Weapons/WeaponPickups/EquippableGroundPickup.EquippableGroundPickup_C",
        Category::GroundPickup,
    ),
    standalone(
        "/Game/Weapons/WeaponPickups/EquippablePickupProjectile.EquippablePickupProjectile_C",
        Category::PickupProjectile,
    ),
];

const LIVE: usize = {
    let (mut i, mut n) = (0, 0);
    while i < data::CLASSES.len() {
        if data::CLASSES[i].live.is_some() {
            n += 1;
        }
        i += 1;
    }
    n
};

// Preserve path order without a second table of character names or an
// allocation on first use. The remaining four actors sort after Characters.
pub static CLASSES: &[Class] = &{
    let mut out = [WORLD[0]; LIVE + WORLD.len()];
    let (mut src, mut dst) = (0, 0);
    while src < data::CLASSES.len() {
        let entry = &data::CLASSES[src];
        if let Some(live) = entry.live {
            out[dst] = Class {
                path: entry.path,
                category: Category::adapt(live.role),
                ability: Some(Ability {
                    agent: Agent::adapt(live.agent),
                    slot: live.slot,
                }),
            };
            dst += 1;
        }
        src += 1;
    }
    while dst < out.len() {
        out[dst] = WORLD[dst - LIVE];
        dst += 1;
    }
    out
};

pub fn lookup(path: &str) -> Option<&'static Class> {
    let index = CLASSES
        .binary_search_by_key(&path, |entry| entry.path)
        .ok()?;
    Some(&CLASSES[index])
}

pub fn opens(rows: ReplayRecords<'_>) -> impl Iterator<Item = (&ActorRecord, &'static Class)> {
    rows.actors
        .iter()
        .filter(|row| row.event == "open")
        .filter_map(|row| Some((row, lookup(row.class_path.as_deref()?)?)))
}

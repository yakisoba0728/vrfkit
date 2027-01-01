#![forbid(unsafe_code)]

//! Opt-in main-stream lifetimes for deployable utility.
//!
//! Each accepted dynamic GUID gets one row in opening order, including
//! separate tripwire endpoints. A dormant wake continues the same lifetime.
//! Actors are identified by complete measured class paths. Ability controllers,
//! ammunition, visual effects and ordinary projectile flight are not deployments.
//!
//! Times are replay milliseconds and positions are world centimetres. Player
//! labels are decimal player-state network GUIDs, meaningful only within this
//! replay. Neither account identifiers nor arbitrary replay text are exported.
//! A channel close alone gives an end time with an unknown cause. Incomplete
//! evidence is left absent, including for an actor still live at end of file.
//! The logical end can precede cleanup. Sub-events retain the observed times
//! of later control, damage and despawn notifications.

mod capture;
mod json;
mod signals;

use crate::classes::{self, Agent, Category, Slot};
pub use capture::{Builder, Error};
use std::collections::BTreeMap;
use vrf_engine::{ReadError, ReplayReader};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum GadgetKind {
    Turret,
    Alarmbot,
    Camera,
    Tripwire,
    Drone,
    ReconDart,
    Trap,
    Teleporter,
    Sensor,
    Companion,
    Beacon,
    Other,
}

impl GadgetKind {
    /// Resolve the exact live catalog class, including older ability slots.
    pub fn from_class_path(path: &str) -> Option<Self> {
        Self::classify(classes::lookup(path)?)
    }

    fn classify(class: &classes::Class) -> Option<Self> {
        use Category as C;
        use GadgetKind::*;
        let ability = class.ability?;
        // Only inspect the asset name after a full catalog match. Some utility
        // travels as a projectile for its entire lifetime, even after landing.
        let name = class.path.rsplit_once('.')?.1;
        Some(match (class.category, ability.agent) {
            (C::Summon, Agent::Killjoy) if ability.slot == Slot::Ability2 => Turret,
            (C::Summon, Agent::Killjoy) => Alarmbot,
            (C::ControlledPawn, Agent::Gumshoe) => Camera,
            (C::ControlledPawn, Agent::Hunter | Agent::Cashew) => Drone,
            (C::Summon | C::ControlledPawn, _) => Companion,
            (C::Trap, Agent::Gumshoe) => Tripwire,
            (C::Trap, Agent::Cable) => Sensor,
            (C::Trap, _) | (C::Deployable, Agent::Gumshoe) => Trap,
            (C::TeleportAnchor, _) => Teleporter,
            (C::Deployable, Agent::Hunter | Agent::BountyHunter)
            | (C::AttachedEffect, Agent::Gumshoe | Agent::Hunter) => ReconDart,
            (C::Deployable | C::ReclaimOrb, _) => Other,
            _ => match name {
                "Projectile_E_Aggrobot_DiscTurret_PowerWave_C" => Companion,
                "GameObject_Sarge_E_SpeedStim_C"
                | "GameObject_Terra_X_DelayedBeam_CastBeacon_C" => Beacon,
                "GameObject_Nox_BarbedWire_C"
                | "Projectile_Killjoy_4_RemoteBees_MultiDetonate_C"
                | "Projectile_Clay_Q_Satchel_Arming_C"
                | "Projectile_Gumshoe_4_CageTrap_C" => Trap,
                // The blade closes at impact. The new pulse actor owns the
                // damage handler and the landed knife's lifetime.
                "Gameobject_Grenadier_E_SuppressionPulse_C"
                | "GameObject_Vampire_4_NearsightAOE_Source_C"
                | "Projectile_Pandemic_4_SmokeGrenade_C"
                | "GameObject_CableJam_CableDeployer_Precomputed_C"
                | "GameObject_FishingHook_CageSphere_C"
                | "GameObject_Thorne_E_Wall_Segment_Fortifying_C"
                | "GameObject_Sequoia_E_Shield_C"
                | "GameObject_Sequoia_E_Orb_C"
                | "GameObject_Thumper_Heal_C"
                | "GameObject_Thumper_Concuss_C"
                | "GameObject_Iris_X_SonicWave_C" => Other,
                _ => return None,
            },
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum GadgetTermination {
    Destroyed,
    Recalled,
    Triggered,
    Expired,
    Unpossessed,
    RoundEnded,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum GadgetEventKind {
    Spawned,
    Deployed,
    Triggered,
    Spotted,
    Unpossessed,
    Recalled,
    Destroyed,
    Expired,
    Despawned,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct GadgetSubEvent {
    pub time_ms: u32,
    pub kind: GadgetEventKind,
}

#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct GadgetLifecycle {
    pub actor_net_guid: u32,
    pub class_path: &'static str,
    pub archetype_path: Option<String>,
    pub kind: GadgetKind,
    /// Internal agent codename from the class catalog.
    pub agent_hint: Option<String>,
    pub owner_player: Option<String>,
    /// Native zero-based round number, when a round can be established.
    pub round_number: Option<u32>,
    pub spawn_ms: u32,
    /// Logical termination, falling back to the channel close if observed.
    pub end_ms: Option<u32>,
    pub duration_ms: Option<u32>,
    pub spawn_location: Option<[f64; 3]>,
    /// Last finite position observed during the actor's network lifetime.
    pub last_location: Option<[f64; 3]>,
    pub termination: GadgetTermination,
    pub destroyed_by_player: Option<String>,
    pub events: Vec<GadgetSubEvent>,
}

#[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct GadgetsReport {
    pub gadgets: Vec<GadgetLifecycle>,
    pub by_kind: BTreeMap<GadgetKind, usize>,
    pub by_termination: BTreeMap<GadgetTermination, usize>,
}

fn reader() -> ReplayReader {
    ReplayReader::new(Builder::options())
}

/// Read utility from a complete replay in memory.
pub fn read_gadgets(bytes: &[u8]) -> Result<GadgetsReport, ReadError<Error>> {
    Ok(reader().project(bytes, Builder::default())?.value)
}

/// Read a seekable replay without buffering the whole input.
pub fn read_gadgets_reader(
    input: impl std::io::Read + std::io::Seek,
) -> Result<GadgetsReport, ReadError<Error>> {
    Ok(reader().project_seek(input, Builder::default())?.value)
}

/// Read a replay through the native path adapter.
#[cfg(not(target_arch = "wasm32"))]
pub fn read_gadgets_path(
    path: impl AsRef<std::path::Path>,
) -> Result<GadgetsReport, ReadError<Error>> {
    Ok(crate::paths::project(reader(), path, Builder::default())?.value)
}

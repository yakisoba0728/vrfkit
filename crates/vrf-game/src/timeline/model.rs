#![forbid(unsafe_code)]

use crate::{
    CustodyInterval, GameplayEvent, ability_casts, agent_mechanics, buy_requests, combat,
    crosshair, doors, economy, firing, footsteps, gadgets, interactables, interactions,
    loadout_state, loot, match_flow, mechanics, melee, performance, physics_forces, pings,
    random_state, recognition, regions, saved_state, scores, spike, spike_actions, spotting,
    statuses, vision_effects as vision, voice_cosmetics as voice, world_clock, zoom,
};
use std::ops::{BitAnd, BitOr, BitOrAssign, Sub};

/// Output categories. Hidden reader dependencies never enable output bits.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct EventMask(u64);

// Keep flags, names, sort priorities and typed payloads in one registry.
// Append new bits and tag numbers without changing existing coordinates.
macro_rules! registry {
    ($($bit:literal $flag:ident $category:ident $name:literal {
        $($order:literal $tag:ident($ty:ty) $label:literal;)+
    })+) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        #[repr(u8)]
        #[non_exhaustive]
        pub enum Category { $($category = $bit,)+ }
        impl Category {
            pub const ALL: &'static [Self] = &[$(Self::$category,)+];
            pub const fn as_str(self) -> &'static str {
                match self { $(Self::$category => $name,)+ }
            }
            pub const fn mask(self) -> EventMask { EventMask(1 << self as u8) }
        }
        impl EventMask {
            $(pub const $flag: Self = Category::$category.mask();)+
            /// Every registered category, including opt-in histories.
            pub const EVERYTHING: Self = Self(0 $(| Self::$flag.0)+);
        }
        /// Numeric discriminants are the tie-break order within a packet.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        #[repr(u8)]
        #[non_exhaustive]
        pub enum Tag { $($($tag = $order,)+)+ }
        impl Tag {
            pub const fn category(self) -> Category {
                match self { $($(Self::$tag => Category::$category,)+)+ }
            }
            pub const fn as_str(self) -> &'static str {
                match self { $($(Self::$tag => $label,)+)+ }
            }
        }
        /// Owned evidence. Crosshair profile text and account subjects are removed.
        #[derive(Debug, Clone, PartialEq)]
        #[non_exhaustive]
        pub enum Payload { $($($tag($ty),)+)+ }
        impl Payload {
            pub const fn tag(&self) -> Tag {
                match self { $($(Self::$tag(_) => Tag::$tag,)+)+ }
            }
        }
    }
}

registry! {
    0 GAMEPLAY Gameplay "gameplay" { 0 Gameplay(GameplayEvent) "gameplay"; }
    1 DAMAGE Damage "damage" {
        1 Damage(scores::Hit) "damage";
        2 Fatal(Box<combat::Fatal>) "fatal";
    }
    2 FIRING Firing "firing" { 3 Shot(Box<firing::Shot>) "shot"; }
    3 SPIKE Spike "spike" {
        4 SpikeWrite(spike::Write) "spike_write";
        5 SpikeCall(spike::Call) "spike_call";
        6 SpikeClock(spike::Clock) "spike_clock";
        7 SpikeBeep(spike::Beep) "spike_beep";
    }
    4 ECONOMY Economy "economy" {
        8 Credit(economy::Write) "credit";
        9 Purchase(economy::Purchase) "purchase";
    }
    5 SPIKE_ACTIONS SpikeActions "spike_actions" { 10 SpikeAction(spike_actions::SpikeActionEvent) "spike_action"; }
    6 FOOTSTEPS Footsteps "footsteps" { 11 Footstep(Box<footsteps::FootstepEvent>) "footstep"; }
    7 VISION_EFFECTS VisionEffects "vision_effects" {
        12 FlashCast(vision::FlashCast) "flash_cast";
        13 FlashPath(vision::FlashPathSample) "flash_path";
        14 FlashExplosion(Box<vision::FlashExplosion>) "flash_explosion";
        15 FlashHit(vision::FlashHit) "flash_hit";
        16 NearsightCast(vision::NearsightCast) "nearsight_cast";
        17 NearsightPath(vision::NearsightPathSample) "nearsight_path";
        18 NearsightActivation(vision::NearsightActivation) "nearsight_activation";
        19 NearsightHit(vision::NearsightHit) "nearsight_hit";
        20 NearsightEnd(vision::NearsightEffectEnded) "nearsight_end";
    }
    8 CROSSHAIR Crosshair "crosshair" { 21 Crosshair(Box<crosshair::CrosshairUpdate>) "crosshair"; }
    9 PINGS Pings "pings" { 22 Ping(pings::PingEvent) "ping"; }
    10 ZOOM Zoom "zoom" { 23 Zoom(zoom::ZoomEvent) "zoom"; }
    11 ABILITY_CASTS AbilityCasts "ability_casts" { 24 AbilityCast(ability_casts::AbilityCastEvent) "ability_cast"; }
    12 INTERACTABLES Interactables "interactables" { 25 Interactable(interactables::InteractableEvent) "interactable"; }
    13 DOORS Doors "doors" { 26 Door(doors::DoorEvent) "door"; }
    14 STATUSES Statuses "statuses" { 27 Status(statuses::StatusEvent) "status"; }
    15 GADGETS Gadgets "gadgets" { 28 Gadget(Box<gadgets::GadgetLifecycle>) "gadget"; }
    16 MATCH_FLOW MatchFlow "match_flow" {
        29 Flow(match_flow::FlowEvent) "flow";
        30 Orb(match_flow::OrbPickup) "orb";
    }
    17 MECHANICS Mechanics "mechanics" {
        31 Posture(mechanics::Transition) "posture";
        32 Weapon(mechanics::WeaponEvent) "weapon";
    }
    18 SPOTTING Spotting "spotting" {
        33 Snapshot(spotting::MinimapSnapshotEvent) "snapshot";
        34 Pulse(spotting::MinimapPulseEvent) "pulse";
    }
    19 BUY_REQUESTS BuyRequests "buy_requests" { 35 BuyRequest(buy_requests::Event) "buy_request"; }
    20 LOOT Loot "loot" {
        36 Pickup(Box<loot::Pickup>) "pickup";
        37 Drop(loot::Drop) "drop";
        38 Storage(loot::Storage) "storage";
        39 Custody(CustodyInterval) "custody";
    }
    21 VOICE_COSMETICS VoiceCosmetics "voice_cosmetics" {
        40 Voice(Box<voice::VoiceLineEvent>) "voice";
        41 Notification(voice::KillNotifyEvent) "notification";
        42 Cosmetic(voice::CosmeticEvent) "cosmetic";
    }
    22 AGENT_MECHANICS AgentMechanics "agent_mechanics" { 43 AgentMechanic(agent_mechanics::AgentMechanicEvent) "agent_mechanic"; }
    23 REGIONS Regions "regions" { 44 RegionObservation(regions::Observation) "region_observation"; }
    24 MELEE Melee "melee" { 45 MeleeImpact(Box<melee::Impact>) "melee_impact"; }
    25 PERFORMANCE Performance "performance" { 46 PerformanceReading(performance::Observation) "performance_reading"; }
    26 RULES_TUNING RulesTuning "rules_tuning" { 47 RuleObservation(super::RuleObservation) "rule_observation"; }
    27 SAVED_STATE SavedState "saved_state" { 48 SavedStateObservation(saved_state::Observation) "saved_state_observation"; }
    28 WORLD_CLOCK WorldClock "world_clock" { 49 WorldClockEvent(world_clock::Event) "world_clock_event"; }
    29 INTERACTIONS Interactions "interactions" { 50 InteractionEvent(interactions::Event) "interaction_event"; }
    30 PHYSICS_FORCES PhysicsForces "physics_forces" { 51 PhysicsForceEvent(physics_forces::Event) "physics_force_event"; }
    31 RECOGNITION Recognition "recognition" { 52 RecognitionObservation(recognition::Observation) "recognition_observation"; }
    32 LOADOUT_STATE LoadoutState "loadout_state" { 53 LoadoutWrite(Box<loadout_state::Write>) "loadout_write"; }
    33 RANDOM_STATE RandomState "random_state" { 54 RandomStateChange(random_state::Write) "random_state_change"; }
}

impl EventMask {
    pub const NONE: Self = Self(0);
    /// The original 23 categories. This preset is frozen for v1 consumers.
    pub const ALL: Self = Self(0x7f_ffff);
    /// The eleven opt-in histories beyond [Self::ALL].
    pub const EXTENDED: Self = Self(Self::EVERYTHING.0 & !Self::ALL.0);
    /// Alias for [Self::EVERYTHING].
    pub const EXTENDED_ALL: Self = Self::EVERYTHING;
    pub const COMBAT: Self = Self::DAMAGE.union(Self::FIRING);
    pub const CORE: Self = Self::GAMEPLAY
        .union(Self::COMBAT)
        .union(Self::SPIKE)
        .union(Self::ECONOMY);
    pub const UTILITY: Self = Self::VISION_EFFECTS
        .union(Self::ABILITY_CASTS)
        .union(Self::STATUSES)
        .union(Self::GADGETS)
        .union(Self::AGENT_MECHANICS);
    pub const WORLD: Self = Self::INTERACTABLES.union(Self::DOORS);
    pub const SOCIAL: Self = Self::PINGS
        .union(Self::BUY_REQUESTS)
        .union(Self::VOICE_COSMETICS);

    pub const fn bits(self) -> u64 {
        self.0
    }
    pub const fn checked(bits: u64) -> Option<Self> {
        if bits & !Self::EVERYTHING.0 == 0 {
            Some(Self(bits))
        } else {
            None
        }
    }
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }
    pub const fn intersects(self, other: Self) -> bool {
        self.0 & other.0 != 0
    }
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
}

impl BitOr for EventMask {
    type Output = Self;
    fn bitor(self, rhs: Self) -> Self {
        self.union(rhs)
    }
}
impl BitOrAssign for EventMask {
    fn bitor_assign(&mut self, rhs: Self) {
        *self = self.union(rhs);
    }
}
impl BitAnd for EventMask {
    type Output = Self;
    fn bitand(self, rhs: Self) -> Self {
        Self(self.0 & rhs.0)
    }
}
impl Sub for EventMask {
    type Output = Self;
    fn sub(self, rhs: Self) -> Self {
        Self(self.0 & !rhs.0)
    }
}

/// Category selections never include user-supplied text in error messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ParseMaskError {
    #[error("empty timeline category")]
    Empty,
    #[error("unknown timeline category or combined preset")]
    Unknown,
    #[error("duplicate timeline category")]
    Duplicate,
}

impl std::str::FromStr for EventMask {
    type Err = ParseMaskError;

    /// Accept a comma-separated list of unique [Category::as_str] names
    /// or a single preset of `all` (23) or `everything` (34).
    fn from_str(selection: &str) -> Result<Self, Self::Err> {
        let selection = selection.trim();
        if selection.eq_ignore_ascii_case("all") {
            return Ok(Self::ALL);
        }
        if selection.eq_ignore_ascii_case("everything") {
            return Ok(Self::EVERYTHING);
        }
        let mut mask = Self::NONE;
        for name in selection.split(',').map(str::trim) {
            if name.is_empty() {
                return Err(ParseMaskError::Empty);
            }
            let bit = Category::ALL
                .iter()
                .find(|category| category.as_str().eq_ignore_ascii_case(name))
                .ok_or(ParseMaskError::Unknown)?
                .mask();
            if mask.intersects(bit) {
                return Err(ParseMaskError::Duplicate);
            }
            mask |= bit;
        }
        Ok(mask)
    }
}

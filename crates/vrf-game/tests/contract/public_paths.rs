#![forbid(unsafe_code)]

// Every import is part of the external contract, including modules whose
// implementation now lives under a private parent.
#[allow(unused_imports)]
use vrf_game::{
    abilities, ability_casts, agent_mechanics, arenas, blinds, buy_requests, classes, combat,
    connections, crosshair, economy, effects, firing, footsteps, gadgets, health, interactions,
    items, lives, loadout_state, loot, match_flow, mechanics, melee, performance, physics_forces,
    pings, random_state, recognition, records, regions, review, rules_tuning, saved_state, scores,
    spike, spike_actions, spotting, statuses, targets, timeline, ultimates, vision_effects,
    voice_cosmetics, weapons, world, world_clock, zoom,
};

#[allow(unused_imports)]
use vrf_game::{
    ActorReference, ActorReferenceStatus, AresRoundOutcome, AresTeamRole, Association,
    Associations, BodyClaim, BodyIdentity, BodyWrite, CheckpointVisitor, CustodyInterval,
    CustodySource, DamageEvent, DamageKind, Death, DeathIdentity, DeathLedger, DeathRound,
    DefuseEvidence, EliminatedTeam, EventCounts, EventStream, GameplayError, GameplayEvent,
    GameplayEventSink, GameplayEvidence, GameplayKind, GameplayObservation, GameplaySource,
    IdentityError, IdentityResolution, IdentityStatus, IdentityUnresolved, InputAssociation,
    InputSpawn, InputSummary, InputTimeline, InputTimelineError, Inventory, KillEvent, KillMatch,
    KillObservation, LifeChange, MainIdentityTimeline, MatchBuilder, MatchError, MatchOptions,
    MatchSummary, MovementIdentity, NativeEventSource, Options, PhaseTransition, PlantSite,
    PlayedRound, Player, Projection, PublicText, RecordProvenance, RecordedInput, RewardEnd,
    RewardLedger, RewardLife, RewardPosition, Roster, RosterBuilder, RosterError, RoundCounts,
    RoundInfoEvent, RoundPhase, RoundResultEvent, RoundStart, RoundTable, RoundWin, SiteSource,
    SlotContents, SlotSelection, SpawnedCharacterObservation, Spike, SpikeCarrier, SpikeCustody,
    SpikeHolder, Subject, Team, TeamCoverage, TeamEconomyEvent, TeamReport, TeamResult,
    damage_events, kill_events, native_event, native_event_with_activity, parent, read,
    requirements, round_info_events, round_phase_event, round_result_events, round_result_update,
    spawned_character_observation, split_index, stream, team_economy_events,
};

#[cfg(not(target_arch = "wasm32"))]
#[allow(unused_imports)]
use vrf_game::{read_path, stream_path};

#[test]
fn aliases_keep_the_same_types() {
    use vrf_game::{
        doors, interactables,
        timeline::FullTimeline,
        world::{doors as world_doors, interactables as world_interactables},
    };

    let _: Option<doors::DoorEvent> = None::<world_doors::DoorEvent>;
    let _: Option<interactables::InteractableEvent> =
        None::<world_interactables::InteractableEvent>;
    let _: Option<FullTimeline> = None::<timeline::TimelineReport>;
    let _: zoom::Error = pings::Error::Incomplete;
    let _: performance::Error = regions::Error::Incomplete;
    let _: melee::Error = regions::Error::Clock;
    let _: interactions::Error = world_clock::Error::Incomplete;
    let _: physics_forces::Error = world_clock::Error::Clock;
    let _: Option<rules_tuning::Error> = None::<saved_state::Error>;
    let _: Option<rules_tuning::Array<u32>> = None::<saved_state::Array<u32>>;
}

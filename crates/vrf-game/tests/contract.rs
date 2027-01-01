#![forbid(unsafe_code)]

//! Synthetic end-to-end and typed observation contracts.

#[path = "contract/abilities.rs"]
mod abilities;
#[path = "contract/agent_mechanics.rs"]
mod agent_mechanics;
#[path = "contract/arena.rs"]
mod arena;
#[path = "contract/attached.rs"]
mod attached;
#[path = "contract/awards_resource_seed.rs"]
mod awards_resource_seed;
#[path = "contract/balances.rs"]
mod balances;
#[path = "contract/buy_requests_loot.rs"]
mod buy_requests_loot;
#[path = "contract/catalog.rs"]
mod catalog;
#[path = "contract/connections.rs"]
mod connections;
#[path = "contract/consumer.rs"]
mod consumer;
#[path = "contract/contacts.rs"]
mod contacts;
#[path = "contract/crosshair.rs"]
mod crosshair;
#[path = "contract/custody.rs"]
mod custody;
#[path = "contract/doors.rs"]
mod doors;
#[path = "contract/evidence.rs"]
mod evidence;
#[path = "contract/footsteps.rs"]
mod footsteps;
#[path = "contract/gadgets.rs"]
mod gadgets;
#[path = "contract/grouping.rs"]
mod grouping;
#[path = "contract/lineage.rs"]
mod lineage;
#[path = "contract/match_flow_mechanics.rs"]
mod match_flow_mechanics;
#[path = "contract/match_ledger.rs"]
mod match_ledger;
#[path = "contract/match_rounds.rs"]
mod match_rounds;
#[path = "contract/movement.rs"]
mod movement;
#[path = "contract/observations.rs"]
mod observations;
#[path = "contract/optional_histories.rs"]
mod optional_histories;
#[path = "contract/phases.rs"]
mod phases;
#[path = "contract/public_paths.rs"]
mod public_paths;
#[path = "contract/regions_melee_perf.rs"]
mod regions_melee_perf;
#[path = "contract/review.rs"]
mod review;
#[path = "contract/rewards.rs"]
mod rewards;
#[path = "contract/rules_saved_skirmish.rs"]
mod rules_saved_skirmish;
#[path = "contract/saved.rs"]
mod saved;
#[path = "contract/skirmish.rs"]
mod skirmish;
#[path = "contract/spike_actions.rs"]
mod spike_actions;
#[path = "contract/spotting.rs"]
mod spotting;
#[path = "contract/statuses.rs"]
mod statuses;
#[path = "contract/stream.rs"]
mod stream;
#[path = "contract/support.rs"]
mod support;
#[path = "contract/timeline.rs"]
mod timeline;
#[path = "contract/ultimates.rs"]
mod ultimates;
#[path = "contract/vision_effects.rs"]
mod vision_effects;
#[path = "contract/voice_cosmetics.rs"]
mod voice_cosmetics;
#[path = "contract/walls.rs"]
mod walls;
#[path = "contract/world_use_physics.rs"]
mod world_use_physics;

use vrf_testkit::{
    Build,
    actor::Actor,
    frame::Frame,
    replication::{layout, uint},
    schema::{Group, Guid, Snapshot},
};

const STATE: &str = "/Game/GameModes/Bomb/BombGameState.BombGameState_C";
const PHASE: &str = "/Script/ShooterGame.ShooterGameState:MulticastSetPhase";

fn phase_packet(phases: &[u8], named: bool) -> Vec<u8> {
    let actor = Actor::new(Build::V1311, 2, 3);
    let schema = Snapshot {
        guids: vec![Guid::new(3, 0, STATE)],
        groups: vec![
            Group::cache(1, STATE, 32)
                .field(25, "MulticastSetPhase", 1520891497)
                .field(0, "ClientBuyPhaseEnd", 1)
                .field(1, "ClientRoundStart", 2)
                .field(2, "Multicast Side Switch Event", 3)
                .field(13, "ClientResetRound", 4),
            Group::new(2, PHASE, 1).field(0, "NewPhase", 3954716686),
        ],
    };
    let mut calls = Vec::new();
    for &code in phases {
        calls.push((25, layout(&[(0, uint(code.into(), 8))])));
        if named {
            let handle = match code {
                2 => 13,
                3 => 1,
                4 => 0,
                6 => 2,
                _ => continue,
            };
            calls.push((handle, vec![]));
        }
    }
    Frame::new(1.0)
        .schema(&schema)
        .bunch(actor.open(None, &actor.calls(32, &calls)))
        .encode()
}

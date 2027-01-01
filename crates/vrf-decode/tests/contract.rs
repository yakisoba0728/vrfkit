#![forbid(unsafe_code)]
//! Independent checks of the public decoding and interop surface.

#[path = "contract/abilities.rs"]
mod abilities;
#[path = "contract/arrays.rs"]
mod arrays;
#[path = "contract/calls.rs"]
mod calls;
#[path = "contract/capture.rs"]
mod capture;
#[path = "contract/catalog.rs"]
mod catalog;
#[path = "contract/combat.rs"]
mod combat;
#[path = "contract/combat_projection.rs"]
mod combat_projection;
#[path = "contract/corpus_1311_expansion.rs"]
mod corpus_1311_expansion;
#[path = "contract/corpus_downed_combat.rs"]
mod corpus_downed_combat;
#[path = "contract/corpus_masks.rs"]
mod corpus_masks;
#[path = "contract/corpus_match_cosmetics.rs"]
mod corpus_match_cosmetics;
#[path = "contract/corpus_world_instances.rs"]
mod corpus_world_instances;
#[path = "contract/doors.rs"]
mod doors;
#[path = "contract/effects.rs"]
mod effects;
#[path = "contract/fields.rs"]
mod fields;
#[path = "contract/final_combat_abilities.rs"]
mod final_combat_abilities;
#[path = "contract/final_economy.rs"]
mod final_economy;
#[path = "contract/final_tail.rs"]
mod final_tail;
#[path = "contract/grouped.rs"]
mod grouped;
#[path = "contract/instances.rs"]
mod instances;
#[path = "contract/matrix.rs"]
mod matrix;
#[path = "contract/movement.rs"]
mod movement;
#[path = "contract/overlay.rs"]
mod overlay;
#[path = "contract/owners.rs"]
mod owners;
#[path = "contract/projection.rs"]
mod projection;
#[path = "contract/reflection.rs"]
mod reflection;
#[path = "contract/replicated.rs"]
mod replicated;
#[path = "contract/round_state.rs"]
mod round_state;
#[path = "contract/support.rs"]
mod support;
#[path = "contract/table_fields.rs"]
mod table_fields;
#[path = "contract/views.rs"]
mod views;

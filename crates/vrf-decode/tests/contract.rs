#![forbid(unsafe_code)]
//! Independent checks of the public decoding and interop surface.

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
#[path = "contract/doors.rs"]
mod doors;
#[path = "contract/effects.rs"]
mod effects;
#[path = "contract/fields.rs"]
mod fields;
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
#[path = "contract/reflection.rs"]
mod reflection;
#[path = "contract/replicated.rs"]
mod replicated;
#[path = "contract/support.rs"]
mod support;
#[path = "contract/views.rs"]
mod views;

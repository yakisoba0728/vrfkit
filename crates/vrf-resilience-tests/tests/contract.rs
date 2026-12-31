#![forbid(unsafe_code)]

//! One test binary so the CI runner bounds all cases together.

#[path = "contract/bits.rs"]
mod bits;
#[path = "contract/cli.rs"]
mod cli;
#[path = "contract/container.rs"]
mod container;
#[path = "contract/decode.rs"]
mod decode;
#[path = "contract/engine.rs"]
mod engine;
#[path = "contract/export.rs"]
mod export;
#[path = "contract/fixtures.rs"]
mod fixtures;
#[path = "contract/net.rs"]
mod net;
#[path = "contract/projections.rs"]
mod projections;
#[path = "contract/schema.rs"]
mod schema;

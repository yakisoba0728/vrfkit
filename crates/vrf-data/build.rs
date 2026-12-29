#![forbid(unsafe_code)]

//! Compile the explicit runtime manifest. Test declarations are never inputs.

#[path = "src/checksum.rs"]
pub mod checksum;
#[path = "src/compiler/mod.rs"]
mod compiler;
#[path = "src/enums/facts.rs"]
pub mod enum_facts;
#[path = "src/field.rs"]
pub mod field;
#[path = "src/key.rs"]
pub mod key;
#[path = "src/routes/facts.rs"]
pub mod route_facts;
#[path = "src/versions.rs"]
pub mod versions;

fn main() {
    use std::{env, fs, path::PathBuf};

    for input in compiler::INPUTS {
        println!("cargo:rerun-if-changed={}", input.path);
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo build directory"));
    for (name, rust) in compiler::compile() {
        fs::write(out.join(name), rust).expect("write static catalog");
    }
}

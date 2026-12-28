//! Bake compiler provenance into the generator without reading a repository,
//! local configuration, machine identifiers, timestamps or replay files.
use std::{env, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let info = Command::new(env::var_os("RUSTC").expect("rustc"))
        .arg("--version")
        .output()
        .expect("read rustc version");
    assert!(info.status.success());
    let compiler = std::str::from_utf8(&info.stdout)
        .expect("compiler version")
        .trim();
    println!("cargo:rustc-env=SYNTH_COMPILER={compiler}");
    for name in ["PROFILE", "TARGET", "OPT_LEVEL"] {
        println!("cargo:rustc-env=SYNTH_{name}={}", env::var(name).unwrap());
    }
}

#![forbid(unsafe_code)]

//! Describe the generator at compile time. Keep paths, machine identity and
//! wall clocks out of the JSON returned by a relocated executable.
use std::{env, process::Command};

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    for key in ["TARGET", "PROFILE", "OPT_LEVEL"] {
        let value = env::var(key).expect("Cargo build property");
        println!("cargo::rustc-env=GENERATOR_{key}={value}");
    }
    let compiler = env::var_os("RUSTC").expect("Cargo compiler");
    let output = Command::new(compiler)
        .arg("--version")
        .output()
        .expect("read compiler identity");
    assert!(output.status.success(), "compiler identity unavailable");
    let line = std::str::from_utf8(&output.stdout)
        .expect("compiler version text")
        .trim_end();
    assert!(!line.is_empty() && !line.contains(['\n', '\r']));
    println!("cargo::rustc-env=GENERATOR_COMPILER={line}");
}

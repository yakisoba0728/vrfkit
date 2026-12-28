//! This is a required gate. An unavailable Python or Arrow is a failure.
use std::{env, process::Command};

#[test]
fn cli_parquet_reports_and_jsonl() {
    let python = env::var_os("PYTHON")
        .unwrap_or_else(|| if cfg!(windows) { "python" } else { "python3" }.into());
    let status = Command::new(python)
        .arg("-B")
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/conformance.py"))
        .args([
            env!("CARGO_BIN_EXE_vrf-synth"),
            env!("CARGO_BIN_EXE_synth-consumer"),
        ])
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .env("OPENBLAS_NUM_THREADS", "1")
        .env("OMP_NUM_THREADS", "1")
        .status()
        .expect("Set PYTHON to the interpreter with the root requirements.txt installed");
    assert!(
        status.success(),
        "synthetic Python pipeline exited with {status}"
    );
}

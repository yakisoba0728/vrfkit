#![forbid(unsafe_code)]
#![cfg(not(target_arch = "wasm32"))]

//! Exercise the public facade and the native dispatcher on synthetic data.

#[path = "contract/arguments.rs"]
mod arguments;
#[cfg(feature = "export")]
#[path = "contract/export.rs"]
mod export;
#[path = "contract/facade.rs"]
mod facade;
#[path = "contract/gameplay.rs"]
mod gameplay;
#[path = "contract/reports.rs"]
mod reports;
#[path = "contract/scan.rs"]
mod scan;
#[path = "contract/timeline.rs"]
mod timeline;
#[cfg(feature = "vrfview")]
#[path = "contract/vrfview.rs"]
mod vrfview;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use vrf_testkit::{Replay, TestDir, event::EventKind, replay::*};
use vrfkit::{CommandError, cli};

const HIDE: &str = "--redact-identifiers";

struct Run {
    status: Result<ExitCode, CommandError>,
    out: String,
    err: String,
}

impl Run {
    #[track_caller]
    fn code(&self, expected: u8) -> &Self {
        assert_eq!(
            self.status.as_ref().unwrap(),
            &ExitCode::from(expected),
            "unexpected status with stderr {}",
            self.err
        );
        self
    }

    #[track_caller]
    fn error(&self) -> String {
        self.status
            .as_ref()
            .unwrap_err()
            .terminal_message()
            .into_owned()
    }
}

fn argv(args: &[&str]) -> Vec<String> {
    std::iter::once("custom-program-name")
        .chain(args.iter().copied())
        .map(String::from)
        .collect()
}

fn invoke(args: &[&str]) -> Run {
    let mut out = Vec::new();
    let mut err = Vec::new();
    let status = cli::run(&argv(args), &mut out, &mut err);
    Run {
        status,
        out: String::from_utf8(out).unwrap(),
        err: String::from_utf8(err).unwrap(),
    }
}

fn name(path: &Path) -> &str {
    path.to_str().unwrap()
}

fn replay(root: &TestDir) -> PathBuf {
    let file = root.join("private-input");
    fs::write(&file, stream()).unwrap();
    file
}

fn stream() -> Vec<u8> {
    let main = actor_frame(1.0, &[], 3, "private-main", &[&unresolved_packet()]);
    let snapshot = actor_frame(1.5, &[], 3, "private-saved", &[&unresolved_packet()]);
    let mut input = Replay::default();
    input
        .event(&EventKind::RoundStarted(0).at(1))
        .data(0, 1000, &main)
        .push_chunk(45, &[1, 2])
        .checkpoint(1, 1500, &checkpoint_tables(&snapshot))
        .event(&EventKind::SpikePlanted.at(2000));
    input.finish()
}

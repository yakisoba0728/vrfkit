//! What the binary-level tests share: the real `vrfkit` binary, scratch
//! directories, readers for its text and JSON, and synthetic replays.

// Each test crate uses a different subset.
#![allow(dead_code, unused_imports)]

use std::error::Error;
use std::path::Path;
use std::process::Command;

use vrf_transform::helpers::{advance_state, initial_prng_b, swap_adjacent_bits_u64};
use vrf_transform::versions::V12_10;
use vrf_transform::{SeededTransform, TransformVersion, seed_for};

pub use vrf_testkit::replay::*;
pub use vrf_testkit::*;
use vrfkit::SchemaError;

pub fn replay_frames(frames: &[u8]) -> Vec<u8> {
    let mut data = replay_preamble();
    data.extend(chunk(1, &replay_data(frames, frames.len())));
    data
}

pub fn schema_limits(groups: usize, slots: usize) -> vrfkit::SchemaLimits {
    vrfkit::SchemaLimits::default()
        .with_max_groups(groups)
        .with_max_field_slots(slots)
}

#[track_caller]
pub fn assert_limit(
    error: &(dyn Error + 'static),
    resource: &'static str,
    requested: usize,
    limit: usize,
) {
    assert_eq!(
        schema_cause(error),
        Some(&SchemaError::ResourceLimit {
            resource,
            requested,
            limit
        })
    );
}

pub fn accept_event(_: vrfkit::ReplayEvent<'_>) -> Result<(), std::convert::Infallible> {
    Ok(())
}

pub fn record_events(
    out: &mut Vec<String>,
) -> impl FnMut(vrfkit::ReplayEvent<'_>) -> Result<(), std::convert::Infallible> {
    move |event| {
        out.push(format!("{event:?}"));
        Ok(())
    }
}

pub fn unknown_event_chunk() -> Vec<u8> {
    let mut event = Vec::new();
    add_fstring(&mut event, "synthetic-event");
    add_fstring(&mut event, "unknown-test-group");
    add_fstring(&mut event, "");
    add_u32(&mut event, 1500);
    add_u32(&mut event, 1501);
    add_i32(&mut event, 3);
    event.extend([0x12, 0x34, 0x56, 0xff]); // final byte is outside declared payload
    chunk(3, &event)
}

pub fn schema_cause<'a>(error: &'a (dyn Error + 'static)) -> Option<&'a SchemaError> {
    let mut current = Some(error);
    while let Some(error) = current {
        if let Some(schema) = error.downcast_ref::<SchemaError>() {
            return Some(schema);
        }
        current = error.source();
    }
    None
}

/// A declaration of eight slots ending before its field flag and frame tail.
/// Schema limits must win over the subsequent truncation error.
pub fn truncated_group_frame() -> Vec<u8> {
    let mut frames = BitWriter::new();
    frames
        .i32(0)
        .f32(1.0)
        .int_packed(1)
        .int_packed(1)
        .int_packed(1)
        .fstring("TooLarge")
        .int_packed(8);
    pack(&frames)
}

pub struct Run {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

impl Run {
    #[track_caller]
    pub fn expect_code(self, code: i32) -> Self {
        assert_eq!(self.code, Some(code), "{}\n{}", self.stdout, self.stderr);
        self
    }
}

#[cfg(feature = "export")]
pub fn export(path: &Path, out: &Path, flags: &[&str]) -> Run {
    let mut args = vec!["export", path_arg(path), "--out", path_arg(out)];
    args.extend_from_slice(flags);
    vrfkit(&args)
}

#[track_caller]
pub fn diagnostic_json(path: &Path, out: &Path) -> String {
    vrfkit(&["diag", path_arg(path), "--json", path_arg(out)]).expect_code(0);
    std::fs::read_to_string(out).expect("diag wrote its JSON")
}

pub fn vrfkit(args: &[&str]) -> Run {
    let output = Command::new(env!("CARGO_BIN_EXE_vrfkit"))
        .args(args)
        .output()
        .expect("run the vrfkit binary");
    Run {
        code: output.status.code(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

pub fn path_arg(path: &Path) -> &str {
    path.to_str().expect("scratch paths are UTF-8")
}

/// A fresh directory under Cargo's per-target scratch area.
pub fn scratch(test: &str, name: &str) -> TestDir {
    TestDir::under(
        Path::new(env!("CARGO_TARGET_TMPDIR")),
        &format!("{test}-{name}"),
    )
}

/// The text after `label` on the one line that starts with it (after its
/// indent), spacing normalised: padding differs between outputs, the numbers
/// must not.
pub fn line_value(output: &str, label: &str) -> String {
    let lines: Vec<&str> = output
        .lines()
        .filter_map(|line| line.trim_start().strip_prefix(label))
        .collect();
    assert_eq!(lines.len(), 1, "expected one `{label}` line:\n{output}");
    lines[0].split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The unsigned integer after `"key": `, which must occur exactly once; the
/// leading quote keeps `"frames"` from matching inside `"replay_data_frames"`.
pub fn json_u64(json: &str, key: &str) -> u64 {
    let needle = format!("\"{key}\": ");
    let hits: Vec<usize> = json.match_indices(&needle).map(|(at, _)| at).collect();
    assert_eq!(hits.len(), 1, "expected one {needle:?} in:\n{json}");
    json[hits[0] + needle.len()..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect::<String>()
        .parse()
        .unwrap_or_else(|_| panic!("{needle:?} is not followed by an integer in:\n{json}"))
}

/// Check the diagnostic pass against the checkpoint rows delivered by the
/// public Reader. Return the report for fixture-specific assertions.
pub fn check_diagnostic_counts(data: &[u8], counts: vrfkit::CheckpointTotals) -> String {
    let dir = scratch("checkpoint-diag", "rows");
    let path = dir.join("input.vrf");
    std::fs::write(&path, data).unwrap();
    let run = vrfkit(&["diag", path_arg(&path), "--include-payloads"]);
    assert_eq!(run.code, Some(0), "{}", run.stderr);
    for (key, expected) in [
        ("field_rows_dropped", counts.field_rows),
        ("actor_rows_dropped", counts.actor_rows),
        ("movement_rows_dropped", counts.movement_rows),
    ] {
        assert_eq!(json_u64(&run.stdout, key), expected, "{key}");
    }
    run.stdout
}

pub fn actor_open_packet(channel: u32, actor: u32, plain: &[bool]) -> Vec<u8> {
    let mut opened = BitWriter::new();
    opened
        .int_packed(actor)
        .extend_bits(&actor_block(plain, actor));
    reliable_packet(channel, &opened, true, None)
}

/// `actor`'s own ClassNetCache content block around `plain`, a whole number of
/// 64-bit words, encoded with the 12.10 transform `replay_preamble` declares.
/// Only aligned words are encoded, and the block is round-tripped before
/// framing, isolating Reader failures from a malformed test encoder. Transform
/// correctness has separate golden tests.
pub fn actor_block(plain: &[bool], actor: u32) -> BitWriter {
    assert_eq!(plain.len() % 64, 0);
    let bit_count = plain.len();
    let mut encoded = pack(plain);
    let seed = seed_for(bit_count, actor);
    let mut state = seed;
    let mut prng_a = V12_10::initial_prng_a(seed);
    let mut prng_b = initial_prng_b(seed);
    for bytes in encoded.chunks_exact_mut(8) {
        let wanted = u64::from_le_bytes(bytes.try_into().unwrap());
        let mut value = swap_adjacent_bits_u64(wanted);
        value ^= !u64::from(state.rotate_right(4));
        value = value.rotate_left(state.rotate_right(5) % 63 + 1);
        value = value.wrapping_add(u64::from(state.rotate_right(6)));
        value = swap_adjacent_bits_u64(value);
        value = value.rotate_left(state.rotate_right(8) % 63 + 1);
        assert_eq!(V12_10::word64(value, state), wanted);
        bytes.copy_from_slice(&value.to_le_bytes());
        advance_state(&mut state, &mut prng_a, &mut prng_b);
    }
    let mut decoded = encoded.clone();
    TransformVersion::V1210
        .apply(&mut decoded, bit_count, seed)
        .unwrap();
    assert_eq!(decoded, pack(plain));
    let mut block = BitWriter::new();
    block
        .extend_bits(&[false, true]) // ClassNetCache, actor block
        .int_packed(bit_count as u32)
        .bytes(&encoded);
    block
}

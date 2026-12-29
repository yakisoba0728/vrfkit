# Synthetic replay conformance

The standalone workspace builds the `vrf-synth` generator, checker and benchmark
driver. It creates every input from invented events, explicit wire declarations
and the dependency-free builders in `dev/vrf-testkit`. Its generators accept no
input replay, directory of assets, random seed or clock. The suite has its own
lockfile and always invokes the CLI executable supplied by the caller.

## Reproduce the hosted job

Run from the repository root with Rust 1.86.0 and a Python 3.12 virtual environment
activated. The pinned Python dependencies include PyArrow and NumPy.

```bash
set -eu
export CARGO_TARGET_DIR="$PWD/target/rw-q-synth-suite" CARGO_BUILD_JOBS=6
export PYTHON="$(command -v python)" OPENBLAS_NUM_THREADS=1
export VRFKIT_EXE="$CARGO_TARGET_DIR/debug/vrfkit"
manifest=crates/vrf-synth-suite/Cargo.toml
"$PYTHON" -m pip install --only-binary=":all:" -r dev/ci/python-3.12.txt
"$PYTHON" -m pip check
cargo +1.86.0 build --locked -p vrfkit --bin vrfkit
cargo +1.86.0 fmt --manifest-path "$manifest" --check
cargo +1.86.0 clippy --manifest-path "$manifest" --all-targets --locked -- -D warnings
cargo +1.86.0 test --manifest-path "$manifest" --locked
```

The `synth-suite` job in `.github/workflows/ci.yml` supplies `VRFKIT_EXE` and
`PYTHON`. The integration test forwards these as `--cli PATH` and `--python PATH`.
GitHub Actions requires both. Locally, omitting `VRFKIT_EXE` runs the library
and generator tests alone. Supplying only `VRFKIT_EXE` adds the CLI checks and a
one-block benchmark. The repository helper `dev/ci/suite.py` checks unittest
discovery in other jobs. Cargo runs this crate's integration test directly.

## Run individual commands

Use a new destination for each generation or report. The checker and benchmark
use temporary directories and keep the requested JSON report only.

```bash
scratch="$(mktemp -d)"
cargo +1.86.0 build --manifest-path "$manifest" --locked --bin vrf-synth
driver="$CARGO_TARGET_DIR/debug/vrf-synth"
"$driver" identity
"$driver" generate all "$scratch/cases"
"$driver" generate s1 "$scratch/motion"
"$driver" check --cli "$VRFKIT_EXE" --python "$PYTHON"
"$driver" scale 1 "$scratch/scale"
"$driver" benchmark --cli "$VRFKIT_EXE" --blocks 1 --out "$scratch/smoke.json"
```

`identity` lists the case names in generation order. `check` (also spelled
`conformance`) runs 31 cases through six subprocesses each. These cover redacted
JSON inspection, redacted validation and diagnostics, main export, checkpoint
export and serial checkpoint export. Exit status, stdout and stderr are checked
separately. Reports must omit the synthetic input marker and account strings.
Exports retain synthetic identifiers for joins. Keep all replay and export data
in temporary storage.

| Recipes | Evidence checked |
| --- | --- |
| `s1`, `no-reviver` | Fragmented movement, replacement body, same-time corrections, missing caster |
| `s2`, `duel`, `lag`, `reuse` | Damage, death and revival clocks, strict pairing and ambiguous evidence |
| `s3`, `reopen`, `section-invalid` | Direct and proxy custody, same-time writes, plant attempts and defuse |
| `s4`, `rival-armor` | Equipment transfer, armor attachment, ultimate balance and round grants |
| `s5`, `rays`, `sparse-ray` | Overlapping blinds, refresh, paired casts, walls, ground cells and firing |
| `s6`, `partial`, `schema-loss` | Three independently declared snapshots, missing argument group and unfinished fragment |
| `s7`, `swift-cn`, `overtime`, `short-handed`, `award`, `switch-tie` | Regional decoding, side switches, forty rounds, partial roster and score award |
| `s8`, `clip`, `conflict`, `bad-phase` | Repeated or conflicting results, source numbering and declaration drift |
| `future`, `packet-cut`, `truncated`, `bad-gzip` | Metadata-only build, failed validation, invalid containers |

## What a pass establishes

- Each small input is unique, under 50,000 bytes and identical across independent
  generations. Authored counts in `src/evidence.rs` cover movement, calls, events,
  players, checkpoint isolation and selected typed routes.
- The tests compare memory, bounded stream, seek, prefetch and serial readers.
  They check transform boundaries, scalar widths, record ordering, partial
  reassembly, callback cancellation, reverse snapshot reads and retries.
  Mermaid history is tested with both policies, both envelopes and three input
  methods, including rejection of history inherited across archives.
- All 28 exportable cases are checked against the six main and seven checkpoint
  schemas, ZSTD metadata, row counts, movement batches and manifest counters.
  Enabling checkpoints preserves main file bytes except for the combined partials
  table when a saved fragment is pending. Serial and parallel checkpoint outputs
  must match byte for byte, with only manifest elapsed time excluded.
- With `--python`, `tests/interop.py` runs round extraction, match reports and
  Valplay for all 28 exports, including expected refusals. It checks typed roles,
  round clocks, receipts, source hashes and selected domain views. A single
  velocity edit in a separate copy must change exactly one projected cell.
- Additional probes cover validation exit 2, redacted diagnostic failure cells,
  rollback on checkpoint failure, malformed event clocks, gzip CRC, length and
  trailing members. An altered coordinate in an otherwise valid scale replay
  must fail the independent motion calculation.

## Enable gameplay and viewer routes

At the base revision these routes are pending. Enable each independently after
building a CLI with the corresponding command. The flags apply to both `check`
and `benchmark`. A requested route must run successfully on every positive case.

```bash
cargo +1.86.0 build --locked -p vrfkit --bin vrfkit
VRF_SYNTH_GAMEPLAY=1 VRF_SYNTH_VRFVIEW=1 \
  cargo +1.86.0 test --manifest-path "$manifest" --locked
"$driver" check --cli "$VRFKIT_EXE" --python "$PYTHON" --gameplay --vrfview
```

`VRF_SYNTH_GAMEPLAY=1` adds gameplay JSON. `VRF_SYNTH_VRFVIEW=1` adds viewer
JSON at 0 Hz and 12 Hz and gzip at 12 Hz. Both switches yield 310 invocations.
`src/consumer/mod.rs` selects the commands and expected refusals.
`src/consumer/projections.rs` checks roster, attribution, verdict, redaction,
sampling and track coverage. The gzip member must reproduce the plain JSON.

## Benchmark interpretation

```bash
"$driver" benchmark --cli "$VRFKIT_EXE" --candidate "$VRFKIT_EXE" \
  --blocks 1 --warmups 1 --repeats 2 --candidate-first --out "$scratch/aa.json"
```

Use the same executable twice for an A/A check. For comparisons supply a
separately built candidate with equivalent build settings. Each block supplies
1,000 ticks at 32 Hz, 10,000 movement rows, 17,500 main RPCs, 100 damage calls,
ten life changes, four data chunks and a checkpoint with ten saved poses.
The driver accepts 1 to 20 blocks, 0 to 10 warmups and 1 to 50 measured repeats.
It regenerates the stream, checks every pose and serial, and verifies the
workload before measuring. Pair order alternates and warmups are excluded.

Wall time covers process launch through exit and output collection, including
the timer wrapper where available. Output verification runs after timing.
On Linux with GNU `/usr/bin/time`, peak RSS comes from the child in KiB and
is reported in bytes. Elsewhere the field is null. MB/s uses decimal input bytes.
Movement and RPC rates use the total input workload for every command, including
metadata-only inspection. A passing verdict describes correctness on synthetic
inputs. Compare raw samples on an isolated host for performance conclusions.

# Synthetic replay conformance

This crate writes complete unencrypted replay containers from invented records. No generator command accepts a source file, seed, account, asset directory or clock. Schema names and checksums identify public decoder routes. Every position, identity, event and observation belongs to an authored recipe.

## Running the suite

Use Rust 1.86.0 with rustfmt and Clippy, and a Python interpreter with the repository's `requirements.txt` installed. Python and Arrow checks are mandatory. The commands below run from the repository root.

```bash
set -eu
umask 077
scratch="$(mktemp -d)"
export TMPDIR="$scratch" CARGO_TARGET_DIR="$scratch/target"
export PYTHON="$(command -v python3)" PYTHONDONTWRITEBYTECODE=1
export OPENBLAS_NUM_THREADS=1 OMP_NUM_THREADS=1
export CARGO_BUILD_JOBS=4 RUST_TEST_THREADS=4
suite=crates/vrf-synth-suite
manifest="$suite/Cargo.toml"
cargo +1.86.0 fmt --manifest-path "$manifest" --check
cargo +1.86.0 clippy --locked --manifest-path "$manifest" --all-targets -- -D warnings
cargo +1.86.0 test --locked --manifest-path "$manifest"
```

The standalone manifest uses its own workspace and lockfile. A parent workspace that matches `crates/*` must exclude `crates/vrf-synth-suite` for root-level Cargo commands. The repository documentation guard also needs a `vrf-synth-suite` row in the layer table of `docs/USAGE.md`, even when the crate is excluded. The actual testkit is in `dev/vrf-testkit`. The `synth-consumer` target compiles the shipping dispatcher at `../vrfkit/src/main.rs` against the same local library.

To inspect the generated set locally, run these commands in the same shell. Destinations must be new directories.

```bash
cargo +1.86.0 build --locked --manifest-path "$manifest" --release --bins
bin="$CARGO_TARGET_DIR/release"
"$bin/vrf-synth" identity
"$bin/vrf-synth" generate all "$scratch/fixtures"
"$bin/vrf-synth" generate s1 "$scratch/motion"
"$bin/synth-consumer" vrfview "$scratch/motion/s1.vrf" --sample-hz 12 --gzip > "$scratch/s1.json.gz"
```

## What the fixtures establish

The checked-in JSON facts list 19 primary recipes and 12 controls. Tests generate the entire inventory twice in separate processes and also repeat the encoder in memory. Every small fixture must be distinct, byte-reproducible and shorter than 50,000 bytes.

| Family | Recipes | Key probes |
| --- | --- | --- |
| S1 | `s1`, `no-reviver` | Exact 480/481 ms follow-ups, invalid first observations, replacement, close, correction order, 500 cm vertical jump, 1,000/1,001 ms gaps, two deaths and revival at one clock, last tick, valid target without a known caster |
| S2 | `s2`, `duel`, `lag`, `reuse` | Opposed and friendly falls, a verified scout owner, delayed post-death attack, competing type 3/4 assist evidence, forward 0-50 ms ledger and symmetric 100 ms visual attachment, shared lethal observation and self-contact |
| S3 | `s3`, `reopen`, `section-invalid` | Direct and proxy custody, competing writes at 44,100 ms, expiry and a new plant, half-defuse, zero versus missing section, invalid section, timeout and reverse lookup |
| S4 | `s4`, `rival-armor` | Pre-bind zero, unobserved ammo, reload, handoff, replacement, Plasma life and pool, contradictory attached sections, reward words, held/acquired ultimate points, side switch and paired grant |
| S5 | `s5`, `rays`, `sparse-ray` | Equal-time casts and cleared array, fourth blind and same-source refresh, empty/populated patches, wall and screen transforms, smoke and zone, predictions, projectile movement and collision cues, sparse shot vectors |
| S6 | `s6`, `schema-loss`, `partial` | Three independent declaration scopes, saved balances and poses, reverse checkpoint reads, schema loss or an unfinished fragment in the middle checkpoint |
| S7 | `s7`, `swift-cn`, `overtime`, `short-handed`, `award`, `switch-tie`, `clip`, `conflict`, `future` | Regional Swiftplay routes, four-round half, forty starts plus a final reset, 5v4 with a spare state, started and unstarted awards, exact switch tie, original round seven, conflicting result and metadata-only build |
| S8 | `s8`, `bad-gzip`, `truncated`, `packet-cut`, `bad-phase` | Redaction, repeated result, bad magic and truncated container, malformed packet, declaration drift, gzip CRC/length/trailing members and clean retry |

### Independent expectations

* `tests/expectations.json` holds authored inventories, facts and required command refusals. `tests/oracles.py` computes round clocks and the common gameplay and viewer projections without loading a producer. A check must also reject its one-fact mutation. No snapshot-recording mode exists.
* `tests/replay.rs` drives `ReplayReader`, `MatchBuilder`, `CheckpointReader`, typed histories and both memory and path viewer APIs. `tests/conformance.py` exercises the actual CLI. The six main Parquet tables must be byte-identical with checkpoint decoding enabled and disabled. The checkpoint export is the input to Python because several extractors require saved tables even on an empty checkpoint stream.
* `tests/transport.py` pins column order, types and nullability for all 13 Parquet tables. It independently reconstructs raw movement rows, checks receipt hashes against the files before and after each report and verifies every player-round membership and role. The JSON readers reject duplicate fields, nonfinite numbers and malformed UTF-8.
* All 28 exportable cases run `match_report.py`, `extract_rounds.py` and `to_valplay_bundle.py`. `tests/evidence.py` adds domain extractors and counterexamples that alter exactly one owner or one typed velocity in a separate export. A refused call, rejected report or absent file must match the expected route. `duel` supplies complete pairs for the strict damage exporter. The intentionally ambiguous S2 feed must fail it.
* Native motion packets have packet IDs. The Valplay movement rows at 6,500 ms omit that ordering evidence. S1 tests both forms and an empty frame. A packetless event at 44,100 ms has ambiguous custody while the ordered interval track has a new holder. Browser rendering, browser caches and external packers live outside this repository.
* Route support is pinned to this implementation. Both 13.11 Swiftplay profiles admit the reset. Global admits the resurrection and China reports an unknown revival. The sparse firing call is refused by the strict native route. Valplay retains its declared two projectiles and one observed vector. These differences are asserted separately.

### Privacy

Use `--redact-identifiers` for inspection, validation and diagnostics. The S5 and S8 gates pass the marked input path directly to `validate` and `diag`, check stdout and stderr independently, then scan decoded JSON strings. Schema v4 must retain the aggregates and report `[redacted]` in `file`, `branch` and each `group_path`. Full exports contain the invented identifiers needed for joins. Keep exports, logs and replays ephemeral.

Unflagged reports still echo the supplied filename. The suite uses a byte-identical relative `input.vrf` inside the private temporary directory and checks for additional disclosures. For comparisons with a binary that predates both flags, pass `--legacy-aliases` before the generator and consumer paths to `tests/conformance.py`. The normal test gate always requires direct redaction.

The separate private probe below deliberately omits the flags and prints only a count. It exits nonzero on any raw disclosure. Three echoes are expected for the legacy output contract.

```bash
"$PYTHON" -B "$suite/tests/conformance.py" --audit-raw-paths "$bin/vrf-synth" "$bin/synth-consumer"
```

## Performance runs

```bash
"$PYTHON" -B "$suite/benchmark.py" --bin-dir "$bin" --blocks 1 --out "$scratch/smoke.json"
"$PYTHON" -B "$suite/benchmark.py" --bin-dir "$bin" --blocks 20 --out "$scratch/full.json"
```

Each block contributes 1,000 ticks at 32 Hz, 10,000 moves, 17,500 total main RPCs including movement, 100 damage calls, ten life calls, one round and one checkpoint. Use any integer from 1 through 20. For a standalone input, run `"$bin/vrf-synth" scale 20 "$scratch/scale"`. Its preflight rereads the complete stream, including serial payloads and saved poses.

| Blocks | Main motion | Main RPCs | Checkpoints | Native poses at 12 Hz |
| ---: | ---: | ---: | ---: | ---: |
| 1 | 10,000 | 17,500 | 1 | 3,790 |
| 5 | 50,000 | 87,500 | 5 | 18,950 |
| 10 | 100,000 | 175,000 | 10 | 37,900 |
| 20 | 200,000 | 350,000 | 20 | 75,810 |

The driver checks two independent generations, then runs plain JSON controls and a deliberate coordinate mutation before starting timed work. The clock is `1000 + (125*k + 2) // 4`. Sampling keeps the first observation per bin, endpoints and the neighbors of every authored phase change and switch. Every raw and sampled coordinate is compared with the integer triangle-wave recipe.

Each E0 (main export), EC (checkpoint export), ES (serial checkpoint export), G (gameplay), N0 and N12 (gzip viewer) run uses a fresh process with separate stdout and stderr. Times include CLI startup through exit. The driver verifies output and computes hashes after timing. Input MB/s uses decimal units and memory uses bytes and MiB. Motion and RPC rates always represent input work. No allocator or browser measurement is implied.

For a paired comparison, add `--candidate /path/to/second/consumer --warmups 1 --repeats 7`. Passing the baseline executable itself with five repeats performs an A/A calibration. Each pair alternates order. For the confirmation batch, add `--candidate-first` and use a new output filename. Read `performance_status` and the per-metric assessments alongside the semantic `verdict`. The report validator recomputes throughput and paired statistics from the samples. A noisy repeat is inconclusive. An alarm requires a second qualified run before attributing a regression. Shared CI should gate on correct work and positive resource measurements. Keep only the aggregate JSON.

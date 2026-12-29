# AGENTS.md — vrfkit Architecture, Ownership & Engineering Contract

This file is the canonical working agreement for every human contributor and AI agent working on `vrfkit`.

## 1. Mission & Non-Negotiable Invariants

- **Repository scope**: `vrfkit` is a safe, multi-language VALORANT `.vrf` replay decoding engine, CLI, bindings (`vrfkit-wasm`, `vrfkit-py`, `vrfkit-ffi`), and analytics/bridge toolkit (`vrfkit_tools`).
- **Frozen behavioral reference**: Git revision `ab13d81f2eb8d73e542f001df1d1f033994b4f1c` (read-only via `git show ab13d81f:<path>`). All 7 CLI workloads (`inspect`, `validate`, `diag`, `gameplay`, `vrfview --sample-hz 0`, `vrfview --sample-hz 12 --gzip`, `export --checkpoints`) MUST match the Golden Baseline 1,126/1,126 with zero mismatches and equal-or-better isolated wall time and peak RSS.
- **Immutable anchors**: NEVER edit `LICENSE`, `vendor/oozextract/**`, or the 21 empirical TSV tables under `crates/vrf-data/data/**`. Never activate `crates/vrf-data/data/reflection/tests/dormant.tsv`.
- **Unsafe policy**: `#![forbid(unsafe_code)]` is mandatory in EVERY workspace crate, binary, example, test target, `vrfkit-wasm`, `vrfkit-py`, `vrf-synth-suite`, and `vrf-resilience-tests`. The **sole** exception is standalone `crates/vrfkit-ffi/src/lib.rs` (8 C ABI exports, `#![deny(unsafe_op_in_unsafe_fn)]`, `#![deny(clippy::undocumented_unsafe_blocks)]`, safe submodules `#![forbid(unsafe_code)]`, zero CXX/CMake).
- **ASCII & LF hygiene**: All authored Rust source files must be pure ASCII (escape non-ASCII string literals). New text files use LF (`\n`).
- **Strict privacy**: NEVER commit, print into tracked files/docs/tests, or leak private replay paths, filenames, match UUIDs, PUUIDs, Riot IDs, player names, or Golden Baseline files. Keep `/home/yakihyuk0728/vrf-archive/replays` strictly read-only.
- **No shortcuts**: No bulk copy-paste of legacy files, no fallback to old binaries, no fixture-specific branches, no silent feature drops, no fabricated metrics.

## 2. Repository Map & Layer DAG

```text
crates/
  vrf-base/       (L0) checked bit spans, cursor, text, vectors, units, limits, Fault, ReadError
  vrf-data/       (L0) build IDs, masks, build.rs TSV compiler, static catalog & validated keys
  vrf-container/  (L0) preamble, archive, events, chunk extents, Oodle inflate + PR #28 validation
  vrf-records/    (L0) schema registry, generations, paths, PacketSchema, snapshot decls, row types
  vrf-net/        (L1) transform, frame, bunch, channel admission, fragments, blocks, BlockSink
  vrf-decode/     (L1) scalars, typed arrays, overlay, movement, effects, RPC, reflection, Capture, export_contract example
  vrf-engine/     (L2) sources, single walker, ReplayVisitor, RecordSink, snapshots, CheckpointReader, verdict
  vrf-game/       (L2) identities, roster, rounds, spike, combat, review, items, economy, scores, doors (PR #27), abilities/, GameplayEventSink
  vrf-view/       (L2) projection, motion, sampling, timeline, Bundle JSON/gzip, browser streaming
  vrf-export/     (L2) Arrow schema, bounded Parquet ZSTD writers, checkpoint orchestration, manifest
  vrfkit/         (L3) public Rust facade, native transactional publish, reports, CLI & binary
  vrfkit-wasm/    (L3 member) @vrfkit/browser ABI 1 dedicated-worker WASM package
  vrfkit-ffi/     (standalone excluded) C ABI 1 (cdylib/staticlib, 8 symbols, include/vrfkit.h)
  vrfkit-py/      (standalone excluded) PyO3 0.29.3 abi3-py311 native SDK (vrfkit._native)
  vrf-synth-suite/      (standalone excluded) deterministic synthetic conformance & benchmark driver
  vrf-resilience-tests/ (standalone excluded) bounded malformed-input resilience test suite
dev/
  vrf-testkit/                 dependency-free synthetic fixture builder (dev-only)
  extract_component_classes/   component-class extractor utility
  ci/                          pinned Python constraints & CI inputs
  licenses/                    attribution review ledger & license texts
vrfkit_tools/                  single clean Python >=3.11 package (stdlib core; lazy pyarrow/numpy)
tools/                         EXACTLY 24 generated vrfview bridge adapters (no __init__.py)
tests/{stdlib,parquet,bridge,support}/
docs/{USAGE,RUST_API,REVIEW_V1,PATCH_ONBOARDING,AI_GUIDE}.md
```

## 3. Public API Selection Guide (3 Layers)

1. **Read a match**: `vrfkit::gameplay::read_path(path)` (Rust) / `vrfkit.gameplay(path)` (Python SDK) / `vrfkit gameplay --json -- match.vrf` (CLI) / `vrfkit_gameplay_path` (C ABI).
2. **Subscribe to gameplay events**: `vrfkit::gameplay::stream_path(path, &mut sink)` (Rust `GameplayEventSink`) / `vrfkit.stream_gameplay(path, callback)` (Python SDK).
3. **Inspect lossless evidence / 2D bundles / Parquet**: `vrfkit::vrfview::read_path(path, opts)` / `vrfkit::export` / `vrfkit::ReplayReader` / `python -m vrfkit_tools`.
4. **Browser worker conversion**: `@vrfkit/browser` `convert_vrf_to_vrfview_json(fileBytes, readAt, progress, redact?)` (ABI 1).
5. **Opt-in world doors (upstream PR #27)**: `vrfkit::gameplay::doors` (13.11 Bind/Breeze/Fracture proximity doors + Ascent A Heaven window; never enabled on default CLI routes).

## 4. Parallel Lane Ownership Rules

- **Coordinator exclusively edits**: root `Cargo.toml`, `Cargo.lock`, `rust-toolchain.toml`, `rustfmt.toml`, `.cargo/config.toml`, `.gitignore`, `.gitattributes`, `pyproject.toml`, `AGENTS.md`, and commits/merges/PRs.
- Workers NEVER modify root manifests, root `Cargo.lock`, or files outside their assigned exclusive paths.
- Every worker uses an isolated `CARGO_TARGET_DIR` under `target/<lane>` so parallel builds never contend on Cargo locks.
- Format only owned crates (`cargo +1.86.0 fmt -p <crate>`); never run workspace-wide auto-fixes from a lane.
- Consolidated integration tests live under `tests/contract.rs` per crate (with nested submodules) to amortize release LTO link cost in CI.
- **Autonomy clause for persistent workers**: Resolve all routine design, test, and bug-fix decisions within your owned scope using `TARGET_ARCHITECTURE.md` and `git show ab13d81f:<path>` as specification. Escalate via `ask` ONLY on genuine cross-lane contract mismatches or blockers after 3 distinct repair attempts.

## 5. Standard Verification Commands

```bash
# Workspace Rust (MSRV 1.86.0)
cargo +1.86.0 fmt --all --check
cargo +1.86.0 clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo +1.86.0 test --workspace --all-features --locked
cargo +1.86.0 test -p vrfkit --no-default-features --locked
cargo +1.86.0 test -p vrf-container --no-default-features --locked

# Portable wasm32 lanes
cargo +1.86.0 check --locked -p vrfkit --lib --no-default-features --target wasm32-unknown-unknown
cargo +1.86.0 check --locked -p vrfkit --lib --no-default-features --features vrfview-browser --target wasm32-unknown-unknown
cargo +1.86.0 build --locked -p vrfkit-wasm --release --target wasm32-unknown-unknown

# Python stdlib (no site-packages) & parquet suites
python3 -B -S -W error -m unittest discover -s tests/stdlib
.venv/bin/python -B -W error -m unittest discover -s tests/parquet

# Contract & shim drift checks
python3 -B -m vrfkit_tools audit shims --check
```

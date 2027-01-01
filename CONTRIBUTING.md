# Contributing to vrfkit

Start with [AGENTS.md](AGENTS.md) for ownership, immutable inputs and the
verification contract. Pick a public behavior and a minimal synthetic case
that distinguishes it from a plausible mistake. Preserve file order,
units, missing values and errors. Use the [API guide](docs/RUST_API.md)
and [patch guide](docs/PATCH_ONBOARDING.md) when a change spans layers.

## Workspace graph

The root Cargo workspace has **14 members**. Eleven production crates
form the decoder and CLI. The browser binding and two development tools
complete the workspace. The table lists the direct production dependencies
within this checkout, excluding test helpers.

| Layer | Crate | Responsibility | Direct internal dependencies |
| --- | --- | --- | --- |
| L0 | `vrf-base` | Bit spans, checked cursors, text, limits, faults and units | None |
| L0 | `vrf-data` | Build IDs, masks and compiled empirical catalog | None |
| L0 | `vrf-container` | Archive and chunk framing, events, bounded decompression | base, optional vendored oozextract |
| L0 | `vrf-records` | Schema generations, lookup, row and checkpoint declarations | base |
| L1 | `vrf-net` | Frames, bunches, channel admission, fragments and blocks | base, data, records |
| L1 | `vrf-decode` | Scalars, arrays, movement, reflection, RPCs and capture | base, data, records |
| L2 | `vrf-engine` | Sources, single traversal, visitor, index and verdict | L0 and L1 |
| L2 | `vrf-game` | Identities, rounds, combat, economy, abilities and events | base, data, records, decode, engine |
| L2 | `vrf-view` | Viewer projection, movement sampling, JSON, gzip and browser | base, data, records, decode, engine, game |
| L2 | `vrf-export` | Arrow schemas, bounded Parquet writers and manifest | base, container, records, net, engine |
| L3 | `vrfkit` | Public facade, native transactions, reporting and binary | All L0 through L2 crates, with view and export optional |

The remaining members are `crates/vrfkit-wasm`, `dev/vrf-testkit` and
`dev/extract_component_classes` (package `extract-component-classes`).
Bindings consume the facade. The
dependency-free testkit stays in development dependencies.
The **five standalone packages** each own a workspace and lock.

| Path under `crates/` | Purpose |
| --- | --- |
| `vrfkit-ffi` | C ABI 1, static and dynamic libraries |
| `vrfkit-py` | PyO3 native ABI3 wheel, module `vrfkit._native` |
| `vrfkit-node` | Node-API 8 addon for `@vrfkit/node` |
| `vrf-synth-suite` | Synthetic conformance and benchmark driver |
| `vrf-resilience-tests` | Resource-bounded malformed-input tests |

The immutable vendored codec is a separate excluded path dependency.
Use `vrfkit_tools` for the Python 3.11+ analytics and bridge implementation.
Keep package initializers inert, heavy dependencies lazy, CLI parsing in
command adapters and local provenance out of public models. The
[24 generated files](docs/REVIEW_V1.md#bridge-adapters) under `tools/`
remain compatibility entry points.

## Engineering rules

- Do not edit `LICENSE`, `vendor/oozextract/` or the 21 tracked empirical
  TSV files. Never admit `reflection/tests/dormant.tsv` into the runtime.
  Retain the original build order, scope and route precedence.
- Require `#![forbid(unsafe_code)]` in every authored Rust crate root,
  binary, build script, example and test target, including Wasm, PyO3, Node and
  both standalone test suites. Workspace members inherit workspace lints.
- Only `crates/vrfkit-ffi/src/lib.rs` may contain unsafe code. It must deny
  `unsafe_op_in_unsafe_fn` and `clippy::undocumented_unsafe_blocks`. Limit
  the boundary to the 12 ABI exports, documented pointer preconditions,
  output slots and allocation transfer. Safe submodules forbid unsafe.
  Review every block and check real C11 and C++17 callers. No CXX or CMake
  implementation layer.
- Use pure ASCII for authored Rust sources, escaping localized literals.
  Write new text with LF. Keep third-party notices verbatim.
- Keep private replay paths, filenames, identities, raw tables, artifacts,
  acceptance data and diagnostics out of the repository and shared logs.
  Use synthetic tests. Keep public verification inputs digest-pinned and
  temporary. Never change a recording in place.
- Coordinate root manifests, lockfiles, shared interfaces and commits.
  Use a dedicated `CARGO_TARGET_DIR` under `target/` for each parallel lane.
  Format only the owned crate, for example `cargo +1.86.0 fmt -p vrf-game`.
  Consolidate integration cases under the crate's `tests/contract.rs` with
  nested modules to reduce repeated release links.
- Preserve the original evidence behavior. Do not bulk-port legacy files,
  branch on fixtures, delegate to a previous executable, conceal an error
  or invent performance results.

## Verification

Run relevant checks while developing and the full matrix on the integrated
candidate. Use the root checkout with Rust 1.86.0 and committed locks.
`--check` is read-only.

```sh
cargo +1.86.0 fmt --all --check
cargo +1.86.0 clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo +1.86.0 test --workspace --all-features --locked
cargo +1.86.0 test -p vrfkit --no-default-features --locked
cargo +1.86.0 test -p vrf-container --no-default-features --locked
cargo +1.86.0 test -p vrfkit --locked
cargo +1.86.0 test --workspace --examples --locked
cargo +1.86.0 test --workspace --doc --all-features --locked
RUSTDOCFLAGS="-D warnings" cargo +1.86.0 doc --workspace --no-deps --locked
RUSTDOCFLAGS="-D warnings" cargo +1.86.0 doc --workspace --all-features --no-deps --locked
```

Keep feature probes in separate Cargo invocations to prevent feature
unification from hiding a missing edge.

```sh
rustup target add --toolchain 1.86.0 wasm32-unknown-unknown
cargo +1.86.0 check --locked -p vrfkit --lib --no-default-features --target wasm32-unknown-unknown
cargo +1.86.0 check --locked -p vrfkit --lib --no-default-features --features vrfview-browser --target wasm32-unknown-unknown
python3 -B -S dev/ci/build.py browser
cargo +1.86.0 build --locked -p vrfkit-wasm --release --target wasm32-unknown-unknown
python3 -B -S dev/ci/build.py contract
```

For each standalone package use `--manifest-path crates/NAME/Cargo.toml`
with its own formatting, locked tests and Clippy checks. Build the CLI
before synthetic tests, supply `VRFKIT_EXE` and respect the resilience
suite's resource limits. Run the wheel smoke outside the checkout.
Use the browser import, memory and callback checks on the **optimized**
module with `python3 -B -S crates/vrfkit-wasm/build.py --boundary-only`.
For tooling, ABI and packaging instructions see the [browser worker](docs/RUST_API.md#browser-worker),
[Python SDK](docs/RUST_API.md#python-sdk) and [C ABI](docs/RUST_API.md#c-abi).

Run the standard library suite without site-packages. For columnar
checks use a virtual environment and the matching constraints under
`dev/ci/`. The example uses Python 3.12 on a POSIX host. Run the
[pinned bridge integration](#bridge-installation) separately.

`docs check` works offline with Python alone. In a complete checkout,
`docs check --integrated` also type-checks Rust examples against the
locked facade with `vrfview` enabled, checks both C clients as C11 and
C++17 and parses shell and JavaScript examples. Run it on a POSIX host
with Cargo and rustc 1.86.0, `cc`, `c++`, Bash and Node.js on `PATH`.
The checker never runs a sample against a replay. Run the separate
public-fixture and binding smoke tests to verify behavior.

```sh
python3 -B -S -W error -m unittest discover -s tests/stdlib
python3.12 -m venv .venv
.venv/bin/python -m pip install --only-binary=":all:" -r dev/ci/python-3.12.txt
.venv/bin/python -m pip check
.venv/bin/python -B -W error -m unittest discover -s tests/parquet
python3 -B -S -W error -m vrfkit_tools docs check
python3 -B -S -W error -m vrfkit_tools docs check --integrated
python3 -B -S -W error -m vrfkit_tools notices check --trees
python3 -B -S -W error -m vrfkit_tools audit licenses
python3 -B -S -W error -m vrfkit_tools audit ascii
python3 -B -S -W error -m vrfkit_tools audit privacy
python3 -B -S -W error -m vrfkit_tools audit graph
python3 -B -S -m vrfkit_tools audit shims --check
```

Run [catalog regeneration](docs/PATCH_ONBOARDING.md#the-route-contract)
before [adapter regeneration](docs/REVIEW_V1.md#provenance-and-regeneration).
Review all changed dependency attributions in the
[license ledger](dev/licenses/README.md) before packaging. Verify notice
bytes inside the built artifacts. Report actual pass, failure and skip
counts with the toolchain and revision.

### Native binding checks

Use Node.js 24 and npm to reproduce the Ubuntu and Windows addon jobs.
The Rust tests run without a Node host. Build the release addon before
running the JavaScript suite so it loads the native library.

```sh
(
  set -e
  cd crates/vrfkit-node
  cargo +1.86.0 clippy --locked --all-targets -- -D warnings
  cargo +1.86.0 test --locked
  npm run build
  npm test
  npm pack
)
```

On Linux, use a C compiler, Go 1.20 or later and the .NET 8 SDK. Both
wrappers load the same ABI 1 shared library with the four byte readers.
From the checkout root, keep the Cargo target directory absolute.

```sh
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target/ffi}"
cargo +1.86.0 build --manifest-path crates/vrfkit-ffi/Cargo.toml --release --locked
export LD_LIBRARY_PATH="$CARGO_TARGET_DIR/release${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
export CGO_ENABLED=1
export CGO_LDFLAGS="-L$CARGO_TARGET_DIR/release"
(cd bindings/go && go test -count=1 ./...)
(cd bindings/csharp && dotnet test Vrfkit.Net.Tests -c Release)
```

See the [Go](https://github.com/yakisoba0728/vrfkit/blob/main/bindings/go/README.md)
and [.NET](https://github.com/yakisoba0728/vrfkit/blob/main/bindings/csharp/README.md)
guides for Windows library paths. In the Python SDK job, test the minimal
wheel first. The Linux job then installs the pinned conversion packages,
requires zero skipped tests and runs `mypy --strict` on
`crates/vrfkit-py/tests/typing_contract.py` outside the checkout.

### Bridge installation

Use a clean checkout and an active Python 3.12 virtual environment. The
adapters reject package shadows, including a sibling `vrfkit_tools.egg-info`
left by some in-place builds. The install helper builds a wheel from a
temporary source copy. The following commands use the same dependencies
and public consumer revision as CI. Installing the consumer requires Git
and network access.

```sh
python -m pip install --only-binary=":all:" -r dev/ci/python-3.12.txt -r dev/ci/bridge.txt
python -B -S dev/ci/bridge.py --install-tools
python -m pip install --no-build-isolation --no-deps "git+https://github.com/yakisoba0728/vrfview.git@e1359b63d851858e70c50cac4d01bf58a23dbc8b"
python -m pip check
python -I -B -W error dev/ci/bridge.py --suite tests/bridge
```

The suite loads both installed packages in isolated mode before making
the checkout's test fixtures importable. It compares the installed
`vrfkit_tools` files with the checkout, including package data. Reinstall
the wheel after editing the package. CI rejects empty or skipped suites.

For the three-document and export controls, see
[proving origin](docs/REVIEW_V1.md#proving-origin).

## CI and release evidence

The hosted workflow splits hygiene, docs, Rust matrices, feature checks,
Clippy, rustdoc, doctests, synthetic and resilience tests, bindings,
vendor, Python, bridge, public fixtures, Windows optimized tests and
Windows packaging. Ubuntu 24.04 and Windows 2025 run independent jobs.
A fresh Windows job verifies the producer digest and exercises the
packaged executable. The final gate requires the complete expected matrix
and successful jobs. A skipped or absent run cannot establish success.

Tag delivery reuses CI. Verify the tag, ancestry, prerelease policy and
source revision, then publish the exact checked archive through the
protected environment. Only publication needs write access.

For the rewrite, compare the final shipping executable with the frozen
`ab13d81f` behavior. The required gate is 1,126 matching cases out of
1,126 **for each** of inspect, validate, diag, gameplay, all-distinct
viewer JSON, 12 Hz gzip viewer and checkpoint export. Record zero
mismatches and equal-or-better isolated wall time and peak RSS before
claiming parity. Keep the private evidence outside Git. Any change to the
measured executable requires fresh evidence.

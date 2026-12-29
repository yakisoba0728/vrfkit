# Native Python integration contract

## Merge order and Cargo discovery

The parent uses `members = ["crates/*", ...]`. Cargo 1.86 reports multiple
workspace roots when a second `[workspace]` appears under that glob. The
integration owner must make the following change to the parent Cargo.toml
in the same integration change as this lane. The worker did not edit it.

```diff
-exclude = ["vendor/oozextract"]
+exclude = ["vendor/oozextract", "crates/vrfkit-py"]
```

Preserve other exclusions added by concurrent lanes. Keep the nested
`[workspace]`, resolver 3, its own lock and release profile. Do not add a
PyO3 dependency to the parent or regenerate the parent lock for this lane.
A scratch integration copy at the reviewed revision resolved 12 parent
members without PyO3 and one binding member with PyO3, both locked.

```sh
cargo +1.86.0 metadata --locked --format-version 1 > "$RUNNER_TEMP/core.json"
cargo +1.86.0 metadata --locked --manifest-path crates/vrfkit-py/Cargo.toml \
  --format-version 1 > "$RUNNER_TEMP/binding.json"
git diff --exit-code -- Cargo.lock crates/vrfkit-py/Cargo.lock
cargo +1.86.0 fmt --manifest-path crates/vrfkit-py/Cargo.toml --check
cargo +1.86.0 clippy --manifest-path crates/vrfkit-py/Cargo.toml --all-targets -- -D warnings
```

For Rust unwind and nested-error regression tests run
`cargo +1.86.0 test --locked --manifest-path crates/vrfkit-py/Cargo.toml`
with the interpreter development library available to the dynamic loader.
On Linux with a standalone Python build, set PYO3_PYTHON to the interpreter
and add its sysconfig LIBDIR to LD_LIBRARY_PATH for this test only.

The current native viewer requires the core export feature. If a concurrent
lane exposes `vrfview-gzip`, replace the binding dependency's `features =
["export"]` with `features = ["vrfview-gzip"]`, leave defaults disabled,
update only the nested lock and rerun the parity matrix. Compare shared
versions in the two metadata files by package name and source. The sibling
CLI owns a private gameplay formatter. Replace the binding's adapted
gameplay and JSON formatting code with the terminal-free public formatter
once available. Keep the exact byte and privacy checks. For inspection,
keep the positive field list even if the CLI grows more fields.

## Wheel CI

Trigger on changes to the binding, sibling Rust sources and manifests,
vendored codec, either lock, toolchain or build workflow. Use read-only
repository permissions. Check out the complete tree. Pin actions to reviewed
commits and images to reviewed digests. Install Rust 1.86.0 with rustfmt
and Clippy, standard GIL-enabled CPython 3.11 and Maturin 1.17.1. Use a
fresh private wheel directory outside the checkout. Each build produces
one binary wheel and no sdist. Keep tests, caches and reports out of wheels.

* Linux x86-64 uses a manylinux 2.28 build image with the complete repository
  mounted. Add `--compatibility manylinux_2_28` and run `auditwheel show`.
* Windows x64 uses native MSVC and `delvewheel show`. Verify python3.dll.
* Build separate macOS arm64 and x86-64 wheels using native hosts and
  MACOSX_DEPLOYMENT_TARGET=12.0. Inspect each with `delocate-listdeps`.
* Verify the deployment floors separately before advertising them. The
  local build demonstrates only its own Linux tag and architecture.

Set BUILD_PYTHON to the chosen interpreter and WHEEL_DIR to a new empty
directory. Example for a POSIX runner from the repository root follows.
On Windows use equivalent environment variables and quote path arguments
with spaces via Cargo's CARGO_ENCODED_RUSTFLAGS. Remap any extra checkout,
Cargo registry, Rust and build roots specific to the runner.

```sh
set -eu
export RUSTUP_TOOLCHAIN=1.86.0
export CARGO_BUILD_JOBS=4 RUST_TEST_THREADS=4
export OPENBLAS_NUM_THREADS=1 OMP_NUM_THREADS=1 PYTHONDONTWRITEBYTECODE=1
export CARGO_TARGET_DIR="$RUNNER_TEMP/binding-target"
export RUSTFLAGS="--remap-path-prefix=$HOME=. --remap-path-prefix=$PWD=vrfkit --remap-path-prefix=$RUNNER_TEMP=build"
"$BUILD_PYTHON" -m pip install --only-binary=:all: maturin==1.17.1
maturin build --release --locked --manifest-path crates/vrfkit-py/Cargo.toml \
  -i "$BUILD_PYTHON" --out "$WHEEL_DIR"
set -- "$WHEEL_DIR"/*.whl
test "$#" = 1
python -I crates/vrfkit-py/tests/audit_wheel.py "$1"
abi3audit --strict --report "$1"
```

Check the exact wheel after any repair. Inspect tags, dependencies, license
files and all decompressed members including the shared object for
build paths and private identifiers. Maturin's automatic Rust CycloneDX
document includes absolute path dependency URLs and a random serial UUID.
The binding disables that embedded document. Inventory dependencies from
the locked Cargo metadata, review the graph, and keep any release SBOM
separate after removing local URLs and serials. Review third-party notices before
public redistribution. Hash once and transfer that artifact to four
separate test jobs on its platform, using CPython 3.11, 3.12, 3.13 and 3.14.
Do not rebuild in the test jobs. Install in a fresh environment with only
the base interpreter and pip. Run from outside the source tree with TEST_DIR
pointing to the SDK tests. Use a separate tools environment for mypy.

```sh
python -m pip install --no-index --no-deps "$WHEEL_DIR"/*.whl
python -m pip check
python -I -m unittest discover -s "$TEST_DIR" -v
python -I -c 'import vrfkit as v; assert v.abi_info()["binding_api"] == 1'
mypy --strict --python-executable "$TEST_PYTHON" "$TEST_DIR/typing_contract.py"
```

Reject missing wheels, skipped tests, unreviewed shared libraries, source
imports and ABI violations. Run synthetic tests in public CI only. On a
private Linux runner set VRFKIT_CLI to the matched release binary and
VRFKIT_ARCHIVE to the replay root. Run `python -I crates/vrfkit-py/benchmarks/corpus.py`
from the repository root with the installed wheel. Retain only the aggregate
output. The extended command `python -B crates/vrfkit-py/benchmarks/verify_all.py`
checks every replay in a private environment with the repository trusted.
Never upload the private inputs, native stderr or decoded documents.

## Proposed vrfview-pack --native pyo3

Keep existing defaults and existing Python requirements. Import the optional
wheel only after the explicit native projection is requested. Require
`--vrf`, reject `--export`, private labels, `--no-redact`, an explicit CLI
override and effective trusted tools including environment defaults.
Validate output conflicts, reserved names and input aliases before work.
Accept integer rates 0–1000, selecting gzip by the final destination suffix.

```python
import vrfkit

info = vrfkit.abi_info()
if (
    info["binding_api"] != 1
    or info["vrfview_version"] != 1
    or not {"vrfview", "gzip"}.issubset(info["capabilities"])
):
    raise RuntimeError("incompatible native viewer")
result = vrfkit.to_vrfview_bytes(source, sample_hz=hz, gzip=use_gzip)
```

Check the installed distribution name vrfkit-py and version, extension
identity and Python support at preflight. Pin the tested alpha version for
internal use. A forced pyo3 request never runs a child. An optional auto
mode may choose a compatible native CLI only at preflight for an absent
or incompatible SDK. Do not retry import corruption, decoding, limit,
cancellation, validation or publication errors through a second backend.

Write complete bytes once to a same-parent private stage. Validate encoded
and decoded limits, one gzip member and trailer where applicable, UTF-8,
strict JSON, format vrfview, version 1, native projection, redacted true,
sampleHz, counts, finite data and required arrays. Preserve layer status.
Recheck output conflicts and atomically replace the destination after
close. Remove the stage on failure, preserve the previous output and
propagate KeyboardInterrupt. Return status 2 and fixed public diagnostics
for ordinary failures. Never log replay paths, raw errors or payloads.

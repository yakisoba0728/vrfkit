# Contributing to vrfkit

Thanks for your interest. vrfkit is a reverse-engineered parser for a format
that changes every game build, so it has a few unusual rules. Please read these
before opening a PR.

## Maintenance and response times

I am a student maintaining vrfkit in my spare time. Contributions and bug
reports are welcome, but replies and PR reviews may take some time while I
balance the project with my studies. There is no guaranteed response time.
Thank you for your patience and for helping improve the project.

## Build

```bash
cargo +1.86.0 build --release -p vrfkit --locked                       # inspect / validate / export
cargo +1.86.0 build --release -p vrfkit --no-default-features --locked # inspect / validate only
```

Edition 2024. `#![forbid(unsafe_code)]` is in every crate — do not add `unsafe`.

Python tooling under `tools/` needs Python 3.11 or newer (CI tests 3.11 through
3.14) and `pip install -r requirements.txt` (pyarrow, numpy) -- without it most
tools test modules fail to import.

**MSRV is 1.86, and the main Rust CI job pins exactly that.** A newer local
toolchain accepts syntax 1.86 rejects — `let` chains are the one that has already broken a build —
so a green `cargo test` on your machine is not evidence CI will pass. Install
the pinned toolchain once and run the sweep through it:

```bash
rustup toolchain install 1.86.0 --component clippy,rustfmt
cargo +1.86.0 clippy --workspace --all-targets --all-features --locked -- -D warnings
```

## Before you open a PR

Run the full sweep. Every one of these must exit 0. The commands are Bash; in
PowerShell set an environment variable with `$env:NAME = "value"` on its own
line before the command, and run `python` from a Python 3.11+ environment:

```bash
cargo +1.86.0 fmt --check
cargo +1.86.0 clippy --workspace --all-targets --all-features --locked -- -D warnings
cargo +1.86.0 test -p vrfkit --no-default-features --locked
cargo +1.86.0 test -p vrfkit --examples --locked
cargo +1.86.0 test -p oozextract --lib --locked
cargo +1.86.0 test -p vrf-container --no-default-features --locked
RUSTDOCFLAGS="-D warnings" cargo +1.86.0 doc --workspace --all-features --no-deps --locked
VRFKIT_INTEROP_DIR="<private-root>" cargo +1.86.0 test -p vrf-export --test roundtrip write_interop_files --locked -- --exact
VRFKIT_INTEROP_DIR="<private-root>" cargo +1.86.0 test -p vrfkit --lib --locked driver::tests::event_writer_interop -- --exact
python -W error crates/vrf-export/tests/python_interop.py "<private-root>/interop" --driver-events
python -W error tools/check_ascii.py --check
python -W error tools/apply_type_corrections.py --check
python -W error tools/extract_checksum_types.py --export tools/fixtures/checksum_export --check
python -W error tools/generate_scoped_types.py --check
python -W error tools/check_baseline_schemas.py
python -W error tools/check_docs.py   # runs cargo test --workspace and the tools suite (-b), and checks their counts
```

`check_docs.py` runs both test suites, fails on either and shows the last 4,000
characters of a failing run; rerun that suite alone
(`cargo +1.86.0 test --workspace --locked`, or
`python -W error -m unittest discover -b -s tools/tests -p "test_*.py"`) for the
full output. It also fails on a mis-decoded byte (Hangul or U+FFFD) in any
checked doc; `--check-mojibake` is accepted and does nothing extra.

**On Windows,** the full `check_docs.py` fails if the tools suite skips a test.
The tests use real links when permitted. If link creation is unavailable, they
simulate symlink detection or check replacement against an existing file.
Enable Developer Mode for native symlink coverage. `--fast` skips the suites.
Suite-size claims distinguish `(Windows)`, `(Linux)` and `(other Unix)`.
Two CLI tests exercise `/dev/full` on Linux. Permission, link and publication
tests also vary by platform. An unqualified count applies everywhere. Run the
full check on each target to verify its count.

`VRFKIT_INTEROP_DIR` is a private root: the Rust test writes its `interop`
child, which is passed exactly to Python. The script refuses to search the
system temp directory, because "newest" can be a stale fixture from another
checkout.

Also check every crate with no default features and with each feature alone.
The cases come from `cargo metadata`, so a new feature is covered without
editing a list; CI runs the same derivation and fails if it yields no case:

```bash
cargo +1.86.0 metadata --no-deps --format-version 1 --locked | python -c "
import json, subprocess, sys
cases = [(p['name'], f) for p in json.load(sys.stdin)['packages'] if p['features']
         for f in ['', *sorted(set(p['features']) - {'default'})]]
for crate, feature in cases:
    subprocess.run(['cargo', '+1.86.0', 'check', '-p', crate, '--no-default-features', '--locked',
                    *(['--features', feature] if feature else [])], check=True)
print(len(cases), 'cases'); sys.exit(not cases)"
```

If your change affects exported output, also run the regression guards in
[`docs/USAGE.md`](docs/USAGE.md#regression-guards----after-non-trivial-changes)
(`check_export_baseline.py`, `check_decode_errors_corpus.py`,
`validate_corpus.py`) against a replay, and update baselines with `--update`
only after explaining each changed line. Those need a corpus; see
[Environment](#environment).

### What CI runs

- **`rust`** (Windows, Rust 1.86): fmt, clippy, the derived feature matrix,
  strict rustdoc, the core-only `vrfkit` and `vrf-container` tests, the interop
  test, and `check_docs.py` in full (both suites with Python warnings as
  errors; a failed process, a missing or zero count, or a skipped Python test
  fails it). It then runs `check_corpus_baseline.py`, `verify_build_corpus.py`
  (validation, checkpoint export, reconciled counters, independent raw/typed
  comparisons, positive checkpoint decoding per build) and
  `validate_type_evidence.py --compare-typed` on the 12.10, 12.11 and 13.00
  fixtures, public test replays fetched from a pinned commit and SHA-256
  checked. Every identity in `tools/fixtures/public_fixture_type_evidence.json`
  must be observed and every independently decoded value must match; the report
  and logs are kept 14 days (failures included), replays and Parquet are never
  uploaded.
- **`linux-rust`** (Ubuntu 24.04, Rust 1.86): all-feature workspace tests,
  core-only CLI tests, `check_docs.py` in full (the Linux counts), and the
  same three pinned public fixtures, corpus baselines, main and checkpoint
  export audit and typed/raw evidence comparison. Aggregate reports are kept
  14 days; the `vrfkit-source` artifact keeps a tracked source snapshot, its
  commit ID and SHA-256 for 3 days, with replay and Parquet paths excluded.
- **`python-checks`** runs the ASCII, generator and baseline-schema checks,
  the tools suite and `check_docs.py --fast` on Windows and Ubuntu with
  Python 3.12 and 3.13. Ubuntu also tests Python 3.11 with PyArrow 15.0.2
  and NumPy 1.26.4. Windows also tests Python 3.14.
- **`rust-stable`** (Windows): all-feature workspace tests and core-only CLI tests.
- **`workflow-lint`**: checksum-pinned actionlint. Actions are pinned to commit
  IDs, permissions are read-only, superseded runs are cancelled and every job
  has a time limit.
- **`windows-package`** and **`windows-package-smoke`** run the [Windows release checks](#tagged-windows-releases).

`CI complete` succeeds only when every job above succeeds; a failure,
cancellation or skip cannot pass it. Only the 12.10, 12.11 and 13.00 corpus
baselines have a public fixture. Every other `build_*.json` names a private
corpus under `%LOCALAPPDATA%\vrfkit\baseline-corpora` and is still yours to
run (11.06 through 12.09, 13.01, 13.02, 13.04 through 13.06, 13.08 through
13.11, and `build_china_1311.json`). The checks live in the reusable `ci.yml`,
required on main, main-targeted PRs, manual runs and tagged release validation
(`release.yml` calls `ci.yml` for a `v*` tag).

### Replay evidence for parser changes

For changes to parsing, payload transforms, decoding, or exported output,
including support for a new game build, include actual replay validation results
in the PR; passing CI alone does not establish that real replays decode
correctly. Record:

- The tested game build/branch and replay count for each build.
- The code commit and exact commands used, including whether checkpoint
  decoding was exercised.
- Successful and failed replay counts, relevant transform/framing/decode
  failure counts, and oracle pass rates where available.
- A before/after comparison on the same replays, including a previously
  supported build when shared parser code changes, with differences explained.

State the scope (a few samples or the full available corpus). If no replay is
available you can still open a PR; say that replay validation was not run and
what input a maintainer needs. A skipped corpus check is not replay validation,
and you need not upload replay files: recorded commands and results can document
a local run.

## Tagged Windows releases

Pushing a tag such as `v0.9.0` runs the same `ci.yml` as the branch/PR checks
through `workflow_call`. The tag must be SemVer with a leading `v` (prerelease
and build suffixes allowed) and must equal the `[workspace.package] version` in
`Cargo.toml` after dropping the `v` and any `+build` metadata, so a prerelease
tag needs the same prerelease workspace version. `tools/package_release.py`
refuses a mismatch when creating and verifying the package, and
`python tools/package_release.py version` prints the version to tag. Untagged CI
runs package as `v<version>+ci.<commit-sha>`, so the check runs on every PR. The
release job runs only after all checks succeed for that exact tagged commit, and
only it receives `contents: write`. It refuses a commit that is not an ancestor
of `origin/main`, so after a squash merge tag the merged commit, not the branch's.

Version numbers follow the CLI, which is what a release ships. A release bumps
the patch version unless it breaks how `vrfkit` is invoked or what it writes;
such a break bumps the minor version. New manifest keys and summary lines do not
count as breaks. The workspace crates are not published to crates.io, consumers
should pin an exact source revision, and source API compatibility is not
promised across revisions, so document Rust API changes and migration steps even
when CLI arguments and output schemas are unchanged. Every crate carries the
workspace version. Define the registry package compatibility policy before the
first crates.io release.

The Windows package job is also required on every PR and manual CI run. It
builds and tests the optimized CLI for `x86_64-pc-windows-msvc` (and
`vrf-movement`, whose width assertion must hold without debug assertions),
creates a ZIP with `tools/package_release.py`, runs the extracted executable
and uploads the ZIP and its SHA-256 sidecar as `windows-release` for 14 days.
The packaging runner has no Rust cache and installs no Python packages.
It passes the ZIP digest separately through the reusable workflow's output.

A separate Windows runner verifies that digest before extracting a copy.
It installs the Python dependencies and audits the pinned public 12.10 replay
with the packaged binary, including checkpoints and independent typed/raw
comparisons. The replay report and logs use a separate artifact.

On tag pushes the publishing job verifies the original ZIP against the build
digest and checks its sidecar and embedded provenance. Immediately before
publishing it resolves the remote tag to a commit and compares it with
`GITHUB_SHA`. Configure required reviewers for the `release` environment
and protect release tags in repository settings. The job publishes the same
`vrfkit.exe`, `LICENSE`, `NOTICE.md` and `build-info.json` ZIP without rebuilding. Prerelease tags produce GitHub prereleases, release notes are generated
automatically, runs for one tag are serialized, and an existing release is not
overwritten. To validate a release commit before tagging, run the **CI**
workflow manually on its branch and inspect the `windows-release` and
`release-replay-verification` artifacts; merging a workflow makes no release.

## Environment

The corpus guards read their inputs from environment variables rather than
hardcoded paths, so nothing in the tree points at one person's disk. The
sweep above needs only `VRFKIT_INTEROP_DIR`, a private scratch root; the
corpus variables are needed only for the regression guards in
[docs/USAGE.md](docs/USAGE.md#regression-guards----after-non-trivial-changes).

| Variable | What it points at | Read by |
|---|---|---|
| `VRFKIT_CORPUS_DIR` | Directory of `.vrf` replays; a bare filename in a baseline resolves against it | `check_export_baseline.py`, `check_corpus_baseline.py`, `check_metrics_baseline.py`, `crates/vrf-container/tests/corpus.rs` |
| `VRFKIT_INTEROP_DIR` | Private scratch root: the `write_interop_files` test writes `<root>/interop`, which `python_interop.py` reads (it also takes that directory as its argument). Unset, the Rust test falls back to the target directory and the script refuses to guess | `crates/vrf-export/tests/roundtrip.rs`, `crates/vrf-export/tests/python_interop.py` |
| `VRFKIT_VALPLAY_DIR` | valplay checkout root | `check_metrics_baseline.py`, `validate_metrics_corpus.py` |
| `VRFKIT_JOBS` | Worker count for the corpus sweeps; default is cores - 2, capped at 16 | `validate_corpus.py`, `check_docs.py` |
| `VRFKIT_CARGO_TOOLCHAIN` | Toolchain selector for the suite `check_docs.py` runs; default `+1.86.0`, empty means the default toolchain | `check_docs.py` |
| `VRFKIT_REQUIRE_CORPUS` | Set (to a non-empty value for the Python tools) to turn "corpus absent, skipping" into a failure | `crates/vrf-container/tests/corpus.rs`, `check_export_baseline.py`, `check_corpus_baseline.py`, `bench_export.py` |

`compare_combat_report.py` and `compare_rpc_params.py` take `--reference` and
`--ours` (a machine-local C# export, produced as
[docs/USAGE.md](docs/USAGE.md#regression-guards----after-non-trivial-changes)
describes), and `compare_with_csharp.py` takes both directories as positional
arguments; none reads an environment variable. Nothing checks this table:
verify a row with `grep -rn "VRFKIT_" tools/*.py | grep environ`.

**`tests/corpus.rs` is a container-level smoke test, not a decode sweep.** It
parses each replay's preamble, walks every chunk, checks Event payloads against
the measured layouts and decompresses the first ReplayData chunk; it never
reaches a field, so a green `cargo test` with the corpus present says nothing
about decoding. The sweeps that do are `validate_corpus.py` (RepLayout framing),
`check_decode_errors_corpus.py` (the overlay) and `verify_build_corpus.py` (the
common main/checkpoint audit). CI runs the common audit and the corpus baselines
on the three public fixtures only; the full private corpus audit stays local.

```bash
export VRFKIT_CORPUS_DIR=/path/to/replays
python tools/check_decode_errors_corpus.py ./target/release/vrfkit "$VRFKIT_CORPUS_DIR"
```

**Without `VRFKIT_CORPUS_DIR` the guards skip and exit 0**, printing `SKIP:
replay not present`. That is deliberate (the corpus lives outside the repo), but
an unset variable reads as a pass at a glance: read the output and check it says
how many replays it walked.

`check_export_baseline.py` rejects an obsolete movement-counter baseline (a
tail/trailer key from before the [native component migration](docs/NATIVE_MOVEMENT_COMPONENTS.md#counter-and-source-api-migration))
before that missing-input skip, and `check_baseline_schemas.py` refuses one in
the tree. An obsolete baseline is replaced by a genuine export with `--update`,
never by converting its old numbers into the new counters.

## The load-bearing invariants (do not break)

These corrupt downstream consumers silently — no test fails when they break.

- **No skip path.** Every walkable field emits `raw_bits` even when its type is
  unknown or decoding fails. Typed `value_*` columns are an *additive* overlay;
  a decode failure leaves them null with the raw bits intact.
- **No silent success.** A block whose group cannot be resolved is never guessed:
  it is kept whole as one raw row and counted in `validate`'s
  `RPC unresolved/raw` line. `RPC payload lost` counts what was not kept.
- **Byte-identical output.** Exported Parquet is reproducible run to run. If you
  change row buffering, batch sizes, or iteration order, verify the output is
  byte-identical (the baselines pin this).
- **ASCII only** in Rust code and comments — the Windows cp949 console truncates
  output at the first non-ASCII byte in a format string.
- **No hardcoded names** in the parser. Display names live in the Python adapter
  (`tools/equippable_table.py`), never in a Rust crate.

## Generated files — never hand-edit

| File | Generator |
|---|---|
| `crates/vrf-decode/src/checksum_table.rs` | `tools/extract_checksum_types.py` against one or more fresh exports |
| `crates/vrf-decode/src/scoped_types.rs` | `tools/generate_scoped_types.py` from reviewed exact group/name/checksum evidence |
| `crates/vrf-transform/tests/data/native_vectors.rs` | `tools/capture_native_transforms.py` against pinned original executable readers |

The overlay table `crates/vrf-decode/src/table.rs` and
`tools/equippable_table.py` are not generated. A type change to the table goes
into `tools/apply_type_corrections.py` with its evidence; run it
(`python tools/apply_type_corrections.py`), rebuild, re-export, and only then
run `extract_checksum_types.py` against that **fresh** export: it learns from
what the table declares, so an earlier run leaves the new entries' siblings
raw. Each write remembers disputed checksums in the table header. Keep those
exclusions when narrowing the input set. The CI jobs on the three public
fixtures require `--check --min-overlap 373` and also run
`tools/check_checksum_types.py` against those same exports.
`generate_scoped_types.py` also owns
`tools/fixtures/scoped_type_evidence.json`'s layout: write mode rewrites the
fixture into it, and `--check` fails on any other layout.

## Type corrections are conservative

`tools/apply_type_corrections.py` pins a type only on complete wire evidence
-- one width on every row plus a value distribution a wrong type cannot
produce (e.g. `Money` = 800 at pistol-round start across all actors) -- or on
a checksum or sibling that fixes the type. Do not widen the `ADDITIONS` list
"by eye"; read the bar stated above it in the script first.

## Commit style

Conventional commits (`feat:`, `fix:`, `docs:`, `test:`, `perf:`, `refactor:`,
`chore:`), lowercase, present tense. Keep the subject short; put the "why" in
the body.

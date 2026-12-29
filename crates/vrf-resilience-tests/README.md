# Replay parser boundary tests

This Apache-2.0 test crate uses synthetic data only. It has its own workspace and
lockfile. When integrating into a parent workspace with a `crates/*` member glob,
add `crates/vrf-resilience-tests` to the parent's `workspace.exclude` list.
The fixture encoders live under `dev/vrf-testkit`.

Run from the repository root with Rust 1.86. Set `CARGO_TARGET_DIR` to a scratch
directory to keep the build separate.

```sh
export CARGO_BUILD_JOBS=2 RUST_TEST_THREADS=2
manifest=crates/vrf-resilience-tests/Cargo.toml
cargo +1.86.0 fmt --manifest-path "$manifest" --check
cargo +1.86.0 clippy --manifest-path "$manifest" --locked --all-targets -- -D warnings
cargo +1.86.0 test --manifest-path "$manifest" --locked
```

On x86-64 Linux, this optional runner limits the test executable and its children
to 512 MiB of virtual address space per process and 10 seconds of wall time for
the suite. It leaves compilation outside the limits.

```sh
CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER='timeout 10s prlimit --as=536870912 --' \
    cargo +1.86.0 test --manifest-path "$manifest" --locked
```

## Coverage and reproduction

Each sweep alternates between a short uncompressed frame and a two-frame replay
with a round, movement, and a verified synthetic player. Each edit starts from
the original buffer. Half the edits cover the file prefix and the transition
from replay info to the Header chunk, exercising all eight bits of each byte.
The other half sample both complete buffers. The bit and byte cases are
disjoint and use xorshift32 for reproducible sampling.

| Test | Seed | Distinct edits |
| --- | --- | ---: |
| `cli::seeded_single_bit_edits` | `0x52657039` | 1,024 one-bit flips |
| `cli::seeded_single_byte_edits` | `0x52657040` | 1,024 one-byte changes with at least two flipped bits |

Every case exercises the in-memory reader, match builder and viewer, plus the
`inspect`, `validate` and `gameplay` dispatchers on a temporary file. The suite
compares verdicts when both reads complete and checks that file and in-memory
gameplay agree on acceptance. A failure includes the seed, case, fixture index,
byte offset and XOR mask. Pass either test name to `cargo test` to replay it.

The privacy checks cover redacted inspect, validate and diag output, gameplay
JSON, viewer JSON and gzip, and the corresponding public CLI errors. The private
summary retains metadata. Unflagged validation prints the input path. Gzip
is an output format. The tests independently decode the viewer output, check
corruption and truncation, and verify that malformed gzip is refused as a replay.

The tests check specific input, output-buffer, schema and recursion bounds.
Process limits apply to the selected cases and do not establish a general
memory bound for every replay.

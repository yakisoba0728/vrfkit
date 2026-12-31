# Replay resilience checks

This standalone Rust 1.86 workspace exercises the public replay readers,
decoders, Parquet writers and native CLI dispatcher. All inputs come from
`dev/vrf-testkit` or small local wire builders. File tests use fresh directories
under Cargo's test scratch directory. No replay archive or CLI binary is needed.

## Run from the repository root

```sh
export CARGO_TARGET_DIR="$PWD/target/rw-wire-suites" CARGO_BUILD_JOBS=4
mkdir -p "$CARGO_TARGET_DIR/tmp"
export TMPDIR="$CARGO_TARGET_DIR/tmp"
export RUST_TEST_THREADS=2
manifest=crates/vrf-resilience-tests/Cargo.toml
cargo +1.86.0 fmt --manifest-path "$manifest" --check
cargo +1.86.0 clippy --manifest-path "$manifest" --all-targets --locked -- -D warnings
cargo +1.86.0 test --manifest-path "$manifest" --locked
```

The x86-64 Linux CI runner limits the single test binary to 512 MiB of virtual
address space and 10 seconds of wall time. Compilation runs outside those limits.
Run the same bounded check with GNU timeout and util-linux prlimit installed.

```sh
CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER='timeout --kill-after=2s 10s prlimit --as=536870912 --' \
    cargo +1.86.0 test --manifest-path "$manifest" --locked
```

A panic, a timeout or an allocation failure fails the run. These bounds apply
to this synthetic corpus. The package-specific optimization settings retain
debug assertions and checked arithmetic.

## Reproduce a case

Append a test filter such as `cli::single_byte_edits` or
`container::mermaid` to the test command. Each CLI sweep selects 64 positions
from each of two replays, a frame with no packets and a stream containing
an event, two packet frames and a checkpoint. Half of the positions cover
the file prefix or the ReplayInfo to Header transition. The rest span the
remaining bytes. Each position gets eight rotations of XOR mask `0x01` or
`0x0b`. This gives 1,024 one-bit and 1,024 three-bit edits. Every edit starts
from the original bytes.

The sweeps compare serial in-memory results with file-based `inspect`,
`validate` and `diag` using `--redact-identifiers`. Synthetic markers check
stdout, stderr and returned errors without printing file contents.

## Gameplay and viewer checks

The projection tests cut a playable replay at every byte. A complete prefix
can deliver provisional gameplay events even when a later chunk fails.
The tests check those callbacks, consumer cancellation, truncated event
payloads and non-finite clocks. They also check malformed field widths on
all four opt-in 13.11 door and window fixtures.

`projections::gameplay_parity` compares callback ordinals, clocks and payloads
with batch round and death histories, including repeated and unknown phases.
`projections::viewer_parity` checks every retained sample and compares compact
JSON from native serial, native read-ahead and two-pass browser projections.
It includes late corrections, page boundaries, signed zeros and a non-finite
move following a valid prefix.

Another 128 edits exercise `gameplay --json` and `vrfview` with late player
identity. Successful commands must agree with the in-memory readers. The
browser adapter must report the exact compact JSON size and bytes, and a
single gzip member must reproduce the redacted CLI JSON including LF.
Other tests cover failed reads on the second browser pass, oversized inputs,
schema budgets, short writes, gzip trailers, flush errors and retries.

Missing files, malformed data and bad options must keep private markers
out of both output streams and the displayed, debug and terminal errors.
Failed 0 Hz and 12 Hz reads must leave no partial JSON. A failed gzip
replacement must preserve the prior file and leave no staging files.

## Other coverage

Export writes an unredacted local status line containing the input path to
stderr before parsing, even without `--progress`, as in `ab13d81f`. Keep that
stream private. The tests allow only that initial path echo and check that
parse errors contain no path markers in `Display`, `Debug` or
`terminal_message()`. Separate cases exercise failed publication, checkpoint
tables, short writes, flush failures and the Arrow string offset limit.
The successful export comparison populates all 13 tables and checks exact
file bytes, one Arrow schema key per footer, and manifest equality after
removing only the measured elapsed time.

`engine::movement` sends every bit prefix of a two-array RPC through the
reader in Counts, Rows and RowsWithWire modes. It compares the published
movement counters with per-call decode reports. Separate tests stop at
checkpoint completions, reject encrypted bodies, and check fragment charges
through channel dormancy, destruction and reuse.

The Mermaid tests cover all two-byte headers with missing bodies, all
18-bit quantum length codes and all 64 fill selectors. Targeted cases compare
ReplayData and checkpoint results on slices, forward reads and seeks, including
short final blocks, outer padding, malformed later blocks and scratch reuse.
`StrictReset` rejects compression resumed after a stored or fill block without
a reset. `CheckedHistory` can reuse validated history in the same archive.

Other cases check bit-window boundaries, invalid string lengths and surrogate
pairs, cyclic GUID links, schema budgets, partial reassembly, non-finite poses
and clocks, nested arrays and text, callback order and checkpoint retries.

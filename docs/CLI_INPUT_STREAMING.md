# CLI file input

`vrfkit validate`, `export`, `inspect`, `gameplay` and `diag` read chunks from
read-only file handles. They share the file input source of
`ReplayReader::read_path` ([Reader file input](archive/READER_INPUT_STREAMING.md)),
along with the existing decode pass. They do not retain an owned copy of the
complete replay. `inspect` reads only the preamble and each chunk header and
seeks over every body. `diag` reads the Event and Checkpoint bodies it walks on
its one main cursor, one buffer at a time, with the ReplayData lookahead
described below; unlike `export --checkpoints` it has no third cursor, so its
snapshots are decoded in file order between the main chunks. The historical
measurements below were taken when `inspect` and `diag` still read the whole
file.

## Input and parallelism

The main cursor validates each chunk header against the file's original
length before reading or seeking over its body. It reads native Event bodies
and skips checkpoints, repeated Headers and unknown chunks. A second,
independent cursor reads and decompresses ReplayData bodies with the existing
one-chunk lookahead. Each body has one reader; the cursors duplicate only the
small container-header scan.

`vrf_container::read_replay_data` gives the codec a reader bounded by the
archive inside the chunk. It checks the prologue, both length declarations
and first block header before sizing the output. A separate count at the
codec boundary preserves unread bytes even when buffering has already
fetched them. The cursor then reads any remaining payload, including a
trailer, so an I/O error there still fails the walk. An uncompressed
ReplayData body goes straight into its output. `export --low-resource`
uses `read_replay_data_into` on the main thread without prefetch. It reuses
one buffer for Event bodies and ReplayData plaintext. A short Event exposes
only its declared bytes and leaves the rest of the buffer initialized for
the next compressed chunk. The buffer is released before the checkpoint pass.

For `export --checkpoints`, a third independent cursor reads only checkpoint
bodies. The checkpoint decode pass runs beside the main pass, or after it
under `--low-resource`. It starts a fresh parser state for each snapshot and
writes separate checkpoint tables.
It retains one reusable encoded checkpoint buffer, plus the current decoded
snapshot. Main data, checkpoint identity and output ordering are unchanged.

Moving the CLI to file input left native counters, Parquet schemas and
manifest semantics unchanged. The 12.05 Clay FocusProjectiles route and its
required counters, a separate 0.6.0 change, do change output; see
[the output migration](archive/PHASE_C_MIGRATION.md#export-and-counter-migration).
`source_size_bytes` is the input file's full 64-bit length, including
skipped payloads, even on a 32-bit host. `validate` still counts checkpoints as skipped and its verdict
covers the main ReplayData stream only. It stops at the field and RPC
boundaries after checking the enclosing grammar. `diag` also runs the value
decoders. [Gameplay](GAMEPLAY_API.md#read-a-match) enables wire values on
the file Reader to collect reward changes and retains selected match evidence
until the pass succeeds.
Reader checkpoint callbacks and
nonseekable input are separate, explicit library options; [the Reader contract](RUST_API.md) distinguishes
chunk-buffered paths from finite whole-input buffering with a required cap.

## Memory and errors

Input memory depends on the largest buffered metadata, native Event and
checkpoint payloads. The encoded ReplayData body no longer occupies a
chunk-sized input buffer. Decoded chunks, parser state and Parquet writer
buffers are additional costs. An individual large chunk can still
require substantial memory. Skipped payloads are checked against the file
extent before seeking, so sparse or malformed chunk lengths cannot bypass
container validation.

Keep the input unchanged until the command completes. Independent file
handles do not provide an immutable snapshot. A detected length change or
read failure aborts the command; same-length concurrent rewrites are not
guaranteed to be detected. Use a stable local copy when the source may change.

Before moving a previous export, the driver verifies that staging contains
the manifest, every requested table and no other entries. Each must be a
regular file. If this check fails, both directories stay in place. Cleanup
of incomplete staging and previous exports removes only recognized files.
An unrelated entry, a replaced directory or a failed listing causes the
driver to keep the directory for inspection. Keep output directories
unchanged during an export. These checks do not lock the filesystem.

A main-pass failure waits for the checkpoint worker and takes precedence.
A late container, checkpoint, writer or worker startup error triggers staging
cleanup and leaves a previous export in place. Startup errors name the worker.
On systems with thread limits, `export --low-resource` runs the writers
and both passes on the calling thread. Prefetch
cancellation is cooperative: a helper can finish its current decompression
or scan skipped headers before observing the closed receiver.

## Verification

The `cli_input` integration tests exercise the real binary with sparse
skipped payloads, malformed late headers, checkpoint decoding and output
rollback. They compare all 13 Parquet files from compact and padded inputs,
and check the manifest's actual source size and checkpoint count. Linux
tests include a sparse input larger than 4 GiB, and 64-bit Linux also
exercises failed thread creation and the serial fallback. Existing
Reader, checkpoint, publication and unread-byte tests remain applicable.

The comparison below used the file-input implementation and the preceding
Reader-only revision as baseline, with identical export options. For the current source, use an explicit
schema/output-compatible baseline;
unmodified historical binaries lack the new required counter keys.
Sparse skip tests establish the skipped-payload behavior; they do not
establish a memory bound for decoded chunks or a throughput improvement.

### Public input equivalence

The file-input implementation was measured at a tree equal to commit
`47978d8635a7b7b301928df9ca811a8ea79a141d` and compared with
`9c133fb423c521d7df25b6ef19cb546fa489de4e`. Fresh exports from both
executables covered the six public 12.05, 12.08, 12.09, 12.10, 12.11 and
13.00 inputs and their 76 checkpoints. All 78 Parquet tables were
byte-identical, and all nonvolatile manifest values and required summary
counters matched. `validate` output matched after removing only its elapsed
time line. Input hashes remained unchanged.

This tests input
path equivalence using the shared decoder; it is not a new independent
reinterpretation of gameplay or the wire format. Timings captured during
these functional runs are not used as performance evidence.

The implementation adds four CLI input regressions. Full debug builds and
cross-platform CI are separate checks.

### Build identity and bounded-input proof

An initial shared Cargo target reused the profiling worktree's old
instrumented CLI even after `cargo build` reported `Fresh`. Its binary hash
matched the profiling executable exactly. The initial focused tests, public
comparisons and resource runs were therefore rejected as evidence for this
implementation. An earlier
broad release-test build also had two concurrent fat-LTO compiler processes
killed by SIGKILL; neither attempt is claimed as a full test-suite pass.

All workspace packages were then cleaned from the current release target;
external dependency caches were retained. A one-job Rust 1.86 release build
freshly compiled every runtime workspace crate. The frozen CLI's SHA-256 is
`c64d63107f79f843a58ab5b1b2db8682553f072c7ece4269bfffe044c776e219`.
The 180 tracked runtime input files matched their recorded hashes after
the build. The public comparisons above were rerun with this executable.

A synthetic file with two 1 GiB sparse unknown chunks was then run under a
512 MiB address-space limit. The baseline `validate` executable failed with
an allocation error. The new `validate` counted both chunks and returned its
expected `NoContentBlocks` status; `export --checkpoints` succeeded and
published its empty tables. This is a
skipped-input memory proof, not a bound on decoded chunks or a claim of
real-replay throughput or peak-RSS improvement. Such measurements require
separate, correctly attributed repeated runs.

### `inspect` and `diag` file input

`inspect` and `diag` moved to the same input source after the measurements
above, so none of them describe it. Their evidence is separate:

- The `cli_input` tests run both commands on a replay with and without a
  declared 128 MiB sparse unknown chunk and require the same output except for
  the lines that describe the padding (`File size`, `Unknown`, `Header
  (extra)`; `file_size`, `unknown`), the file's real length, and the container
  errors for a truncated header, a negative size and a payload past the end.
  They also require `diag` to report a failing snapshot as `checkpoint
  <id>:` or `checkpoint #<index>:` with its container, frame or table error,
  the way `export --checkpoints` does.
- A release build of the parent commit (`4672df3`) and of this tree ran
  `inspect` and `diag` on all 54 replays of the private 13.11 and china-13.11
  corpora (`inspect`), six of them under `diag --json`, 11 truncated or
  extended copies of one replay under both commands, a missing path and a directory. Exit code,
  stdout, stderr and the JSON file were byte-identical in every case.
- Peak commit (`PeakPagefileUsage` of the child process, polled every 5 ms
  until exit; one run each, so not a timing or throughput claim) on a 15.5 MiB
  china-13.11 replay followed by a declared 1 GiB unknown chunk of zeros and an
  empty Header chunk: `inspect` 1042 MiB before and 1.1 MiB after, `diag` 1063
  MiB before and 27 MiB after.

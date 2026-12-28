# CLI file input

All six commands use read-only file handles and share the file source of
[`ReplayReader::read_path`](RUST_API.md#read-a-replay). They can read a
large file without retaining a complete copy. Individual chunks, parser
state and output buffers still need memory.

## Input and parallelism

Every cursor checks each chunk header against the file's initial length
before reading or seeking over the body. After the preamble, the commands
differ in how they use those cursors.

| Command | Main work | Checkpoints |
|---|---|---|
| `inspect` | One cursor counts chunk headers and seeks past the bodies | Counts headers only |
| `validate` | Checks ReplayData framing through field and RPC boundaries, ignoring Event contents | Counts and skips snapshots |
| `gameplay` | Reads native Events and main records, selects `TrackedRewards` and `RoundResults` and retains match evidence | Skips snapshots |
| `vrfview` | Collects main-stream roster, gameplay histories and movement before writing a redacted bundle | Skips snapshots |
| `diag` | Runs value decoders and counts Event chunks | Decodes snapshots in file order on the main cursor |
| `export` | Writes main records and native Events | Skips snapshots unless `--checkpoints` opens a separate cursor |

Except for `inspect` and `export --low-resource`, a helper uses a second
cursor to decompress ReplayData at most one chunk ahead. The main cursor
skips those bodies and receives the decoded chunks in file order. The
cursors repeat the header scan. Each body has one reader.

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

With `export --checkpoints` a dedicated cursor reads only checkpoint
bodies and reuses its encoded buffer. Each snapshot starts with fresh
parser state. By default this third cursor runs beside the main walk.
With `--low-resource` there is no prefetch cursor, and the checkpoint
walk follows the main walk on the same thread. Both modes write the
same seven additional tables. The export's `source_size_bytes` is the
full 64-bit file length, including skipped payloads.

For direct reads, see [`CheckpointReader`](RUST_API.md#direct-checkpoint-reads).
For a finite nonseekable stream, [`read_bounded`](RUST_API.md#read-a-replay)
buffers the input through EOF under a caller-supplied cap.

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

On a main-pass error, the exporter signals a concurrent checkpoint
worker to stop at its next chunk, joins it and returns the main error.
Prefetch cancellation is cooperative. The helper may finish its current
decompression or scan skipped headers before it sees the closed receiver.
For staging, cancellation and recovery, see
[interrupted exports](USAGE.md#if-an-export-is-interrupted).

## Verification

The `cli_input` integration tests exercise the real binary with sparse
skipped payloads, malformed late headers, checkpoint decoding and output
rollback. They compare all 13 Parquet files from compact and padded inputs,
and check the manifest's actual source size and checkpoint count. Linux
tests include a sparse input larger than 4 GiB, and 64-bit Linux also
exercises failed thread creation and the serial fallback. Existing
Reader, checkpoint, publication and unread-byte tests remain applicable.

For new measurements, use [separate target directories](RESOURCE_BENCHMARKS.md#run-a-paired-comparison)
and binaries with the same schema and counters. The following measurements
cover the named historical revisions. They establish skipped-input behavior
and output equivalence on the tested inputs.

### Public input equivalence

The file-input implementation was measured at a tree equal to commit
`47978d8635a7b7b301928df9ca811a8ea79a141d` and compared with
`9c133fb423c521d7df25b6ef19cb546fa489de4e`. Fresh exports from both
executables covered the six public 12.05, 12.08, 12.09, 12.10, 12.11 and
13.00 inputs and their 76 checkpoints. All 78 Parquet tables were
byte-identical, and all nonvolatile manifest values and required summary
counters matched. `validate` output matched after removing only its elapsed
time line. Input hashes remained unchanged.

A separate synthetic file contained two 1 GiB sparse unknown chunks.
With a 512 MiB address-space limit, the earlier `validate` failed to
allocate the file. The file-input build counted both chunks and returned
`NoContentBlocks`. Its `export --checkpoints` published empty tables.
The test bounds the cost of skipping these chunks only.

### `inspect` and `diag` file input

The `inspect` and `diag` comparison came later, when those two commands
moved to file input.

- The `cli_input` tests run both commands on a replay with and without a
  declared 128 MiB sparse unknown chunk and require the same output except for
  the lines that describe the padding (`File size`, `Unknown`, `Header
  (extra)`; `file_size`, `unknown`), the file's real length, and the container
  errors for a truncated header, a negative size and a payload past the end.
  They also require `diag` to report a failing snapshot as `checkpoint
  <id>:` or `checkpoint #<index>:` with its container, frame or table error,
  the way `export --checkpoints` does.
- Release builds before and after the change ran `inspect` on 54 global
  and China 13.11 replays and `diag --json` on six of those. Both commands
  also ran on 11 modified inputs, a missing path and a directory. Exit
  codes, stdout, stderr and any JSON files matched in every case.
- Peak commit (`PeakPagefileUsage` of the child process, polled every 5 ms
  until exit; one run each, so not a timing or throughput claim) on a 15.5 MiB
  china-13.11 replay followed by a declared 1 GiB unknown chunk of zeros and an
  empty Header chunk: `inspect` 1042 MiB before and 1.1 MiB after, `diag` 1063
  MiB before and 27 MiB after.

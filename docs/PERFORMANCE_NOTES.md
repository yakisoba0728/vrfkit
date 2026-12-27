# Performance notes

Use these measurements to understand a design choice or compare revisions
on the **same** workload. The default input below is the 13.01 reference
replay. Builds, overlays, writer queues and even the work done by `validate`
have changed. Historical field counts and timings apply to the revisions
named in each experiment. For current counts see the [export tables](USAGE.md#3-output).

[Run a paired comparison](RESOURCE_BENCHMARKS.md) for `export`.
The harness compares Parquet bytes, summary counters and the manifest
excluding `source_file` and `elapsed_ms`. Time `validate`, other CLI
commands and Python tools separately. The checks in CI do not repeat
these performance experiments.

## Bit reader (vrf-bitio)

### Cold-path builders stay free functions

Code: `BitReader::need` (its `Eof` error build) and `load_u64_padded`, the tail
path of `BitReader::load_u64`, in `crates/vrf-bitio/src/lib.rs`.

A `#[cold]` out-of-line `Eof` builder taking `&self` made the reader
address-taken, so the optimiser kept it in memory across every read: ~2% on the
reference replay. Passing the fields by value only got back to parity, and the
optimiser already sinks the inline build into the unlikely branch.
`load_u64_padded` takes the slice, not `&BitReader`, for the same reason (the
two forms measured within noise; it cannot provoke the problem).

### load_u64: avoiding a memcpy

Code: `BitReader::load_u64` in `crates/vrf-bitio/src/lib.rs`, which loads 64
bits from absolute byte `byte`, zero-padding past the end.

The fast path is a fixed-size chunk, so the compiler sees one unaligned 8-byte
load. A runtime-length copy into a stack buffer compiled to a `callq memcpy`
plus zeroing and spilling on every bit read, which dominated the reader's
cost. Only the final seven bytes of `data` need padding, so that case is out of
line.

### read_int_packed: peeling the overflow check

Code: `BitReader::read_int_packed` in `crates/vrf-bitio/src/lib.rs`.

The first four continuation bits determine the encoded length. A single
word holds all five possible bytes even at a seven-bit offset. The reader
checks that length against the logical window before using the payload.
If a byte is missing, the reader advances past the complete continuation
bytes and reports an eight-bit read at the first incomplete byte. This also
works when the backing buffer contains more data after the window.

Only the fifth chunk, at shift 28, can overrun a `u32`. A set continuation
bit there means the value failed to terminate. Otherwise the payload must
fit four bits. Without that check, `16u32 << 28` could silently produce a
zero property terminator.

The reader keeps its cursor and end as absolute offsets so reads index
the buffer directly. Public offsets and errors stay relative to the window.
RepLayout headers check for an eight-bit terminator, a 16-bit header or a
24-bit header before falling back to separate packed reads.

### copy_bits_to: the byte-aligned path

Code: `BitReader::copy_bits_to` in `crates/vrf-bitio/src/lib.rs`.

A byte-aligned `copy_from_slice` alone measured neutral in the original
interleaved best-of-seven runs. The current implementation separates
aligned copies to make the unaligned case simpler. With a positive bit
offset each complete 64-bit result spans exactly nine source bytes.
Two overlapping eight-byte little-endian loads cover the entire window.
The shifts place their seven shared bytes at identical output positions,
so OR combines them without a carry dependency between iterations. A
bounded `read_bits` load handles the partial word and clears padding.

An isolated test on Linux x86_64 with Rust 1.86 replayed the offsets,
lengths and available source sizes of 1,159,198 copies against synthetic
bytes. Of these, 256,579 started on a byte boundary. Across 11 alternating
pairs of 24 repetitions, the median instruction reduction against the
carry loop was 62.13%. Median CPU time fell from 1.69 s to 0.81 s. Both
versions used 37.5 MiB median peak RSS. These timings cover only copying.

### copy_bits_to: the tail write stays a memcpy

Code: the tail write in `BitReader::copy_bits_to`.

It lowers to a `callq memcpy` of 1..=8 bytes that nearly every call reaches. A
shift-and-peel loop removes the call (checked in the asm) but measured neutral
on `validate` and `export`, and a plain zip is turned back into the same memcpy
by LLVM's loop-idiom pass.

### BitError stays 32 bytes

A throwaway build whose error was a 1-byte enum, the best case possible,
bounded the gain at export -3.0% / validate -1.8%. A real shrink boxes the
payload (8 bytes, worth less) and costs either `alloc` in `vrf-bitio`'s
`no_std` build or the diagnostic fields that decide which blocks are recorded
as malformed.

## Mermaid decompression (vrf-container)

One replay from each of 29 builds contained 324,758,354 short commands
across 56,852 segments. Only 43,536 of those commands copied a match
longer than its distance. The decoder borrows bounded command, literal
and length streams once per segment. It caps the output prefix at the
end of each command before writing. A disjoint match then splits that
prefix at the current position. An overlapping match samples up to
eight bytes at a time so that the next step sees the previous writes.
Tests cover both literal modes, including distances below eight and
reuse of a distance across a segment boundary.

The isolated benchmark extracted ReplayData and checkpoint chunks in
source order with Rust 1.86, fat LTO and one codegen unit. It alternated
the two binaries on one CPU after warmup, timing six passes per process
on the reference replay. Across eleven pairs, median paired changes
were -25.29% for user instructions, -14.39% for CPU time and 0.00% for
peak RSS. The instruction count and CPU time fell in all eleven pairs.

One additional pair per build reproduced the same plaintext, chunk sizes
and counts of unread bytes. Instructions fell on every build, by 25.13%
at the median. CPU time fell on 22 builds, tied on one and rose on six.
Clearing output storage one quantum at a time in a separate experiment
increased median CPU time by 5.79% on the reference and 7.55% across the
29 builds. The container still prepares zeroed storage for a whole chunk.

## Frame walking (vrf-frame)

### Measured shape on real replays

Code: `crates/vrf-frame/src/sections.rs` and the header-flag table in
`crates/vrf-frame/src/lib.rs`.

`vrfkit diag` over 45 replays of 24 builds (two per build directory, plus the
12.10, 12.11 and 13.00 fixtures) walked 10,614,694 ReplayData and 860
checkpoint frames with **0** ExternalData blobs or bytes and **0**
GameSpecificFrameData bytes, and `inspect` shows header flags `0x0002`
(`HasStreamingFixes` only) on all 45. Both loops are frame overhead: the
reference replay's 226,190 frames carry 29 level names in all, so the name is
still read and validated rather than blind-skipped. `FrameSkips` moves if a
build starts sending either section; `crates/vrfkit/tests/frame_skips.rs`, not
the corpus guards, keeps every pass's tally wired.

## Schema hot path (vrf-schema)

### FxHash over SipHash

`NetGuidCache` probes replay keys when the sink resolves a group or looks
up a GUID. [Memoization](#group-path-resolution-memo) can now avoid
repeating those lookups. The local `FxHasher` in
`crates/vrf-schema/src/hash.rs` uses a rotate, XOR and multiply per word.
The fixed setup and finalization costs of SipHash-1-3 mattered even on
a `u32` probe. Switching the replication maps to FxHash reduced wall time
by 0.3% to 2.7% across three replays in 11 interleaved rounds.
Low channel indices now use [dense storage](#allocation-strategy).

FxHash lacks collision resistance. [Schema limits](SCHEMA_LIMITS.md)
bound registered groups, field slots, GUIDs and retained text. Channel
tables also cap their population. These limits do not guarantee short
probes on crafted data. For a network service handling untrusted uploads,
review the hashers in vrf-schema, vrf-net and vrfkit and prefer the
standard library's randomized defaults.

### Path alias enumeration

Code: `for_each_replay_path_key` in `crates/vrf-schema/src/path.rs`.

On a cache miss the sink may probe several aliases. The original
measurement predated the block memo. Passing `&str` to a visitor avoids
two allocations that returning a `Vec<String>` cost even for a key
without aliases. Stripping a prefix or
suffix borrows a slice of the original key. Joined aliases up to 256 bytes
use a stack buffer for the callback, with a sized `String` for longer keys.

Charging the schema budget uses the same pairs of borrowed substrings
as lookup. It sums their lengths without building a temporary key. The
`/_Core/` search checks the whole segment at candidate `C` positions and
switches to ordinary substring search if there are more than twelve.
The common case has very few candidates. A path containing many `C`
characters therefore cannot cause unbounded per-character callbacks.

A registration-only workload replayed the declaration order and slot
counts of 242,774 groups in 520 independent checkpoint caches across 29
builds, six repetitions per run. Over 11 alternating pairs on Linux x86_64
with Rust 1.86, registration used 8.35% fewer instructions and 6.75% less
CPU time. Median peak RSS stayed within 0.02 MiB of 32.46 MiB. All slot
counts, string charges and generation counts matched. Nine paired CLI
runs used 0.21-0.91% fewer instructions across validation and exports.
Their CPU timings did not establish a whole-replay speedup.

### Registering a new export group

Code: `NetGuidCache::index_group` in `crates/vrf-schema/src/cache.rs`.

A new group registers only itself. Moving an existing group to another
index updates the index in place. When a path changes or an index is reused,
the cache removes that group's claims and registers its new keys. A shared
spelling goes to its exact path, then the last surviving alias in storage
order. A shared leaf resolves only when one claimant remains. The cache
keeps sets of claimants for contested keys only. The existing per-cache
limit and errors still apply.

Five alternating pairs on Linux x86_64 with Rust 1.86 measured ten fresh
4,096-group caches per run, with 256 charged changes in each. Against full
rebuilds, the median instruction reductions were 99.12% for replacement,
99.11% for spelling changes and 99.10% when adding and removing a shared
alias. CPU time fell from 3.22-3.24 s to 0.03 s. Median peak RSS remained
within 0.1 MiB of 5 MiB for the incremental runs. A separate setup-only
workload (2,000 caches of 600 groups) took 3.66% fewer instructions and
5.05% less CPU time. These workloads exercise schema registration in
isolation. They do not establish a whole-replay speedup.

Earlier measurements compared a full rebuild on every insertion with
direct registration of a new group.
Rebuilding every group on every add cost a checkpoint of n groups n(n+1)/2
registrations: 3.6-4.5 million per export where 14-17 thousand are needed.
`export --checkpoints` on three 84-89 MB 13.05/13.06 replays, 7 alternating
A/B pairs each: 0.76-1.09 s faster (paired medians), Parquet byte-identical,
peak commit unchanged.

### Reusing an unchanged export-group declaration

`declare_export_group` first checks identity and the aggregate resource budget.
An unchanged canonical path and index can then retain its populated slots and
grow only when needed, without constructing a temporary empty field vector.
`add_export_group` still merges supplied descriptors, but skips rebuilding
indexes when the identity is unchanged. An identical declaration through
either API leaves the schema generation and resource accounting unchanged.

The 2026-11-16 experiment measured a large
reduction in work for repeated declarations. Its six public fixtures contained
**zero repeated declarations** in their main streams and 76 checkpoint streams.
Full-export timings changed direction on a follow-up run, and an
identical-binary control also varied substantially. Repeated declarations
benefit. The experiment did not establish a throughput or memory benefit
on those replays.

## Replication pipeline (vrf-net)

### Measured rates, reference replay 02d4d478

Code: the module docs of `crates/vrf-net/src/pipeline/` (`mod.rs`,
`framing.rs`, `spawn.rs`) and of `crates/vrfkit/src/sink/mod.rs`.

The [main baseline](../tools/baselines/export_02d4d478.json) records
530,401 packets, 530,401 bunches, 608,080 content blocks and 2,028 actor
opens. The comment on `MAX_ACTIVE_CHANNELS` in `crates/vrf-net/src/types.rs`
reports a peak of 232 live channels on this input.

### Allocation strategy

Code: the module doc of `crates/vrf-net/src/pipeline/mod.rs`.

The reader borrows ordinary packets, bunches and content blocks. Each partial
assembly owns a buffer. `ChannelMap` grows a dense vector on demand
through index 511. Higher indices use an overflow map. The active
channel limit of 4,096 counts entries across both.

### Packet processing is interleaved

Code: `ReplicationReader::process_packet` in
`crates/vrf-net/src/pipeline/mod.rs`.

Bunches are walked inside the packet reader's callback; destructuring `self`
hands it `&mut` to the fields it needs while `packet_reader` stays borrowed.
Parsing every header first and walking copies cost one zero-filled `Vec` per
bunch plus one per packet -- about 1.06 million allocate/free pairs and two
passes over ~108 MB of payload on the reference replay.

### Decode stays sequential within a replay

The payload transform uses the block bits and seed independently. It
accounted for 3.4% of one instrumented export. The decoder must preserve
order within a stream. Channel opens register paths, `on_actor_open`
records archetypes and the resolved group's `function_count` determines
the handle width. A stale cache can misframe the first field.

The CLI can overlap decompression, table encoding and an independent
checkpoint pass. `VRFKIT_JOBS` controls parallel replay processes in
`tools/validate_corpus.py`. Use `export --low-resource` for serial
processing inside the exporter.

## Export sink (vrfkit)

### Name interning

Code: `crates/vrfkit/src/sink/intern.rs` and the name columns of `FieldRecord`
in `crates/vrf-export/src/record.rs`.

When this was measured the reference replay emitted 1,296,660 field rows but
named only **475**
distinct group paths and 4,557 distinct field names. With `String` columns a
row cost up to three heap allocations; interning makes it a refcount and lets
buffered rows share one copy. The Parquet bytes do not change.

A long RPC function name can appear in thousands of distinct generated
names, including unnamed parameters such as `Function._h42`. In addition
to its 65,536-entry limit, the pool reserves up to 4 MiB for newly composed
text that parameter plans can retain. Another 4 MiB lets buffered rows
share recent names. When that set fills, the pool clears it. Existing rows
keep their complete strings. The byte limits exclude declared names, paths,
scratch capacity and text still held by rows after eviction.

When misses for declared names and paths exceed 4 MiB, the pool scans its
primary set, releases strings it alone owns and resets the interval. Rows,
memos and cloned pools keep their strings shared. Live names can exceed
4 MiB.

### Group-path resolution memo

Code: the memo in `crates/vrfkit/src/sink/paths.rs`.

An instrumented `validate` in the [0.8.2 experiment](#tier-1-hot-path-pass-and-rejected-experiments-082)
made 608,071 `BlockPathMemo::get` probes. Adding the channel archetype
to the key and separating GUID insertions from mutations raised the
hit rate from 73.8% to 84.2%. Whole-memo clears fell from 6,634 to 155.
All 155 followed a schema change on this replay.

A schema change or a GUID mutation clears both tables. A new GUID
clears only provisional results that depended on an absent path. Each
table starts over at 16,384 entries or before a new entry would exceed
8 MiB of charged path bytes. A single path larger than that is never
cached.

### RPC parameter walking

Code: `crates/vrfkit/src/sink/rpc.rs`.

Walking ClassNetCache RPC payloads into one row per named parameter produces
580,027 of the 1,296,660 field rows measured above (rows under a
`_ClassNetCache` group with a function-qualified `Function.Param` name).

### Per-handle name and overlay memo

Code: `crates/vrfkit/src/sink/field_names.rs`.

Every field and RPC-parameter row hashed its group path into `by_path`, its
name into the interner (RPC parameters also formatted `Function.Param`) and
resolved the overlay through several hashed probes and binary searches. Those
were about 15% of the main thread's samples on `export --checkpoints` (a
user-mode sampling profile over 9 replays of 13.05, 13.10 and 12.00). The memo
keys on the interned path's address, stamps the group position with
`schema_generation`, and reuses a name or overlay resolution only after
comparing every input it was made from. Interleaved A/B, 6 rounds x 9 replays,
on a machine shared with other builds: process CPU (user+kernel) paired median
`validate` -6.5%, `export` -3.8%, `export --checkpoints` -1.8% (inside noise);
peak working set +1-2 MB. All 13 Parquet files byte-identical over 32 replays
(every build folder), manifests and summaries equal. Remeasure on an idle
machine before relying on the size of the gain.

### What the whole sink costs

Code: the module doc of `crates/vrfkit/src/sink/mod.rs`.

At the time of this measurement, `vrfkit validate` built every sink record and
wrote no files. Five interleaved runs against the binary before the
memo and the name pool gave a median 1.395 s -> 1.062 s, and peak working set
64.5 MB -> 65.0 MB (the two together held under a megabyte).

In the current implementation, `diag` runs the value decoders and counts rows without retaining
field or movement records. `validate` stops at network framing. It still
resolves groups, classifies post-RepLayout tails and reports network
diagnostics. An export measures the additional cost of building rows and
writing the tables.

### RecordBuffers are lent, not owned

Code: `RecordBuffers` in `crates/vrfkit/src/sink/mod.rs`.

The sink is rebuilt for each of a replay's ~530 k packets, so a `Vec` its
constructor allocated cost ~290 ms of a 1.79 s export, more than the whole
movement decoder. The buffers are empty at the end of every packet, so lending
them keeps one allocation for the run.

### Driver: prefetch, batch reuse and the checkpoint thread

Code: `crates/vrfkit/src/driver/`.

By default, the driver can decompress the next ReplayData chunk during
the current walk. Export reuses writer batches and can run a requested
checkpoint pass on its own thread. `export --low-resource` turns off
prefetch and writes inline. With both flags, the checkpoint walk starts
after the main walk and the `net_guids` write. The `partials` writer stays
open for both streams.

In seven interleaved pairs on the reference replay, median wall time
fell by 184 ms for `export`, 499 ms with `--checkpoints` and 149 ms for
`validate`. Peak working set rose by 7 to 16 MiB.

The producer moves a packet into its queued batch in one operation when
it fits below both the 8,192-row limit and any byte budget. It splits
packets that reach either limit and queues at most one full buffer per
table. The consumer builds a batch directly from a matching buffer and
offers it back for reuse. The inline writer can also move a short packet
into a partially filled batch at once.

Both writers check individual rows when a packet could reach a byte
budget. The table writer also checks each row when a row-group boundary
could reset the charge inside the packet. At equality, trailing rows with
empty values belong to the next group. This preserves the cuts for custom
row-group sizes too.
The snapshot pass adds the identity as it appends each field, avoiding
a second packet-sized vector.

## Columnar output (vrf-export)

### Keeping large values within Arrow offsets

[Writer byte budgets](RUST_API.md#parquet-writer-limits) count the expanded
checkpoint ID because Arrow writes it into each row. A batch of 8,192 rows
sharing a 256 KiB ID would need 2 GiB in a single string column, one byte
beyond its offset range. The checkpoint actor writer splits this example
into 256 groups of 32 rows when the paths are empty. Events also count the
raw payload and all four strings. The budget applies across Arrow batches
until the group closes.

### Collecting nullable values

`crates/vrf-export/src/schema.rs` builds each optional primitive column by collecting
the native values and marking valid rows in a zeroed Arrow bitmap in the same
pass. A null slot keeps its physical default. For booleans the builder instead
marks only the true value bits while packing validity. A false value stays
distinct from a null. All-valid columns omit the validity buffer.

Comparisons with the preceding packed builder on Linux x86_64 with Rust 1.86
used the same 131,072 reference fields in 8,192-row batches.
The table gives median changes within 13 alternating pairs on one pinned CPU.

| Scope | Iterations per process | User instructions | CPU time | Peak RSS |
| --- | ---: | ---: | ---: | ---: |
| Construct Arrow batches | 115 | -15.11% | -2.97% | +0.13% |
| Write complete fields tables to a sink | 40 | -1.56% | -1.05% | +0.08% |

All instruction pairs improved. CPU time was noisier on the shared host.
In 11 pairs on the reference replay with five CPUs available, checkpoint
export used 0.56% fewer instructions with a flat CPU median. Across one
replay per build, all 377 Parquet files matched byte for byte and 29 manifests
matched after removing elapsed time. The row groups, statistics, dictionaries
and compression settings stayed the same.

### Sparse nullable columns vs Arrow Union

A `fields` row carries at most one typed value, so it has four nullable value
columns rather than an Arrow DenseUnion: a mostly-null column compresses to
nearly nothing (the validity bitmap is run-length encoded) while a Union stores
type-id and offset arrays; DuckDB, pandas and PyArrow all handle nullable
primitives, while Union support varies and can disable predicate pushdown; and
`WHERE value_i64 IS NOT NULL` needs no type dispatch.

### Dictionary encoding is chosen per column

Code: `Table::DICTIONARY_COLUMNS` and `TableWriter::writer_properties` in
`crates/vrf-export/src/writer.rs`; each table's list, with its listed and
unlisted ratio ranges, is in `crates/vrf-export/src/tables/`.

parquet-rs dictionary-encodes every non-boolean column unless told otherwise,
so the writer turns it off everywhere and back on per list. **The rule:** every
string column keeps its dictionary, as the docs promise; any other column gets
one only where it was smaller than PLAIN summed over 45 replays (two per build
folder 11.06-13.06 plus the three public fixtures, `--checkpoints`), measured
per column chunk from an all-dictionary and a no-dictionary export. The
roundtrip tests check each file's footer against its list and reject a list
entry naming no column or a BOOLEAN one. Per-column ratios are not kept; the
table comments give the ranges.

Over those 45 replays the 13 tables went from 2,402,583,395 to 1,649,194,482
bytes (-31.4%), and on 20 other replays from 1,086,341,147 to 750,058,550
(-31.0%), with values unchanged (row multisets in pyarrow and DuckDB, and
`Table.equals` with metadata on the reference replay). `checkpoint_fields`
also keeps dictionaries on `raw_bits` and `value_f64`: checkpoints restate the
same payloads (7,084 distinct in 343,683 rows on the reference replay). Wall
time did not move beyond noise; process CPU fell 15-23%.

Left alone:

- Twelve string columns measure larger as dictionaries (4,375,159 bytes over
  the 45 replays, 3,228,193 of it `checkpoint_guid_entries.literal_path` at
  1.19x); writing them PLAIN means narrowing the documented promise first.
- The three checkpoint declaration tables were measured while every 8,192-row
  batch closed its own row group (10 groups for the reference replay's 74,270
  GUID entries); one group is written now, so re-measure before relying on
  their lists. `partials` has no rows to measure.
- Only dictionary on or off was measured, not BYTE_STREAM_SPLIT for floats or
  DELTA_BINARY_PACKED for `time_ms`/`packet_id`.

### raw_bits: SmallVec, and the rejected arena

Code: `FieldRecord::raw_bits` in `crates/vrf-export/src/record.rs`.

Inlined as `SmallVec<[u8; 16]>`: most field payloads are <=16 bytes, so the
inline array spares a heap allocation on most of the reference export's rows,
and larger payloads spill transparently. Interning is the wrong shape for
payload bytes (the pool would approach one entry per row), and an arena would
have to travel with the rows to the writer thread; bounding the writer's
buffer (`writer::MAX_BUFFERED_ROWS`) had already cut the live payload vectors
from ~390,000 to ~90,000.

## Reader file input

An early comparison based on `d44bcd2` measured `ReplayReader::read_path`
against buffering the same file before calling `read`. With Rust 1.86
release builds, one warm-up pair and five alternating measured pairs per
input, median paired peak RSS fell 53.68% on 12.09 and 63.53% on 12.05.
Paired wall changes were −2.59% and +1.70%. An identical file/file control
varied by −8.35% on 12.09, so these timings do not establish a speedup.

A rejected design synchronized both cursors at every Event. On 12.09 the
8–21 non-data chunks between ReplayData chunks stalled prefetch and paired
wall time rose 26.95%. Independent header scans preserved lookahead.
These measurements predate the native movement changes and later codec
streaming. See [CLI file input](CLI_INPUT_STREAMING.md) for current behavior.

To check the two input modes at your revision, compare the aggregate
fingerprints for the same unchanged replay. They exercise one decoder.

```bash
cargo +1.86.0 build --release -p vrfkit --no-default-features --example reader_input_probe --locked
./target/release/examples/reader_input_probe buffered match.vrf --fingerprint
./target/release/examples/reader_input_probe file match.vrf --fingerprint
```

## Tier-1 hot-path pass and rejected experiments (0.8.2)

The Windows 11 comparison used a Ryzen 7 8845HS (8 cores, 16 threads),
Rust 1.86.0 (`--release --locked`) and the published `v0.8.1` binary.
One warmup preceded seven interleaved pairs on 13.01 or five pairs on
11.06, 13.11 and China 13.11. The export checks matched Parquet hashes
and nonvolatile manifest values for six main and seven checkpoint tables.
The cross-check covered 24 builds from 11.06 through 13.10.

### Kept (main-thread Rust and Python tools)

- **Per-handle `FieldPlan` / `ParamPlan` memo** (`crates/vrfkit/src/sink/field_names.rs`):
  caches per-handle pooled names, `GroupHashState`, RPC param-group resolution
  (replacing `RpcParamGroupMemo`), and route classification behind the existing
  schema stamp plus live name/checksum verification, with a last-key fast path
  in `FieldNameMemo::group`.
- **`BlockPathMemo` refinement** (`crates/vrfkit/src/sink/paths.rs`,
  `crates/vrf-schema/src/cache.rs`): adds the channel archetype to `BlockKey`
  (removing `resolution_generation` clears), splits `NetGuidCache` tracking
  into insert vs mutate generations (so new GUIDs invalidate only missing-GUID
  observations), and caches `GroupHashState` in `Resolution`. On `13.01`,
  memo hits rose from 73.8% to 84.2% and whole-memo clears fell from 6,634 to
  155.
- **Per-replay route plan and borrowed `ExportStats`** (`crates/vrfkit/src/pass.rs`,
  `crates/vrfkit/src/sink/mod.rs`): resolves `ArrayRoutePlan` once per replay
  instead of per packet and lends `&mut ExportStats` instead of zeroing and
  swapping stats twice per packet.
- **Bit reader and packet/movement hot paths** (`crates/vrf-bitio/src/lib.rs`,
  `crates/vrf-net/src/packet.rs`, `crates/vrf-movement/src/moves.rs`): 64-bit
  register fast path for `read_int_packed` when >=40 bits remain (keeping the
  byte loop near EOF for exact `Eof { requested: 8 }` semantics; #108 replaced
  both with one masked word read), shifted
  last-word load in `load_u64_padded`, `#[inline]` on `copy_bits_to`,
  `#[inline(always)]` on `parse_single_move` and `read_quantized_vector`, and
  in-place `parse_bunch_header` fill into the caller's header.
- **Adjacent S-box fusion** (`crates/vrf-transform/src/helpers.rs`, `lib.rs`):
  fuses adjacent `sbox` steps into one 256-byte compile-time table on 11.06 and
  13.08 (-1.1% on 11.06 `validate`, zero cost on builds without adjacent S-box
  steps).
- **Degenerate failure-line formatting cap** (`crates/vrfkit/src/sink/stream.rs`):
  skips `format!` once the 32-entry failure list is full.
- **Python tooling** (`tools/export_jsonl.py`, `tools/verify_build_corpus.py`,
  `tools/benchmark_resources.py`): batch `column.to_pylist()` cut `export_jsonl.py`
  median wall time on the reference `fields.parquet` (559.6 MB JSONL, 5 alternating
  pairs) from 27.75 s to 19.91 s (-28.3%, SHA-256 identical); `ProgressThrottle`
  bounds `progress.json` rewrites to every 2 s / 25 replays plus final write;
  Windows `GetProcessTimes` + `K32GetProcessMemoryInfo` supplies real CPU and
  peak working-set metrics in `benchmark_resources.py`.

Paired medians vs published `v0.8.1` (all exports byte-identical):

| Workload | `v0.8.1` wall | New wall | Delta | CPU delta | Peak RSS |
| --- | ---: | ---: | ---: | ---: | ---: |
| `13.01` `validate` | 635.8 ms | 540.3 ms | -15.0% | -11.1% | 30.3 -> 31.0 MiB |
| `13.01` `export` | 773.4 ms | 675.9 ms | -12.6% | -9.3% | 62.4 -> 65.1 MiB |
| `13.01` `export --checkpoints` | 793.2 ms | 687.3 ms | -13.4% | -2.7% | 101.0 -> 103.7 MiB |
| `13.01` `export --low-resource` | 1623.3 ms | 1518.0 ms | -6.5% | -5.8% | 47.5 -> 47.3 MiB |
| `13.01` `export --checkpoints --low-resource` | 1936.2 ms | 1836.0 ms | -5.2% | -4.9% | 63.1 -> 62.9 MiB |
| `11.06` sample `export --checkpoints` | 890.3 ms | 786.1 ms | -11.7% | -4.6% | 97.8 -> 100.0 MiB |
| `13.11` largest `export --checkpoints` | 1390.6 ms | 1221.7 ms | -12.1% | -4.1% | 114.0 -> 113.5 MiB |
| `china-13.11` largest `export --checkpoints` | 1037.7 ms | 914.3 ms | -11.9% | -7.2% | 108.6 -> 112.6 MiB |

### Measured and rejected (kept out of the tree)

- **Single-pass AoS-to-Arrow `fields` batch builder (F1):** byte-identical,
  but measured neutral (1758 -> 1760 ms `--low-resource`, 824 -> 827 ms default
  on `13.01`). An 8,192-row batch already fits in L2 cache and ~60% of
  `build_batch` is dictionary hashing (`field_name`, `value_str`, `group_path`).
- **Bulk `TableWriter::push_rows` drain copy elimination (E):** byte-identical,
  but within run-to-run noise (839 -> 836 ms default over 21 pairs; 1823 -> 1798
  ms serial over 15 pairs). Writer threads already keep up with the main thread
  (only ~13 ms lag on `fields` at publish).
- **Per-column parallel row-group encoding (F2):** ceiling is the ~13 ms
  `fields` writer tail while buffering a full 128 Ki-row group and spawning
  extra threads.
- **Tier-2 Parquet writer knobs (7 interleaved repeats rewriting the reference
  `fields` and `movement` with parquet 59):** `zstd` level 1 is already the
  fastest valid zstd level (`1..=22`); `zstd2`/`zstd3` saved <=3.4% bytes at
  1.12x-1.55x writer time; `snappy` and `uncompressed` inflated file size by
  +52-57% and +310-340%; `stats=None`, page-limit, row-group-size, and
  dictionary overrides gave <=5% on one non-critical thread. None justifies
  breaking baselines.
- **Speculative inlining (`load_u64_padded` +4.2% worse, `FieldNameMemo::group`
  +0.4%, `read_component_header` / `resolve_field_info` / `push_field` /
  `copy_raw_bits` / `read_content_block_header` within +/-0.2% noise):**
  reverted.

## 0.9.0 performance and peak-RSS pass

Paired medians compare the 13.01 reference replay with `v0.8.2`.
The performance changes alone preserved Parquet bytes and nonvolatile
manifest values on ten corpus selections. The `FieldRecord` compaction
matched its parent commit on the reference replay and four other builds.
The typed fields and
array routes added in 0.9.0 change output on purpose
([DATA.md](DATA.md#export-changes-in-090)), so rerun the exact-output gate of
[RESOURCE_BENCHMARKS.md](RESOURCE_BENCHMARKS.md) only against a baseline built
from the same overlay.

| Workload | `v0.8.2` | 0.9.0 | Delta |
| --- | ---: | ---: | ---: |
| `validate` wall | 537.8 ms | 519.4 ms | -3.4% |
| `export` wall | 671.8 ms | 645.5 ms | -3.9% |
| `export` peak RSS | 64.1 MiB | 59.9 MiB | -6.6% |
| `export --checkpoints` wall | 685.9 ms | 658.2 ms | -4.0% |
| `export --checkpoints` peak RSS | 102.9 MiB | 94.3 MiB | -8.4% |
| `export --checkpoints --low-resource` peak RSS | 64.1 MiB | 48.2 MiB | -24.8% |

These implementation details describe `v0.9.0`. See the
[driver section](#driver-prefetch-batch-reuse-and-the-checkpoint-thread)
for the current writer queue and pass order.

- **Monomorphized replication pipeline.** `vrf-net` is generic over its sink
  (`S: ReplicationSink + ?Sized`), and `FieldPlan` / `ParamPlan` fuse the
  overlay resolution, so a field row does one memo lookup and one validation.
- **Smaller records.** `FieldRecord` holds one `FieldValue` instead of four
  `Option`s (160 -> 128 bytes or less, asserted in a test), and checkpoint block
  rows share `Arc<str>` GUID paths instead of cloning `String`s.
- **Lazily resident decompression output.** A fresh output buffer is a zeroed
  allocation (probed fallibly first) rather than a `resize`, because zero-filling
  touched every page: with the helper thread one chunk ahead, `validate`'s peak
  working set had risen from 31 to 39 MiB on a 48 MB replay. Each chunk gets its
  own buffer in this measurement. `export --low-resource` stayed at the
  `v0.8.2` figure (47.0 MiB, paired median of nine).
- **Sequential checkpoint encoding.** Deferring the snapshot encoders
  until the main field and movement writers closed reduced peak RSS by
  24.8% with `--low-resource --checkpoints`. This release used a
  two-batch queue for threaded exports with 8,192 rows per batch. Across
  15 pairs, peak RSS fell 3.0% for `export` and 5.4% with `--checkpoints`.
  Wall time rose by 0.7% to 1.6%.
- **Dense channel tables and one-lookup reliable sequence**, untracked packet
  reads, pointer-keyed dictionary columns built inline (Fx-hashed, string and
  `Arc` pointer keyed) instead of Arrow's builder, one-lookup field exports,
  a merged GUID path/outer table and `net_guids` written from borrowed sorted
  entries.

The Python timings for `export_jsonl.py` use the reference `fields.parquet`
and a `v0.8.2` baseline. The remaining rows use the previous `main`.
Outputs matched apart from implementation hashes in provenance sections.

| Tool | Before | 0.9.0 |
| --- | ---: | ---: |
| `export_jsonl.py` on `fields.parquet` | 19.29 s | 7.79 s (-59.6%) |
| `to_valplay_bundle.py` peak RSS | 1,325 MB | 473 MB (-64.3%) |
| lightweight extractors peak RSS | -- | -48% to -67% |

The lightweight extractors, measured on a 61 MB 13.11 export: `player_effects`
587 -> 197 MB, `ability_lifecycle` 349 -> 116, `spike_carrier` 307 -> 107,
`damage_events` 246 -> 122, `healing` 466 -> 243, `section_timeline` 388 -> 267.
The levers: row-group pruning by statistics and column projection in
`wire_bits`, batch reads, `numpy` grouping instead of per-index lists, building
each event only when written, bisect-indexed histories in `section_timeline` /
`healing` and `kill_state._clone` in place of `deepcopy`.

## Quiet Linux measurements (64-core Xeon)

Measured on an idle Ubuntu Linux host (64-core Intel Xeon Gold 6448Y, 179 GiB
RAM, local NVMe, load average <= 0.20) with Rust 1.86.0 (`--release --locked`,
separate target directories per revision), 1 warmup + 7 interleaved rounds per
workload, and a fresh child worker per run (`getrusage(RUSAGE_CHILDREN)` for
CPU and peak RSS). Because 0.9.0 and `0c9bc6c` emit additive typed
values and route children, neither table is a byte-identical comparison across
those overlay boundaries (see [RESOURCE_BENCHMARKS.md](RESOURCE_BENCHMARKS.md)).

### Release trajectory (`v0.8.1` -> `v0.8.2` -> `v0.9.0`)

Medians across 7 interleaved rounds on the 13.01 reference replay
and one local NVMe sample each of 11.06, 13.11 and china-13.11:

| Workload | `v0.8.1` wall | `v0.8.2` wall | `v0.9.0` wall | Wall delta (`0.8.1->0.9.0`) | Peak RSS (`0.8.1->0.8.2->0.9.0`) |
| --- | ---: | ---: | ---: | ---: | ---: |
| `13.01` `validate` | 867.8 ms | 783.4 ms | 750.4 ms | -13.5% | 33.4 -> 34.9 -> 36.7 MiB |
| `13.01` `export` | 1004.0 ms | 1002.2 ms | 855.0 ms | -14.8% | 77.4 -> 80.1 -> 77.0 MiB |
| `13.01` `export --checkpoints` | 1092.7 ms | 1007.3 ms | 862.6 ms | -21.1% | 110.4 -> 114.8 -> 109.8 MiB |
| `13.01` `export --low-resource` | 2159.7 ms | 2059.7 ms | 2002.5 ms | -7.3% | 54.3 -> 54.4 -> 52.7 MiB |
| `13.01` `export --low-resource --checkpoints` | 2556.4 ms | 2463.2 ms | 2386.8 ms | -6.6% | 67.7 -> 69.0 -> 55.6 MiB (-17.9%) |
| `11.06` sample `export --checkpoints` | 1115.3 ms | 1118.8 ms | 1064.2 ms | -4.6% | 109.5 -> 107.8 -> 104.9 MiB |
| `13.11` sample `export --checkpoints` | 1581.8 ms | 1468.2 ms | 1372.4 ms | -13.2% | 126.1 -> 127.0 -> 133.8 MiB |
| `china-13.11` sample `export --checkpoints` | 408.6 ms | 394.2 ms | 364.9 ms | -10.7% | 72.6 -> 73.1 -> 72.0 MiB |

Wall time fell on every workload. Peak RSS rose on `13.01` `validate`
(33.4 -> 36.7 MiB, +9.9%) and the `13.11` sample (126.1 -> 133.8 MiB, +6.1%),
while falling on `--low-resource --checkpoints` (67.7 -> 55.6 MiB, -17.9%).

### Post-0.9.0 additive routes and typing (`v0.9.0` vs `0c9bc6c`)

Paired medians on the same idle host (load 0.07, 1 warmup + 7 interleaved
rounds) comparing `v0.9.0` (`db3989f`) against `0c9bc6c` (which adds the
`SoundTheAlarm` and `EffectLocations` routes, ten more `FocusProjectiles`
builds, `SelectedV2` A-D, `HUDConfig`, Cypher cage `ReplicatedMovement` and the
`FizzleTimerStateMachine` remap). The reference replay is unchanged.
The 11.06, 13.11 and china-13.11 rows use the largest replay in each
local build folder (different files from the earlier sample rows above, paired
within each row):

| Workload | `v0.9.0` wall | `0c9bc6c` wall | Wall delta | CPU delta | Peak RSS (`0.9.0 -> 0c9bc6c`) |
| --- | ---: | ---: | ---: | ---: | ---: |
| `13.01` `validate` | 749.5 ms | 745.2 ms | -0.6% | -0.8% | 36.6 -> 36.6 MiB (+0.1%) |
| `13.01` `export` | 888.1 ms | 854.1 ms | -3.8% | -1.9% | 76.3 -> 75.9 MiB (-0.5%) |
| `13.01` `export --checkpoints` | 860.3 ms | 936.3 ms | +8.8% | +1.8% | 111.2 -> 110.6 MiB (-0.5%) |
| `13.01` `export --low-resource` | 1987.9 ms | 1999.5 ms | +0.6% | +0.6% | 55.2 -> 55.2 MiB (0.0%) |
| `13.01` `export --low-resource --checkpoints` | 2385.6 ms | 2403.7 ms | +0.8% | +0.8% | 53.7 -> 55.6 MiB (+3.6%) |
| `11.06` largest `export --checkpoints` | 1302.4 ms | 1320.7 ms | +1.4% | -1.1% | 113.1 -> 114.0 MiB (+0.8%) |
| `13.11` largest `export --checkpoints` | 1349.3 ms | 1271.8 ms | -5.7% | -5.2% | 131.4 -> 131.2 MiB (-0.2%) |
| `china-13.11` largest `export --checkpoints` | 1197.2 ms | 1249.7 ms | +4.4% | +4.3% | 120.8 -> 120.8 MiB (+0.1%) |

Additive routes and typing add work on checkpoint passes (`13.01` `export
--checkpoints` +8.8% wall / +1.8% CPU, `china-13.11` +4.4% wall / +4.3% CPU,
`13.01` `--low-resource --checkpoints` +1.9 MiB / +3.6% RSS, `11.06` +0.9
MiB RSS), while `13.01` `validate`/`export` and `13.11` `export
--checkpoints` measured faster. Percentage deltas are computed from unrounded
medians (so displayed 0.1-MiB columns can differ by 0.1 percentage point).

## Shared Linux measurements after PR 104

These runs kept the routes and overlay from `b851b1aa` on both sides.
The Rust sources measured in `38dd8613` were built on 2026-12-23 with
`cargo +1.86.0 build --release --locked -p vrfkit`, using a new, separate
Cargo target directory for each revision. The Linux host reported 24 CPUs
(Xeon Gold 6146) and 30 GiB RAM. Other jobs shared the host. CPU time
includes all threads. Treat wall time as a measurement under that load.

The [resource harness](RESOURCE_BENCHMARKS.md) ran one warmup pair and
nine measured pairs on 13.01, alternating order. Each export
passed the byte, normalized manifest and summary gates, including warmups.
Validation used the same measurement worker and order, checking the CLI
output except the elapsed-time line. Entries show baseline and candidate
medians. Each percentage is the median change within pairs, calculated
before rounding. Serial rows use `--low-resource`.

| Command | CPU seconds | CPU change | Peak RSS MiB | RSS change | Wall change |
| --- | ---: | ---: | ---: | ---: | ---: |
| `validate` | 1.574 -> 1.205 | -22.9% | 38.6 -> 34.4 | -11.0% | -32.4% |
| `export` | 3.239 -> 3.138 | -3.0% | 78.0 -> 69.7 | -10.6% | -9.9% |
| `export --checkpoints` | 4.222 -> 3.885 | -7.9% | 115.4 -> 104.8 | -8.4% | -10.5% |
| Serial `export` | 3.133 -> 2.953 | -5.0% | 56.6 -> 52.3 | -7.7% | -5.1% |
| Serial `export --checkpoints` | 3.841 -> 3.591 | -5.6% | 56.6 -> 52.4 | -7.3% | -5.6% |

With one warmup and seven measured pairs on the largest local replay in
each build, `export --checkpoints` also passed every output gate.

| Build | CPU seconds | CPU change | Peak RSS MiB | RSS change | Wall change |
| --- | ---: | ---: | ---: | ---: | ---: |
| 11.06 | 5.615 -> 5.262 | -6.4% | 119.4 -> 106.7 | -11.3% | -10.7% |
| 13.11 | 7.635 -> 7.158 | -5.8% | 134.4 -> 121.9 | -9.0% | -13.0% |
| china-13.11 | 5.548 -> 5.083 | -9.7% | 124.8 -> 112.7 | -10.1% | -10.7% |

### Where the CPU and allocations went

On `13.01`, five additional alternating pairs with
`perf stat -e instructions:u,cycles:u,branches:u,branch-misses:u`
measured retired user instructions. One Valgrind DHAT run per binary and
mode counted allocated blocks and cumulative bytes requested. A growing
allocation can contribute more than once. The heap instrumentation alters
thread scheduling, so the peak RSS results above use native runs.

| Command | Instruction change | Allocated blocks | Requested MB |
| --- | ---: | ---: | ---: |
| `validate` | -26.8% | 1,224,876 -> 384,079 | 384 -> 328 |
| `export` | -7.7% | 1,376,667 -> 889,409 | 2,396 -> 2,079 |
| `export --checkpoints` | -7.4% | 2,516,515 -> 1,509,199 | 3,095 -> 2,604 |
| Serial `export` | -7.1% | 1,376,290 -> 889,325 | 2,093 -> 2,053 |
| Serial `export --checkpoints` | -6.8% | 2,516,015 -> 1,509,082 | 2,660 -> 2,568 |

Separate `perf record -e cycles:u -F 1601 --call-graph dwarf,8192`
profiles counted stacks containing each symbol across all threads.
Inclusive shares overlap. In baseline validation, 36% of 2,965 symbolized
stacks included the RPC sink and 27% included the Mermaid decompressor.
In the baseline checkpoint export, 44% of 7,893 stacks included the
table writer's batch flush and 34% included the Parquet Arrow writer.
The latter appeared in 36% of the 6,644 candidate checkpoint stacks.

- The validator in this measurement checked ordinary field windows with
  the same exact-consumption and finite-value rules as a full decode.
  It skipped staging raw bytes, rendering discarded geometry and retaining
  completed field and movement rows. This remains the diagnostic path.
  The record callbacks and Parquet writers receive full rows.
- A packed field header, a short quantized vector or a known movement
  envelope can be read together when all required bits are present.
  Longer or incomplete forms keep the original cursor and error rules.
- Array walks reuse leaf paths and payloads. Between walks the sink trims
  storage above 2,048 slots or 256 bytes per path or payload. A separate
  cache holds at most 256 successful small float and object effect arrays.
  A cache hit requires identical bytes, bit count and kind. Group paths
  are borrowed through lookup and interned before the next block.
- File-backed ReplayData streams directly into the codec. The writer
  passes aligned 8,192-row buffers to Arrow and recycles them. These
  changes reduce overlap between large allocations while preserving
  the exact Parquet writes.

The output gate rejected a 4,096-row Rust batch even though it still
aligned to Parquet mini-batches. Field and checkpoint table hashes moved.
Staging rendered values inline reduced allocation counts but increased
validation CPU by 2.6% in five pairs. A separate trial bypassed some dense
column gathers inside parquet-rs. Its instruction reduction came without
a clear CPU gain and required a dependency fork. The shipped code keeps
the existing dependency and wire format.

### Python conversion on the same export

The input for each pair was the same 13.01 checkpoint export from
`b851b1aa`. Each tool ran in a fresh process using Python 3.13, PyArrow 27
and NumPy 2.5 on the shared Linux host. One warmup and five measured pairs
alternated the order of the baseline and the scripts at `ab7fcd37`.
CPU includes startup and all writes. Peak RSS comes from Linux `wait4`.
Output hashing ran after process exit.

| Workload | CPU seconds | CPU change | Peak RSS MiB | RSS change | Wall change |
| --- | ---: | ---: | ---: | ---: | ---: |
| `to_valplay_bundle` | 21.852 -> 12.307 | -43.6% | 445.9 -> 199.7 | -55.5% | -43.6% |
| `export_jsonl` fields | 13.058 -> 4.992 | -62.0% | 131.3 -> 130.7 | -0.5% | -61.1% |
| `export_jsonl` movement | 22.076 -> 7.963 | -63.9% | 113.7 -> 120.2 | +5.7% | -63.4% |
| `export_jsonl` checkpoint fields | 4.134 -> 1.739 | -57.4% | 127.2 -> 122.7 | -3.5% | -56.8% |
| `extract_rounds` | 0.509 -> 0.431 | -15.3% | 152.0 -> 144.1 | -5.2% | -15.0% |
| `extract_match_observations` | 1.553 -> 0.826 | -46.8% | 190.1 -> 177.6 | -6.6% | -46.5% |
| `section_timeline` | 4.487 -> 3.083 | -31.2% | 282.8 -> 171.9 | -39.2% | -31.9% |
| `extract_section_observations` | 4.046 -> 3.025 | -25.1% | 282.9 -> 162.1 | -42.7% | -25.1% |
| `extract_healing_observations` | 2.856 -> 2.362 | -17.2% | 320.1 -> 172.2 | -46.2% | -16.9% |
| `extract_player_effects` | 4.484 -> 1.894 | -57.9% | 221.8 -> 154.5 | -30.1% | -57.7% |

All three bundle files and JSONL for every table matched byte for byte.
Some extractors record hashes of the scripts that generated the output.
For those, each digest was checked against the corresponding source and
only its quoted value was masked for the byte comparison. The final bundle
summary matched. Verbose progress messages changed with the grouping pass.

- The bundle scans packet keys first, keeping each packet together across
  batch boundaries. Out-of-order input retains the full grouping fallback.
  A single large packet can still exceed the normal working set.
- The section, healing, input and effect CLIs can spill encoded arrays to
  temporary files. This reduces retained Python objects but needs space
  for the staged arrays alongside the atomic output. Library callers that
  request a full document still receive the complete lists in memory.
- [JSONL](JSONL.md) trades extra Arrow buffers for fewer Python calls.
  On small tables startup can dominate. Events took 0.310 -> 0.316 CPU
  seconds. The largest relative RSS increase was on `checkpoint_net_guids`
  (100.9 -> 118.9 MiB). In five additional pairs, setting
  `--batch-size 1024` on the new writer lowered that peak from 118.8 to
  104.8 MiB for 3.1% more CPU. The same setting lowered the peak for
  `checkpoint_guid_entries` from 116.8 to 100.8 MiB for 1.9% more CPU.

Running 25 Python commands on the largest replay in each of the 29
builds gave 725 more pairs. The output checks passed on 722 pairs.
On 12.10, 12.11 and 13.00 the kill extractor returned the same refusal
and diagnostics. Bundle, fields JSONL and movement JSONL used less CPU
on all 29 inputs, with paired median changes of -42.2%, -62.1% and
-63.8%. Movement JSONL used more peak RSS in every pair (+10.0% median).
Events and partials JSONL took 1.7% and 0.9% more CPU respectively.

### Sequential export and conversion

Each run on `13.01` started with `export --checkpoints`, then wrote
a full bundle and separate fields and movement JSONL files in sequence.
CPU and wall time are the totals for the four commands. Peak RSS is the
largest child peak. Verification of all files ran outside the timing.
One warmup preceded six measured runs per configuration, covering all six
orders of the three configurations.

| Configuration | CPU seconds | Peak RSS MiB | Wall seconds |
| --- | ---: | ---: | ---: |
| `b851b1aa` | 61.809 | 440.3 | 59.223 |
| Updated Rust and Python | 29.980 | 200.0 | 27.379 |
| Updated tools with the Arrow system pool | 30.023 | 147.6 | 27.509 |

With the default allocator, the paired reductions were 51.5% CPU, 54.5%
peak RSS and 53.7% wall time. Switching the updated Python commands from
this Linux wheel's default mimalloc to the system pool cut another 26.3%
off the peak at a 0.6% CPU cost. A POSIX shell can select the system
pool for a single command on an existing `match-export` directory.

```sh
ARROW_DEFAULT_MEMORY_POOL=system python tools/export_jsonl.py \
  --export match-export --table movement --out movement.jsonl
```

On the largest replay in each build, the same setting reduced peak RSS
in all 145 pairs across five workloads. These were bundle, timeline and
JSONL for fields, movement and checkpoint net GUIDs. Per-command median
RSS fell by 24.0% to 27.6%. Paired CPU changes ranged from -1.0% to
+1.6%. The tools leave the allocator to the caller. In [eight further
pairs](#python-tooling-follow-up) pinned to one core, the system pool
cost 2.2% to 14.1% more CPU. The PyArrow 15 wheel in the compatibility
test used jemalloc by default.

Allow space for temporary files when using the streaming extractors.
At the atomic rename, the reference `section_timeline` run still had a
42.6 MiB temporary file open alongside its 45.6 MiB JSON output. With
`extract_input_events --include-events` both were about 10.2 MiB. These
are logical file sizes before replacing any previous result. The Python
temporary directory and the output can live on different filesystems.

### Corpus checks and the cost of PR 104's extra rows

Across 1,073 replays on 29 builds, `validate` matched after removing
the elapsed-time line. One checkpoint pair per replay matched all
13 Parquet files by length and SHA-256, the normalized manifest and
191 counters. Each side wrote 38,535,312,048 Parquet bytes in total.
A separate serial checkpoint export matched each pair.
The baseline always ran first in this single-pair check. Across the
1,073 pairs, median CPU fell by 7.0% and peak RSS by 8.9%. Use the
repeated, alternating measurements above for timing comparisons.

The coverage check distinguished rows carrying a checksum from rows
that gained a typed value. Comparing `9f6083ac` (PR 104's parent) with
`b851b1aa` gave the following counts across main and checkpoint fields.

| Coverage | Rows |
| --- | ---: |
| Carry one of 154 added checksum mappings | 62,238,425 |
| Already typed in the parent | 56,079,183 |
| Gained a typed value | 6,159,242 |
| Children in the four expanded array families | 2,439,042 |
| Children added across those families | 2,163,204 |

Independent decoders checked every mapped value and route child.
The type generator recovered all 154 mappings from export declarations.
Emitted field rows carried 142 of them. The remaining 12 had no values
to compare. Substituting only the earlier checksum table in
`b851b1aa` left 4,056,588 cells raw. Name, alias, handle and scoped
lookups remained in effect. Restoring those mappings added 3.3 MiB
across the two field tables for the whole corpus.

An isolated build of `b851b1aa` also let us disable those four route
families (including previously supported children) and select either
checksum table in the same binary. With one warmup and four balanced
measurement rounds, restoring both features on `13.01` added 0.078%
to retired user instructions in `validate` and 0.090% in serial
checkpoint export. These differences isolate the two features within
one build. The comparison with PR 104's parent includes other code
changes. The shipping CLI has no such switches.

## Whole-codebase passes (#107-#109)

These figures come from the pull requests and were not measured again here.
Each compares a pull request with its own base, so they do not add up.

**#107, recovered readers.** No CPU, time or memory comparison was recorded.
The output check covered all 1,073 replays: 13,527 of 13,949 checkpoint-export
Parquet files were byte-identical to `266b6a77`, and the other 422 differed only
in the `value_str` of newly typed movement rows (25,383 main, 132 checkpoint).

**#108, Rust.** `0185fb11` -> `8f4d9c51` on the 13.01 reference replay, one CPU,
medians of 11 alternating pairs.

| Workload | Wall | CPU | Peak RSS |
| --- | ---: | ---: | ---: |
| `validate` | -9.19% | -8.96% | -1.54% |
| `export` | -6.58% | -5.40% | -0.75% |
| `export --checkpoints` | -5.39% | -5.35% | -0.14% |
| `export --checkpoints --low-resource` | -2.73% | -2.74% | -2.31% |
| Movement wire records | -5.11% | -5.12% | -2.70% |
| Diagnostics with payloads | -11.81% | -11.81% | -6.83% |

Across the 1,073 replays, 40,774 Parquet files, 4,292 normalized manifests and
665,260 counter values matched the base in six modes.

**#109, Python.** Against `0185fb11`. The host, replay set and run order were not
recorded, so use these to rank the tools rather than to predict a run.

| Set | CPU | Wall | Peak RSS |
| --- | ---: | ---: | ---: |
| 15 workflows, 180 pairs | -20.4% | -12.1% | -25.6% |
| 5 checks over many exports | -50.4% | -70.5% | -70.5% |

The largest CPU drops were one `check_entry_survival` workload (-91.9%),
`extract_blinds` (-48.3%), `extract_ability_resources` (-45.4%) and
`extract_lives` (-36.6%). All 755 output pairs matched.

## Python tooling follow-up

Measured on the 13.01 reference replay's export (Python 3.13, one shared
24-core Linux host). Outputs were compared by SHA-256.

**Arrow allocator choice.** `export_jsonl.py` on
`fields`, two runs of each setting on each of three pinned cores:

| Setting | CPU seconds | Peak RSS MiB |
| --- | ---: | ---: |
| mimalloc (this wheel's default) | 5.83-6.02 | 145-147 |
| mimalloc, `MIMALLOC_PURGE_DELAY=0` | 6.87-6.99 | 120 |
| The same with `MIMALLOC_ARENA_EAGER_COMMIT=0` | 7.07-7.22 | 101 |
| `ARROW_DEFAULT_MEMORY_POOL=system` | 6.51-6.60 | 101 |

Instructions differ by 0.6% and output bytes do not. Eight further pairs on one
core gave the system pool +2.2% to +14.1% CPU. Unpinned runs on the same host
had shown -7% to 0%, so compare allocators only on a pinned core.

**Rejected in `export_jsonl.py`**, each with identical output:

| Experiment | Result |
| --- | --- |
| Fold the JSON key text into the value tokens | CPU +8% to +12% |
| 1,024-row or 512-row blocks | CPU +12% to +32% |
| No float dictionary | CPU +30% (4% of the values are distinct) |
| Check for non-finite values only on failure | instructions -3.1% on `movement`, +0.2% on `fields` |

**Counting non-finite values in the bundle.** A text scan of each written block
added 1.4% instructions. Encoding with `allow_nan=False` and counting only when
that raises adds none that can be measured.

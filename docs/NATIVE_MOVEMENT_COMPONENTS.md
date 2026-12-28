# Native movement component envelopes

`ComponentDataStream` is a signed 32-bit byte count, exactly that many payload
bytes, and one unused-bit-count byte. The payload's logical bit length is
`8 * byteCount - unusedBits`. The count must be nonnegative, unused bits must be
between zero and seven, and an empty byte array requires zero unused bits.
The decoder requires an exact outer length and borrows a window only after
checking it against the RPC. It allocates no buffer from the declared count.

A supported nonempty payload has four parts.

1. Movement magic `0x52`, moves under wrapping three-bit markers, and an explicit
   zero marker. A short remainder does not substitute for this terminator.
2. A 16-bit absolute input end position, measured from the payload's first bit.
3. Input header `0xA3` and its body, ending exactly at that declared position.
4. Optional discrepancy header `0xA4` and its body, ending at the logical payload
   boundary. No discrepancy header is required when the input ends there.

The reference calls these components *input* and *discrepancy*. The
[decoder](../crates/vrf-movement/src/rpc.rs) recognizes their header-only
forms. A nonempty body or an unknown header increments both component
and movement errors. The sink retains the **entire original RPC payload**
along with any decoded movement prefix and its provenance. A later
framed component or update can still decode. Unused high bits may be
nonzero because they lie outside the logical window.

## Evidence and scope

The pinned reference is
[`ComponentDataStream.cs` at `fbf24b62`](https://github.com/michel-giehl/ValorantReplayParser/blob/fbf24b62c5a8b8b7a64df71b4cbaaf0a651ce5b8/src/Replay.Valorant/Movement/ComponentDataStream.cs).
Its layout was checked against six public replay fixtures, through the actual
transform and RPC dispatch path. An observation pass cloned each component
reader, checked the native envelope and logical boundaries, and compared its
move count with the unchanged decoder. It did not alter the production cursor.

| Public build | Component streams | Moves | Optional A4 present | A4 absent |
|---|---:|---:|---:|---:|
| 12.05 | 1,831,572 | 1,844,387 | 1,815,504 | 16,068 |
| 12.08 | 1,746,674 | 1,757,418 | 1,742,627 | 4,047 |
| 12.09 | 2,616,931 | 2,634,029 | 2,189,286 | 427,645 |
| 12.10 | 8,853 | 8,907 | 8,853 | 0 |
| 12.11 | 2,949 | 3,001 | 2,949 | 0 |
| 13.00 | 4,946 | 4,991 | 4,946 | 0 |
| Total | 6,211,925 | 6,252,733 | 5,764,165 | 447,760 |

Every component had an exact native envelope, a zero movement terminator and a
header-only A3 input component. Every present A4 component was header-only.
There were zero native structural failures and zero per-component move-count
differences. Original input SHA-256 values remained unchanged.

These counts cover only the main stream. The observer reused the Rust
movement value decoder. See the [numerical comparison](MOVEMENT_COMPARISON.md)
for an independent check and [public validation](#post-fix-public-validation)
for the export results. The reference caps components at 16 moves and
8,192 payload bytes. Rust does not infer either wire limit from that
policy. A regression test exercises 20 moves.

## Why the earlier interpretation appeared to work

For the observed byte counts below 65,536, a `u16` read takes the low half of
the native count. Its zero high half was mistaken for a `movementBitCount`.
The movement start therefore happened to align, but the apparent envelope ended
16 bits before the real byte array ended. The supposed 24-bit outer trailer
combined the final 16 payload bits with the unused-bit-count byte.

The old `remaining <= 31` shortcut then stopped before reading the actual
terminator and A3/A4 headers. The native logical remainder after the last move
was 27 bits with A3 alone or 35 bits with A3 and A4. Accepting these fields as
opaque tails could report success for malformed or unrepresented data, which
prevented the sink's raw-RPC fallback from running.

Of ten synthetic cases, the old decoder and the reference both accepted
A3 alone and A3 with A4. The old decoder missed seven errors caught by
the reference. These involved a negative byte count, eight unused bits,
a missing zero terminator, an invalid input boundary, unknown A3 or A4
magic or an extra outer byte. The remaining case, an empty native array,
is valid in both the reference and the current decoder. It did not occur
in these six inputs.

## Counter and source API migration

[0.6.0](../CHANGELOG.md#060) changed `RpcDecodeResult`, export statistics,
summary lines and manifest quality keys. `MovementRecord` and Parquet
schemas were unchanged. The native decoder can reject an outer envelope
before emitting any moves. If a later body is unknown, it retains the
decoded prefix in arrival order and preserves the complete raw RPC.

For callers upgrading from 0.5.x, remove these `RpcDecodeResult` fields.

```text
sized_section_tails             sized_section_tail_bits
open_section_tails              open_section_tail_bits
sized_section_trailers          sized_section_trailer_bits
envelope_trailer_streams        envelope_trailer_bits
```

The removed summary and manifest fields used the `movement_` prefix,
except `envelope_trailer_streams`, whose published key was
`movement_envelope_trailers`. Python summary keys for checkpoints add `cp_`.
The manifest keeps the same names as main inside `quality.checkpoints.sink`.
There is no numerical conversion from those fields to native component counts.

In the following table `RpcDecodeResult` uses the names shown. Manifest
keys and `ExportStats` fields add `movement_` to each name.

| Field | Meaning |
|---|---|
| `component_streams` | Component decodes attempted with a known character GUID |
| `component_complete` | Attempts that consume the complete supported logical layout |
| `component_errors` | Failed component attempts, also included in `error_count` |
| `component_empty` | Complete native arrays with zero byte count and zero unused bits |
| `component_envelopes` | Valid outer length and unused-bit count, even if inner parsing fails |
| `component_payload_bytes` | Total payload bytes within validated envelopes |
| `component_unused_bits` | Total declared unused high bits in validated envelopes |
| `component_input_headers` | Recognized A3 headers, including headers before a body error |
| `component_discrepancy_headers` | Recognized optional A4 headers, including headers before a body error |

`component_streams = component_complete + component_errors`. An orphaned
component has no usable character GUID. A zero GUID refers to no object.
Each orphan contributes one loss to `error_count` without a component attempt.
Each nonempty RPC needs a final zero property handle. A missing terminator
preserves the prefix and the full raw row even if the last property was whole.

`vrf_movement::RpcDecodeReport::decode` and `decode_raw` keep counts through
a hard outer framing error. The original free functions still return `Err`
in that case. The sink adds the prefix counts and one loss for the hard
error. Earlier soft errors, skipped properties and component attempts remain
visible in both main and checkpoint counters.

The Reader can count moves without retaining samples. Set
`ReadOptions::with_movement_rows(false)` and inspect each packet's
`movement_count`. RPC validation, error handling, failed raw fields and
the pass totals remain the same. See [movement source identities](RUST_API.md#movement-source-identities)
for the interaction with optional wire fields.

A separate historical 29-build scan of 1,073 main streams observed 243,883,381 nonempty RPCs.
All had their own zero handle with no trailing bits, one updates array, and
no orphaned or null-character components. Of 2,044,491,863 complete component
streams, 1,991,225,561 had an A4 header. The sum of 2,053,362,565 decoded
moves agreed with reader callback counts in every replay. All observed moves
used variant 1. The synthetic variant 0 skips its additional packed-angle
word, including when capturing the six extra `MovementWire` fields.

`MovementError` gained `NegativeComponentByteCount`, `ComponentLengthMismatch`,
`InvalidUnusedBitCount`, `InvalidInputBoundary`, `UnknownComponentMagic` and
`UnparsedComponentBody`. Exhaustive matches must add these variants. The
existing `TruncatedComponentHeader` now refers to the 32-bit byte count.

Both summaries print `Movement components`, `Component envelopes` and
`Component headers`. Python guards use [the shared counter contract](../tools/summary_counters.py)
to reject obsolete keys and inconsistent partitions. `check_export_baseline.py`
rejects obsolete main or checkpoint counters even when a missing replay
would otherwise cause a skip. `check_baseline_schemas.py` checks the
committed files. `benchmark_resources.py` also requires the native
counter contract.

The older 13.01 export baselines recorded six of the eight removed
counters per pass. Remeasuring the original input replaced them with
nine native counters. The main stream contained 1,837,580 complete
nonempty components with A3 headers, 1,832,454 of them with A4. No
components occurred in the checkpoint pass. To update another baseline,
export its input again and review the counters and tables before using
`--update`. See [0.6.0 revalidation](BUILD_VERIFICATION.md#060-revalidation)
for the separate corpus run.

## Focused verification

The decoder regressions are generated from independent test bit writers and
exercise malformed count/length/unused-bit fields, movement termination,
input boundaries, unknown headers and bodies, recovery of subsequent updates,
empty native arrays, nonzero unused high bits, optional A4, both move variants,
and more than 16 moves. Sink tests assert full raw RPC bytes and bit lengths
alongside retained movement prefixes and provenance for unknown bodies.

```sh
cargo +1.86.0 test -p vrf-movement --locked
cargo +1.86.0 test -p vrfkit --no-default-features --locked
python -W error -m unittest discover -b -s tools/tests -p 'test_*.py'
python -W error tools/check_baseline_schemas.py
```

A zero error count alone is not evidence that decoded values are correct.

## Post-fix public validation

The original native-envelope validation ran twice on six fixed public
inputs with the same Rust 1.86.0 release binary. Both executions found
all 78 Parquet files byte-identical to the accepted pre-change export.
The allowed manifest changes were elapsed time and the replacement of
eight old keys by nine native counters per sink.

A fresh [build audit](BUILD_VERIFICATION.md) at `cb96bd5b` reproduced
each main-stream component count, A3 and A4 total and movement row count
in the table above. All 76 checkpoints and all 1,958,155 scored main
blocks passed. The field and RPC totals below belong to their respective
parser versions.

| Six public inputs | Original native-envelope validation | `cb96bd5b` |
|---|---:|---:|
| Main fields | 4,207,888 | 4,217,047 |
| Checkpoint fields | 1,142,904 | 1,147,008 |
| Main movement rows | 6,252,733 | 6,252,733 |
| Typed values compared with raw bits | 60,169 | 60,367 |
| Unresolved main RPC payloads preserved | 22,561 | 21,187 |

Both audits recorded zero typed mismatches, width failures, RPC loss
and movement errors. The fresh check used the Rust parser and Python
audit tools. The earlier [reference-parser comparison](MOVEMENT_COMPARISON.md)
remains separate, as does the original byte comparison.

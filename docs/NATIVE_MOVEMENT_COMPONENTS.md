# Native movement component envelopes

`ComponentDataStream` is a signed 32-bit byte count, exactly that many payload
bytes, and one unused-bit-count byte. The payload's logical bit length is
`8 * byteCount - unusedBits`. The count must be nonnegative, unused bits must be
between zero and seven, and an empty byte array requires zero unused bits.
The complete outer field must be consumed. No allocation is based on the count:
the decoder borrows a window only after checking its length against the RPC.

For a nonempty payload, the supported logical layout is:

1. Movement magic `0x52`, moves under wrapping three-bit markers, and an explicit
   zero marker. A short remainder does not substitute for this terminator.
2. A 16-bit absolute input end position, measured from the payload's first bit.
3. Input header `0xA3` and its body, ending exactly at that declared position.
4. Optional discrepancy header `0xA4` and its body, ending at the logical payload
   boundary. No discrepancy header is required when the input ends there.

The names *input* and *discrepancy* follow the reference source. Only their
header-only forms are currently decoded. A nonempty body or an unknown header
remains unresolved: it increments the component and movement error counters,
and the sink preserves the **entire original RPC payload**. Successfully
decoded movement prefixes and their provenance remain available. A failed
component does not prevent a following framed component or update from decoding.
Unused high bits are outside the logical window; their values need not be zero.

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

This observation covers the main stream of these six files; it skipped
checkpoints and did not remeasure the private corpus. It reused Rust's movement
value decoder, so it establishes structural and count evidence, **not an
independent numeric-value comparison**. It does not claim production
before/after Parquet parity; that is the separate
[post-fix public validation](#post-fix-public-validation) below.
The reference implementation's limits of 16 moves and 8,192 payload bytes are
policy limits, not established wire bounds, and are not imposed here. The
20-move synthetic regression remains supported.

Ten independently generated synthetic cases were also evaluated by the old
Rust decoder and the pinned reference implementation. Both accepted the two
valid nonempty forms (A3 alone and A3 with A4). The old Rust decoder incorrectly
reported zero errors for seven cases refused by the reference: negative byte
count, unused-bit count eight, missing zero terminator, invalid input end,
unknown A3 magic, unknown A4 magic, and an extra outer byte. An empty native
array was accepted by the reference and is now accepted by Rust; this form was
not observed in the six replay fixtures. No synthetic bytes came from a replay.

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

The formerly synthetic direct/u16-sized alternatives had no replay evidence.
Their tests now explicitly assert refusal, preserving coverage of every former
test shape. They are not accepted as speculative fallback grammars.

## Counter and source API migration

`MovementRecord` and the Parquet schemas stay unchanged. Successfully decoded
movement prefixes keep their arrival order. Correctly rejecting an invalid
outer envelope can emit fewer moves than the earlier decoder; a later unknown
body retains its decoded prefix and the complete raw RPC. The change affects
`RpcDecodeResult`, export statistics, human-readable summary lines and manifest
quality keys. Consumers that construct or match these Rust types must update
their source.

The following eight `RpcDecodeResult` fields are removed:

```text
sized_section_tails             sized_section_tail_bits
open_section_tails              open_section_tail_bits
sized_section_trailers          sized_section_trailer_bits
envelope_trailer_streams        envelope_trailer_bits
```

The removed summary/manifest fields have the corresponding `movement_` prefix,
except `envelope_trailer_streams`, whose published key was
`movement_envelope_trailers`. Checkpoint summary keys add `cp_`; the checkpoint
manifest uses the same unprefixed keys inside `quality.checkpoints.sink`.
There is no numerical conversion from those fields to native component counts.

The replacement fields are listed below. Manifest keys and `ExportStats` fields
add `movement_` to each name; `RpcDecodeResult` uses the names shown.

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

A 29-build scan of 1,073 main streams observed 243,883,381 nonempty RPCs.
All had their own zero handle with no trailing bits, one updates array, and
no orphaned or null-character components. Of 2,044,491,863 complete component
streams, 1,991,225,561 had an A4 header. The sum of 2,053,362,565 decoded
moves agreed with reader callback counts in every replay. All observed moves
used variant 1. The synthetic variant 0 skips its additional packed-angle
word, including when capturing the six extra `MovementWire` fields.

`MovementError` adds `NegativeComponentByteCount`, `ComponentLengthMismatch`,
`InvalidUnusedBitCount`, `InvalidInputBoundary`, `UnknownComponentMagic` and
`UnparsedComponentBody`. Exhaustive matches must add these variants. The
existing `TruncatedComponentHeader` now refers to the 32-bit byte count.

The main and checkpoint summaries replace the tail/trailer lines with
`Movement components`, `Component envelopes` and `Component headers`. Python
guards share the new contract in `tools/summary_counters.py`; missing counters,
impossible partitions, impossible header counts and obsolete names fail.

Historical reports remain byte for byte unchanged. `check_export_baseline.py`
refuses an obsolete baseline (a tail/trailer key in its main or checkpoint
counters) with a nonzero exit **before** a missing replay can turn the run into
a skip, and `check_baseline_schemas.py` refuses one in the tree. To replace
one, genuinely export its original input and review the resulting changes
before using `--update`; never fill in new values from the old trailer numbers.
`benchmark_resources.py` likewise refuses an obsolete movement counter contract
and does not normalize unequal counter contracts into equivalent benchmark
work.

The committed 13.01 export and checkpoint baselines (`*_02d4d478.json`) were
remeasured that way with the 0.6.0 decoder. Every Parquet file kept its rows,
bytes and SHA-256 and every surviving counter its value; the six main (and six
checkpoint) tail/trailer keys were replaced by the nine native counters per
pass. On that replay the main stream has 1,837,580 attempted components, all
complete and validated with an input header, 0 errors, 0 empty, 64,291,646
payload bytes, 6,837,740 unused bits and 1,832,454 discrepancy headers; the
checkpoint pass has none. The old `Envelope trailers` line counted the same
1,837,580 streams with 24 bits each; those bits are not a native quantity and
were not converted.

Removing published manifest keys and summary lines is a CLI output breaking
change, so this migration ships in 0.6.0, a minor version bump from 0.5.x.
The decoder itself was also run on the private corpus, see
[0.6.0 revalidation](BUILD_VERIFICATION.md#060-revalidation).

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

A release CLI built with Rust 1.86.0 was frozen before validation:

- Executable SHA-256:
  `e6b855ed2ea154260a30bca8606eefa15454e1b76cecca09a0e886e07d096a69`.
- Parser source fingerprint:
  `0fc5b7c26fece8aab301d8f3da56b5831255833c2483dd92722cbd4e0ad312f4`.

All six fixed public inputs (12.05, 12.08, 12.09, 12.10, 12.11 and 13.00)
passed the common validation and checkpoint-enabled export audit. The
complete report records 76
checkpoints, 1,958,155 scored main blocks and 60,169 independent typed/raw value
comparisons, with zero mismatches or width failures. The outputs contain
4,207,888 main field rows, 1,142,904 checkpoint field rows and 6,252,733 movement
rows. All 22,561 unresolved main RPC payloads remain preserved; RPC loss and
movement error counters are zero.

All **78 Parquet files are byte-identical** to the prior accepted combined
export. The recursive
comparison permits only the eight old counter removals and nine new counter
additions in the two sink scopes, plus a finite, nonnegative top-level
`elapsed_ms` change. No other manifest difference occurred. The new main
component counters also agree with the separate wire-observation counts; all
non-movement common-audit counts are unchanged.

The first discovery attempt covered only the three `.vrf` fixtures because the
corpus scanner does not discover `.replay` names. The complete rerun used read-only `.vrf`
symlinks resolving to all six original inputs; their filenames and bytes were
not modified. Source, executable, harness and input hashes remained stable.

The independent code review
includes the generated end-to-end Reader raw-preservation regression and a
mutation that removes the A3 body-completion guard and reproduces the failure.
A separate public-output review
independently checks all remaining manifest values and types, every unchanged
non-movement counter, the 78 table hash/size records and the source/harness chain.
It reviews the byte-comparison harness and retained evidence without claiming
a second read of every large Parquet file.
The numerical full-match reference comparison documented in
[MOVEMENT_COMPARISON.md](MOVEMENT_COMPARISON.md) was executed before this native
correction. These fresh post-fix exports establish exact Parquet parity with
the accepted output, rather than claiming that the reference parser was rerun.
No private replay, performance improvement or whole-format reconstruction
claim follows from these results.

## Second public execution

A second six-public execution
again validates all 76 checkpoints, 1,958,155 scored main blocks and 60,169
independent typed/raw comparisons. It freshly compares all 78 Parquet files
byte for byte with the previously accepted output and finds no unexplained
manifest differences. All 22,561 unresolved main RPCs remain preserved, with
zero RPC loss or movement errors. The real fixtures contain header-only A3/A4
components; unsupported bodies are tested using generated inputs.

This execution reuses the same frozen executable after comparing all 151
recorded parser-source files to the source tree of the time. It is not a new
binary build. The pre-native baseline exports are also reused
without rewriting their commit attribution. Performance, private-corpus validation and a new
full-match reference-parser execution are outside this correctness check.

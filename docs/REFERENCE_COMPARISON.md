# Interpreting reference-parser comparisons

`tools/compare_with_csharp.py` compares exports of the **same input replay**.
It reports differences in metadata, field/RPC coverage and sampled movement
values. A successful exit means the comparison observed overlapping field
coverage; it does not mean every compared value matched or either parser is
complete. Keep the report and both exports private when the input is private.

```bash
python tools/compare_with_csharp.py reference-export match-export --out comparison.txt
```

## Integration contracts at the pinned revision

The reference for this comparison is ValorantReplayParser
[`fbf24b62c5a8b8b7a64df71b4cbaaf0a651ce5b8`](https://github.com/michel-giehl/ValorantReplayParser/tree/fbf24b62c5a8b8b7a64df71b4cbaaf0a651ce5b8),
the revision used for the measurements below. The vrfkit column describes
the current checkout. Use the recorded revision when reproducing a result.

| Contract | vrfkit | ValorantReplayParser at the pinned source |
| --- | --- | --- |
| Library integration | Rust 1.86, borrowed `ReplayReader` callbacks; source dependency with default features disabled removes the Parquet writer graph. | .NET 10, synchronous `IReplayEventSink` and a detached read result. The pinned [README](https://github.com/michel-giehl/ValorantReplayParser/blob/fbf24b62c5a8b8b7a64df71b4cbaaf0a651ce5b8/README.md) documents an experimental NuGet package and an unreleased event-project migration. |
| Input ownership | `read_path` uses seekable chunk input; `read(&bytes, ...)` borrows a supplied snapshot. Large payloads and parser/consumer state still cost memory. | The [base archive stream constructor](https://github.com/michel-giehl/ValorantReplayParser/blob/fbf24b62c5a8b8b7a64df71b4cbaaf0a651ce5b8/src/Replay.Encoding/Archives/ByteArchiveReader.cs) buffers the remaining input. This is an input contract, not a measured whole-process RSS comparison. |
| CLI data product | `export` writes Parquet tables and a manifest. `gameplay --json` writes a main-stream match summary. The separate JSONL converter preserves selected table cells. | The [JSON export runner](https://github.com/michel-giehl/ValorantReplayParser/blob/fbf24b62c5a8b8b7a64df71b4cbaaf0a651ce5b8/src/CliReader/JsonExport/ReplayExportRunner.cs) opts into enrichment and writes NDJSON plus a manifest. The event schema and vrfkit's table JSONL envelopes are different formats. |
| Container Event chunks and checkpoints | Native Event chunks are exposed and exported; checkpoint tables require `export --checkpoints`. The Reader skips checkpoints by default and exposes independent snapshot callbacks through opt-in `ReadOptions`. | The [chunk dispatcher](https://github.com/michel-giehl/ValorantReplayParser/blob/fbf24b62c5a8b8b7a64df71b4cbaaf0a651ce5b8/src/Replay.Unreal/Chunks/ReplayChunkDispatcher.cs) skips both chunk kinds. Its native parser events are a different concept from these container Event chunks. |
| Gameplay layer | The match summary joins roster, rounds, spike custody, native deaths and rewards. Optional helpers expose individual observations. `MainIdentityTimeline` can associate main-stream movement with evidence-qualified controller/body lifetimes, retaining explicit null, unresolved and ambiguous states. Account identity and kill credit need separate evidence. Python tools provide additional joins. | The optional [event enricher](https://github.com/michel-giehl/ValorantReplayParser/blob/fbf24b62c5a8b8b7a64df71b4cbaaf0a651ce5b8/src/Replay.Valorant.Events/ValorantEventEnricher.cs) adds movement, shots, flashes, nearsights, walls, footsteps, crosshair, phase and ownership observations. Its [phase projection](https://github.com/michel-giehl/ValorantReplayParser/blob/fbf24b62c5a8b8b7a64df71b4cbaaf0a651ce5b8/src/Replay.Valorant.Events/Rounds/ValorantRoundPhaseChanged.cs) uses named RPCs. Deferred enrichers flush after a successful read. |
| Preservation and counting | Available raw field windows remain beside the typed overlay; unknown whole payloads can be retained. Nullable raw cells, synthesized children, successful movement output and explicit failure counters limit reconstruction. | Typed descriptors expose decoded-property state and selected speculative decoders have raw fallback. The [manifest contract](https://github.com/michel-giehl/ValorantReplayParser/blob/fbf24b62c5a8b8b7a64df71b4cbaaf0a651ce5b8/src/CliReader/JsonExport/ReplayExportManifestWriter.cs) says its default export omits undecoded groups and empty decoded shells, and emits the latest move per remote-character update. |

Use [the adoption guide](ADOPTION.md) to choose a vrfkit entry point and
[Gameplay API](GAMEPLAY_API.md) for its exact observation scope. Neither
implementation's successful read establishes full game semantics. Both expose
provisional callbacks before completion, so a consumer owns its publication
policy. Different defaults, native-event terminology and movement row counts
must be reconciled before comparing coverage or work.

No speed superiority follows from this source comparison. vrfkit's profiling
and input-path reports measure named builds and replay inputs independently;
they are not matched-work performance measurements against the reference.

## Count units must agree

The C# manifest's `stats.bunch_count` and `stats.packets_with_bunches` measure
different things: a single packet can contain multiple bunches. The report's
**Bunches** row compares `bunch_count` with vrfkit's `bunch_count`. If the C#
manifest lacks that counter, the report shows `?`; packets containing bunches
cannot substitute for a missing bunch count. A measured zero remains zero.

Both counters are independently emitted by the reference parser's
[schema-v9 manifest writer](https://github.com/michel-giehl/ValorantReplayParser/blob/fbf24b62c5a8b8b7a64df71b4cbaaf0a651ce5b8/src/CliReader/JsonExport/ReplayExportManifestWriter.cs).
The regression fixture uses 8 packets containing 21 bunches to distinguish
the units. Those values are synthetic, not corpus measurements.

## Movement sample boundaries

When both exports contain the metadata, movement values are joined by
**packet ID, character GUID and movement timestamp**. Display time alone is
not a unique sample identity: several moves can share a packet or millisecond,
and the reference emits only the latest move per update. Joining the wrong
samples can manufacture position and velocity discrepancies.

Strong identities are reserved first. An unmatched strong identity is reported
as unmatched; it never falls back to a different move at a similar display
time. Multiple candidates are reported as ambiguous and excluded from numeric
comparison. All candidates for an ambiguous strong identity are also reserved
from legacy matching. The tool never chooses a row because its position or
velocity looks closest to the reference.

The Parquet read includes every sampled strong packet ID, regardless of its
display time. An exact identity outside the display-time window must remain
available; the window applies only to legacy joins. Synthetic regressions
exercise earlier and later display times, a maximum unsigned 64-bit packet ID,
and ambiguous identity rows that must not be reassigned to a legacy sample.

Older exports without the identity metadata use display timestamp and
character GUID, first exactly, then within one millisecond. The Parquet read
window includes both margins, so the earliest sampled C# row can match a Rust
row one millisecond earlier. The lower bound is clamped to zero because the
Parquet display timestamp is unsigned. Each Rust row is consumed at most once.
Ambiguous legacy candidates, including two neighbors around a missing exact
time, are also excluded instead of silently paired in file order.

The boundary regression uses a synthetic C# timestamp of 100 ms and Rust
timestamp of 99 ms. It proves the advertised join tolerance works at the
sample boundary; it does not establish that this offset occurs in a real
replay.

### Observed comparison scope

The identity join was also exercised on three public fixtures using reference
revision `fbf24b62c5a8b8b7a64df71b4cbaaf0a651ce5b8` and vrfkit revision
`67c0a2d94fbcbeeefa56761f1bc13d9f6c829fb0`, with default C# enrichment and
main-pass Rust exports. No parser output was changed to obtain a match.

| Public build | Reference movement rows | Rust movement rows | Unique identity matches | Missing / ambiguous |
| --- | ---: | ---: | ---: | ---: |
| 12.10 | 8,853 | 8,907 | 8,853 | 0 / 0 |
| 12.11 | 2,949 | 3,001 | 2,949 | 0 / 0 |
| 13.00 | 4,946 | 4,991 | 4,946 | 0 / 0 |

Across these matched rows, the maximum absolute position difference was
0.00046875000043655746 in the exported coordinate units; yaw and pitch were
equal, and maximum velocity differences were at most
0.000048828125045474735. These are observed differences, not a claim that all
fields are exact or semantically correct. The report applies no guessed
numeric pass threshold. Unmatched additional Rust rows and other field
semantics are outside this value comparison.

Packet, bunch and actor-open/close counts also matched on these fixtures.
The `(group, field)` inventory compares serialized C# property names with
Rust wire field paths; aliases and nested representations require
investigation before naming a difference a missing decoder or lost value.

## Upstream revisions

The original reference was
[`2e4d3ad`](https://github.com/michel-giehl/ValorantReplayParser/commit/2e4d3aded2e892cda21e0a66c4b55c73b3b7a07f).
Subsequent comparisons informed these checks. Upstream descriptors alone
do not establish which values a replay actually carries.

| Reference through | What to compare |
|---|---|
| [`09a8e1e`](https://github.com/michel-giehl/ValorantReplayParser/commit/09a8e1e1d81c48840b8810f523f1595e539b7d55) | Round results, item slots, phases and [spike outcomes](DATA.md#spike-attempts-and-round-outcomes) depend on declaration and event ordering. |
| [`400f729`](https://github.com/michel-giehl/ValorantReplayParser/commit/400f7295964a7f6486378eac6decda3cefe42acb) | On 48 replays of 11.06–12.09 at `e9f79b4`, all 1,898,836 top-level damage and temporary-death parameter rows were named. That check could not validate the [unnamed handle fallback](OVERLAY_RESOLUTION.md#fail-closed-on-a-handle-conflict) across layout changes. |
| [`fbf24b6`](https://github.com/michel-giehl/ValorantReplayParser/commit/fbf24b62c5a8b8b7a64df71b4cbaaf0a651ce5b8) | The eleven 13.10 [published boundary cases](https://github.com/michel-giehl/ValorantReplayParser/blob/fbf24b62c5a8b8b7a64df71b4cbaaf0a651ce5b8/tests/Replay.Encoding.Tests/PayloadEncryption/ValorantSeededTransformTests.cs) agree with the local fixtures. Only five were independently checked with the local native integer reader. See the [damage comparison](BUILD_VERIFICATION.md#november-16-follow-up). |
| [`3e46cfa`](https://github.com/michel-giehl/ValorantReplayParser/commit/3e46cfa12c4bb811c1517c462293e08c3e07c186) | [Global 13.11](BUILD_VERIFICATION.md#1311-integration-run) added five published cases. |
| [`c125de3`](https://github.com/michel-giehl/ValorantReplayParser/commit/c125de3) | [China 13.11](BUILD_VERIFICATION.md#china-1311) has a distinct branch and six published cases. |

Recheck the event schema, movement selection and omitted groups when changing
reference versions. See [the expected damage difference](FOLLOWUP.md#the-damage-record-only-vrfkit-emits)
for the separate RPC comparison and its exit codes.

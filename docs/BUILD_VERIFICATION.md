# Common build verification

This document and its committed report retain measurements at the source
revisions named in each section. The 0.6.0 decoder and counter contract were
measured separately on the archived private corpus; see
[0.6.0 revalidation](#060-revalidation). The 13.01 export and checkpoint
baselines under `tools/baselines` (`*_02d4d478.json`) were remeasured with the
0.6.0 decoder and refreshed for the [integration branch](#1311-integration-run).
The `build_*.json` corpus baselines were rechecked with the
0.7.0 decoder: 12.10, 12.11, 13.00, 13.04, 13.05 and 13.06 match unchanged,
and 11.06-12.09, 13.01 and 13.08-13.10 were pinned new. `build_1302.json` was
not rechecked: its replay is not in the archived private corpus. 13.11 and
china-13.11 were pinned new with the 0.8.1 decoder: `build_1311.json` holds 49
13.11 replays and `build_china_1311.json` 5 china-13.11 replays, all at oracle
pass rate 100.000000 with zero malformed framing (`check_corpus_baseline.py
--update`, then the same script without it to confirm the match).
`metrics_builds.json` was not remeasured with either decoder.

All **1,018 unique available replays**, spanning **24 supported builds**, were
checked with parser commit `259ed10c7e0c9d87c852f80fab7535d38d2e187f`. The two
supplied roots held 1,074 paths; SHA-256 deduplication removed 56 copies.

All 1,018 pass ReplayData validation and checkpoint-enabled export. The oracle
passes **657,565,897/657,565,897** scored main blocks;
**24,015,541** checkpoint blocks were walked. Independent
Python comparisons match **13,387,751** observed values, with no
width failures or typed mismatches. All 24 builds contain positive main and
checkpoint decoding work. No run is counted as passing because it was skipped.

The all-counter acceptance rule gives **1,018/1,018 clean**. The audit command
exits **0**; its failure and `build_errors` lists are empty, and the executable
was unchanged at completion.

The [machine-readable report](../tools/fixtures/build_verification.json)
contains build aggregates, input hashes and the complete finding list.

| Build | Checked | Strictly clean | Scored main blocks | Checkpoint blocks | Values compared |
|---|---:|---:|---:|---:|---:|
| 11.06 | 3 | 3 | 1,983,592 | 73,760 | 38,742 |
| 11.07 | 3 | 3 | 1,987,726 | 72,553 | 40,654 |
| 11.08 | 3 | 3 | 1,969,145 | 76,440 | 45,996 |
| 11.09 | 3 | 3 | 2,158,062 | 78,172 | 41,271 |
| 11.10 | 3 | 3 | 1,839,369 | 67,573 | 47,289 |
| 11.11 | 3 | 3 | 2,205,209 | 83,268 | 48,123 |
| 12.00 | 3 | 3 | 2,031,069 | 77,828 | 37,752 |
| 12.01 | 3 | 3 | 1,905,287 | 72,795 | 38,374 |
| 12.02 | 3 | 3 | 2,027,973 | 77,588 | 59,482 |
| 12.03 | 3 | 3 | 1,944,438 | 74,386 | 40,751 |
| 12.04 | 3 | 3 | 2,425,410 | 86,588 | 58,200 |
| 12.05 | 3 | 3 | 1,886,622 | 69,916 | 51,263 |
| 12.06 | 3 | 3 | 1,642,411 | 58,280 | 45,476 |
| 12.07 | 3 | 3 | 1,934,113 | 77,802 | 38,249 |
| 12.08 | 3 | 3 | 1,977,496 | 69,130 | 38,100 |
| 12.09 | 3 | 3 | 2,170,389 | 74,575 | 40,455 |
| 12.10 | 1 | 1 | 13,680 | 1,501 | 175 |
| 12.11 | 1 | 1 | 6,506 | 1,363 | 112 |
| 13.00 | 1 | 1 | 8,860 | 1,343 | 123 |
| 13.01 | 215 | 215 | 136,874,459 | 4,999,774 | 2,763,537 |
| 13.02 | 205 | 205 | 141,928,372 | 5,117,150 | 2,923,122 |
| 13.04 | 108 | 108 | 67,440,898 | 2,474,063 | 1,357,848 |
| 13.05 | 401 | 401 | 253,658,021 | 9,310,150 | 5,085,060 |
| 13.06 | 38 | 38 | 25,546,790 | 919,543 | 547,597 |
| 13.08 | 3 | 2 | 2,113,274 | 80,615 | 38,141 |
| 13.09 | 5 | 5 | 2,046,446 | 69,917 | 56,720 |
| 13.10 | 28 | 28 | 13,908,176 | 513,867 | 421,297 |

In the historical 1,018-replay audit, preserved unresolved RPC payloads total
**5,589,152 main / 1,666 checkpoint**.
Their associated skipped-bit counters are
**11,054,801,711 main / 377,598 checkpoint**.
The separately reported RPC suffix counters are
**24,926,105 main / 0 checkpoint bits**.
These nonzero populations remain outside a claim of complete semantic decoding.

## 13.08

The first 13.08 supplement comes from a separate run on 2 replays, with
parser commit `f609c3a52fecd918f83951c467a3517eef2f3f39`. Its numbers are not
part of the 1,018-replay totals above. In the
[machine-readable report](../tools/fixtures/build_verification.json), the
top-level `provenance`, `executable_changed`, `build_errors` and `failures`
describe the 1,018-replay run. Each entry of `supplements` is a later run's
complete result for the builds it names. The top-level `builds` rows aggregate
the runs after confirming their input hashes do not overlap; the November 16
follow-up below contributes one additional 13.08 replay.

Both replays pass validation (oracle **1,539,679/1,539,679**) and
checkpoint-enabled export, with no transform, framing, field-stream, array or
typed-overlay failures, main or checkpoint. One replay fails the checkpoint
GUID cross-check, and the audit stops there for that replay: its table
measurements and the independent comparison are not in the report, so the
**19,975** values compared are the other replay's. Run separately on the
failing replay's export, `validate_type_evidence.validate(...,
compare_typed=True)` compares 25,238 values with no width failure or typed
mismatch.

The cross-check finds 2 of 25,861 indexed entries whose path differs from the
main stream's, and only in case. Both are net GUID 9901,
`/Engine/BasicShapes/Sphere`. The checkpoint writes its leaf name as an index
to the literal `sphere`, first written for `/Game/VFX/Radianite/Meshes/sphere`
(net GUID 6787) earlier in the same checkpoint. So the checkpoint shares one
literal between names that differ only in case, which fits Unreal's
case-insensitive `FName` comparison; the writer itself was not inspected. The
reader follows the index rule; the cross-check compares case-sensitively. No
case-only mismatch was observed in the 1,018 exports above.

## 13.09

The first 13.09 supplement comes from a separate run on 4 replays, with
parser commit `7213fc296167bbe79f8502d63a2c2c0c94ba0d87`, recorded as the second
entry of `supplements`. Its numbers are not part of the 1,018-replay totals
above. The November 16 follow-up adds one independently checked replay.

All four replays pass validation (oracle **1,883,501/1,883,501**) and
checkpoint-enabled export, with no transform, framing, field-stream, array,
struct-blob or typed-overlay failures, main or checkpoint. The checkpoint GUID
cross-check finds no differing path, and the independent comparison matches
**50,808** values with no width failure or typed mismatch. The run's failure
and `build_errors` lists are empty.

13.09 adds `WinningTeamMode` and the nested `TeamResults` array to
`RoundResults`; before the decoder named them, every 13.09 `RoundResults` blob
was a struct-blob failure (6--21 per replay, main and checkpoint).

## 13.10

The first 13.10 supplement comes from a run on one replay (SHA-256
`6cb43f11c74c483b84fc64d70ec6bc0642af3ed5ec877a90d1e3353defd4ba97`).
Its branch is `++Ares-Core+release-13.10`; the matching game executable has
SHA-256 `8e6f270fd509b3996685ef986423866796b7b4db12f41eb51c769e50a99a1372`.
The native reader at RVA `0x432e600` supplies seed addend `0x2c249eb3`,
positive initial offset `0x33`, and the word/byte operation sequence in the
transform registry. It is an integer reader, not the arbitrary-length reader
used by `capture_native_transforms.py`. For the native cross-check, emulate it
with the source pointer at reader offset `0x98`, available bit length at
`0xa8`, position zero at `0xb0`, and seed `bit_count ^ 2` at `0xb8`; pass the
destination in `RDX` and the maximum integer in `R8`. Maxima `2`, `127`,
`255`, `0x7fffffff`, and `0xffffffff` make it consume respectively 1, 7, 8,
31 and 32 bits. Mask the destination's unused high bits before comparing it
with the five corresponding fixed boundary vectors. The longer fixed vectors
regress the disassembled step list, but have no independent native capture.

ReplayData validation passes all **1,065,451/1,065,451** scored blocks, with
zero transform, framing and field-stream failures. Export walks all 30
checkpoints with zero transform or framing failures, and independently compares
28,182 observed typed values without a mismatch. The strict audit is **1/1
clean**, with zero main and checkpoint array errors, truncations or leaf decode
errors. The complete supplement in the machine-readable report records the
clean counters and provenance.

The 13.10 replay declares `RegionalDamageInteractions` nested arrays at
CombatReport handles 45 and 81, and `ReceivedInteractions` at 62. Its damage
RPC `LifeChangeEvents` shifts `ChangedComponent`, `LifeResult`, `DeltaLife`
and `bAliveAfterChange` to handles 11--14. All 3,334 observed handle-11
values decode as packed NetGUIDs and resolve to damage section objects in the
replay's GUID table. A pinned 13.10 payload test
checks the nested walk and shifted life-change fields; the full replay export
types the observed regional `Region`, `Hits`, `Damage`, wall penetration, kill
and destroyed armor members.

## November 16 follow-up

A new run on 29 unique local replays checks 27 of 13.10, one of 13.09 and
one of 13.08. None of their SHA-256 identities overlaps an earlier supplement.
All **29/29** pass the same strict gate: **13,579,265/13,579,265** scored main
blocks, **502,931** checkpoint blocks across **396** checkpoint chunks, and
**417,193** observed values compared independently. Main and checkpoint array
errors, truncations and leaf decode errors are zero. The executable is
unchanged at completion. The fourth supplement records the complete run;
the table above aggregates it with the earlier supplements.

This run uses the Rust sources of `6194bde`; the follow-up code changes only
Python bundle naming and comparison. Three pinned public replays (12.10,
12.11 and 13.00) also pass the strict gate. On the additional 13.09 replay,
the bundle's events, movement and manifest are byte-identical before and
after the Python correction. Regression tests additionally cover shifted
regional fields, shifted nonregional fields, unknown declarations, legacy
output and the comparison tool's use of the replay's declarations.

The strict gate's default evidence list does not contain the new regional
damage or life-change fields. An additional Python checker independently
walks their raw parent arrays using the replay's declarations, then compares
the emitted child paths, bit lengths and raw bytes: **3,372,841 leaves**
agree across the 27 new 13.10 exports, main and checkpoint. It also decodes
**804,482 typed values** directly from those raw windows, with zero mismatch:
`ChangedComponent`, `LifeResult`, `DeltaLife`, `bAliveAfterChange`, and the
regional `Region`, `Hits`, `Damage`, `bIsWallPen`, `bIsKill`, `DestroyedArmor`.
Each life-change member has 40,863 main observations. Checkpoint observations
contain the six regional members (91,909 each), but no damage life-change
RPCs; absence is not a successful comparison.

Three negative controls change a typed value, omit a child and change a
child's raw bytes. The checker detects all three. Its source, reports and
mutation runner are retained with the private corpus; the checker SHA-256 is
`ab3bca35a29ac602d3390a9b6b658b4223b883f0d86b84b79a15dd205b7df919`.
The supplement includes the aggregate counts and negative-control results.
These comparisons establish byte/value agreement, not complete gameplay
semantics: among 40,863 `ChangedComponent` observations, one is the zero
sentinel and three nonzero references lack a final GUID path. No reference
or player attribution is invented for them.

## 0.6.0 revalidation

The 0.6.0 source (`8118350f0d632c1169e0f90c4da8887389e4828a`, release build,
Rust 1.86) was run against the archived private corpus: **1,011 unique
replays** of **24 builds** (11.06-12.09, 13.01, 13.02, 13.04-13.06, 13.08-13.10;
every file matched its catalogued size and SHA-256 before the run). This is a
new measurement of the native movement component decoder and the 0.6.0
counter contract; the tables above remain measurements of their own
revisions.

| Build | Checked | Strictly clean |
|---|---:|---:|
| 11.06-12.09 (16 builds) | 3 each | 3 each |
| 13.01 | 215 | 215 |
| 13.02 | 204 | 204 |
| 13.04 | 108 | 108 |
| 13.05 | 401 | 401 |
| 13.06 | 6 | 6 |
| 13.08 | 1 | 1 |
| 13.09 | 1 | 1 |
| 13.10 | 27 | 27 |
| **Total** | **1,011** | **1,011** |

- `tools/verify_build_corpus.py` exits 0 with empty failure and
  `build_errors` lists; `tools/check_decode_errors_corpus.py --checkpoints`
  and `tools/validate_corpus.py` exit 0 on each build folder and on the whole
  set (`replays read: 1011/1011`, `OK: 1011/1011`). All were run with
  `VRFKIT_REQUIRE_CORPUS=1`.
- Main-stream movement components: **1,940,388,746** attempted, the same
  number complete, 0 errors, 0 empty, on all 24 builds. No checkpoint reaches
  the movement decoder (0 attempted), so the checkpoint movement gate is not
  exercised by this corpus.
- `focus_projectiles_declaration_refusals` and `partial_payload_overrun` are 0
  in every main and checkpoint manifest. `FocusProjectiles` emits 53 children
  and 3 empty trailers on one 12.05 replay and 0 children on every other
  build. No export hit a schema resource limit; the largest main-stream group
  count is 602 (limit 4,096).
- Against the released v0.5.1 executable, on 95 replays (all 83 of the builds
  with at most 27 replays, and the first three by file name of 13.01, 13.02,
  13.04 and 13.05): all 13 Parquet tables are byte-identical except
  `fields.parquet` of the one 12.05 replay, which differs only by the 53 new
  child rows; the manifests differ only by the documented counter keys.
- The comparison was checked to fail: changing one `f64` by 1 ULP, one `i64`
  by 1, or deleting one movement row is reported with a nonzero exit.

Not covered: the 13.08 replay with the case-only path difference described
above is not in this archive, so that finding was not re-observed; 12.10,
12.11 and 13.00 have no replay in it; the main-stream field-slot total is not
exposed by the executable.

## Method

`tools/verify_build_corpus.py` recursively discovers each supplied corpus root,
deduplicates by SHA-256, and applies the following checks to every unique file:

1. `vrfkit validate`: a successful exit, an identified branch, positive scored
   block count, and an exact passed/scored match. The rounded percentage alone
   is insufficient.
2. `vrfkit export --checkpoints`: a successful exit and all thirteen Parquet
   tables. Required CLI counter lines must occur exactly once. Printed parser
   and sink counts must agree, loss counters must be zero, overlay categories
   must reconcile, and exported row counts and checkpoint GUID-path counts must
   agree with their independent table/manifest measurements.
3. Main and checkpoint quality: no malformed packets, rejected partials,
   unfinished partials, framing/transform/field-stream loss, lost RPCs,
   resource-limit failures, typed-overlay failures, struct failures, movement
   failures, array errors, array truncations or array-leaf errors. Missing or
   invalid counters fail. Positive checkpoint work is checked per build.
4. Independent value comparison: Python decodes the observed fields specified
   by `public_fixture_type_evidence.json` directly from raw payload bits and
   compares them with the Rust-exported typed values. Each replay must contain
   observed evidence. Absent field identities are recorded separately; they
   are not treated as successful comparisons.

**Clean/checked** means the number of replays meeting all four conditions,
divided by every unique replay checked. A successful export alone is not a
strict clean result. Registered build support and a completely clean field
audit are separate measurements.

Unknown whole RPCs preserved as raw payloads are counted separately from RPC
loss. Skipped bits, RPC suffix bits, refused handle conflicts and untyped
properties remain explicit in the report; RPC suffix bits fail the audit only
in the checkpoint pass, where none has been observed. A clean audit does not
imply full semantic coverage, complete understanding of every field, or
verification against what the game displayed.

The audit command also reports `build_errors` and exits unsuccessfully if any
build has no observed checkpoint decoding. Documentation checks require
positive checkpoint block and decoded-value counts, not just an evidence
label. The recorded report carries an empty `build_errors` list, and all 24
builds meet these conditions.

## Reproduce

Build the parser from the revision recorded in the report. Use fresh output
paths and supply all desired replay roots; filenames and folder names do not
determine the build, which is read from validation output and cross-checked
against the export manifest.

```powershell
cargo +1.86.0 build --release -p vrfkit --locked
python tools/verify_build_corpus.py --exe target/release/vrfkit.exe --corpus '<archive-root>' --corpus '<preserved-fixture-root>' --work-dir '<new-private-work-dir>' --output '<new-report.json>' --jobs 4
```

The recorded run used these two roots and `--jobs 12`; the worker count does
not affect aggregation. The report pins the parser commit, Rust source digest,
executable digest, runner digest, evidence specification and input content
hashes; inputs are hashed again after processing. It contains no source paths
or player identities, and is written even when the strict gate exits nonzero.
The source, runner and evidence digests hash working-tree bytes, so they depend
on line endings: compare sources with Git, not by digest alone.

For new runs, `--executor process` lets multiple Python interpreters compare
typed evidence and checkpoint GUIDs concurrently. The default
`--executor thread` shares an interpreter. Both modes use `--jobs` for the number of
concurrent replays and run the same checks. Each replay uses one parsed
manifest for the branch, quality counters and reconciliation with the export
summary. Replacing that file during verification fails the replay. A scored
oracle line has to give a positive denominator and match the rate derived
from its block counts at six decimal places. The strict gate still requires
every scored block to pass, even if a lower rate would round to 100 percent.

## 13.11

See the [upstream comparison](archive/UPSTREAM_AUDIT_2026_12.md) for the transform
and published test cases.

The 13.11 supplement checked four unique private replays with ReplayData
validation, checkpoint-enabled export, and independent typed/raw evidence.
The original decoder reused the measured 13.10 CombatReport and damage
life-change layouts for 13.11. The integration branch also expands the nine
measured arrays. The game files are not distributed with this repository.

## 13.11 integration run

The [upstream changes through 3e46cfa](https://github.com/michel-giehl/ValorantReplayParser/compare/fbf24b62c5a8b8b7a64df71b4cbaaf0a651ce5b8...3e46cfa12c4bb811c1517c462293e08c3e07c186)
added the global 13.11 transform and its registry entry. The five published
[test cases](https://github.com/michel-giehl/ValorantReplayParser/blob/3e46cfa12c4bb811c1517c462293e08c3e07c186/tests/Replay.Encoding.Tests/PayloadEncryption/ValorantSeededTransformTests.cs)
match the [Rust fixtures](../crates/vrf-transform/tests/data/recovered_1311_vectors.rs)
on bit count, seed, input and expected output. The remaining upstream changes
cover .NET packaging, the build workflow and documentation.

On 2026-12-13, three Windows x64 release builds (Rust 1.86.0) were
compared on the same 49 private global 13.11 replays. None overlapped the
four above. The historical fixture and README table retain the original run.
The original supplement records the base commit `868dcda` as its checkout.
Its source digest matches the 13.11 implementation in `f9f64f5`.

| Variant | Changes from main at `868dcda` | Strict passes |
|---|---|---:|
| A | #90, global 13.11 support for #89 | 47/49 |
| B | A plus #86, field name and overlay caching | 47/49 |
| C | B plus #88, seven InteractableUserComponent types | 47/49 |

The combined source snapshot matches `5934822`. To reproduce the strict
audit, use the [commands above](#reproduce) with the 49 inputs as the only
corpus and a fresh output directory for each variant. The corpus SHA-256 is
`acc1af55e910b19a4e47fcefcf1e44e7bf1c91beff1705ba79bb59ce1ef56f48`.

Each variant validated 33,223,253/33,223,253 scored main blocks, walked
1,237,776 checkpoint blocks and exported all 49 replays. Content blocks
lost were zero. The raw payloads of 317,261 main and 61 checkpoint RPCs
remain unresolved.

**The strict audit exited 1 in all three runs.** Two replays had one and
eleven indexed checkpoint paths respectively reading `Sphere` where the
main stream declared `sphere`. All 12 outer GUIDs agreed. The same kind of
case difference occurred on [13.08](#1308). Use `--strict-guid-case` to
reproduce this verdict with the current runner. See the
[alias checks](CHECKPOINT_PATH_RESOLUTION.md) for the default comparison.
For each run the audit compared 1,061,983 typed values before accounting for
the two stopped inputs. Running `validate_type_evidence.py --compare-typed`
separately on those exports added 27,218 and 25,601 values. All 1,114,802
matched, with zero width failures. The extra checks leave the strict verdict
unchanged.

An independent walk of the CombatReport, damage and temporary-death arrays
on A matched 10,203,753 raw leaves and 2,606,554 typed values. All 12
negative controls were detected across four routes by changing a value,
omitting a child or changing its raw bytes.

### Serial export and analysis follow-up

On the same 49 inputs, Windows release build `fc2061a` ran with
`--low-resource --checkpoints`. All 637 Parquet files were byte-identical
to the default exports from `4fc05e9`. Only `elapsed_ms` differed in the
manifests. The GUID comparison on the original exports gave 47 exact
passes and two passes with corroborated aliases. Strict mode still flags
the same 12 spellings. The earlier supplemental array and observation
check also completed on all 49 intermediate exports.

The analysis tools checked these exports with the following results.

| Check | Observations |
|---|---|
| Section arrays | 215,021 validated arrays, including 30,333 Point and 14,752 Base damage arrays. No invalid array or schema errors. 138 RPC groups without a parent remain uninterpreted. |
| Damage arithmetic | Five Point scalars differed from the sum rounded once. All five matched iterative f32 accumulation. The original comparison is retained alongside `matches_iterative_f32`. |
| Player effects | 1,574 verified blind deltas, 1,525 empty, zero incomplete or unknown and zero orphan child rows. |
| Spike | 4,595 intervals, including two proxy intervals. No unresolved plants. |
| Rewards | 8,692 player round-end writes, zero unexplained. One save grant of 1,000 moved the previous balance from 1,350 to 2,350 before the missing-player grant of 200 brought it to 2,550. |

The 13.10 to 13.11 focused comparison judged 1,256 declaration pairs
on one earlier and 49 later exports. The sparse six-build comparison
cannot reproduce the full historical audit. It lacks the original
13.02 transition from `TeamEconomy` to `TeamStates` and sufficient
13.01 samples to reproduce the earlier `HasStopped` move. The full
historical guard still fails on this subset. Its exception list is unchanged.

Two further checks reproduced the historical exceptions with additional
archive samples. The 13.01 to 13.02 comparison used 12 and 10 inputs
respectively and judged 1,700 pairs. A separate 39-export run covered
11.06 (3), 11.11 (3), 13.01 (22) and 13.02 (11). It judged 4,570 pairs
and reproduced both expected changes. An earlier selection of 37 exports
favoured short matches and missed the side-switch RPC on 13.01. Adding a
longer match on each of the two 13.x builds supplied the missing context.
These targeted runs do not replace the original 1,018-export audit.

On the same Windows host, six alternating pairs of checkpoint exports
on three 13.11 inputs compared the default and serial modes of `fc2061a`.
Median peak working set was 104.3 vs 69.2 MiB, median elapsed time 1.11 vs
2.94 seconds, and median CPU time divided by elapsed time 2.91 vs 0.99.
These are sample measurements, not fixed limits. A cancellation marker
created during a live export preserved all 14 previously published files.

### Output and interpretation

- A and B produced identical SHA-256 digests for all 637 Parquet files.
  Summary counters and manifests agreed after excluding source paths and
  elapsed time. Five controls (one each from 12.10, 12.11, 13.00, 13.01 and
  13.10) also produced 65 identical tables across main, A and B.
- Comparing A with C, 42,062 main and 46,810 checkpoint values appeared
  in the seven interaction fields. All matched an independent read of the
  raw bits. The other 84,611,444 field rows, all non-value columns and 539
  other tables were preserved. The five controls gained 3,321 checked values.
- Match uses to state changes and RPCs. Of 1,955 main `UseFinishType=1`
  rows, 526 had no simultaneous component clear. Two Wingman starts had
  timestamp offsets of 44.751 and 63.043 seconds relative to the inventory
  clock. Treating that clock as universal would shift those events.
- In variant C all nine optional array routes were disabled on 13.11. The kill observation
  tool refused all 49 inputs. The player effects tool returned zero blind
  updates despite 3,099 main `ActiveBlinds` parents across 43 inputs. One
  independent check found 80 elements in a sample with zero reported updates.
  The follow-up player effects report distinguishes `parents_without_children`,
  `children_observed` and `no_rows` in `totals.blind_coverage`.
- The 13.01 reference export and checkpoint baselines already differ on
  main. The main overlay decoded 824,391 rows versus 822,251 pinned, a
  difference matching the 2,140 zoom level values. C added 741 more main
  values and 792 checkpoint values. The follow-up baselines pin 825,132
  decoded main rows and refresh the two affected Parquet files.

### Follow-up changes

The nine measured routes retain the raw parents and emit child rows on the
exact global 13.11 branch. The kill observation reader accepts that branch.
`verify_build_corpus.py` reports all nine child counts for both passes.
The ability evidence reader treats the high bit of `EffectID` as signed and
keeps `BlindId` unsigned.

The checksum table gained the seven InteractableUserComponent entries from
#88. To regenerate them, use `tools/extract_checksum_types.py`'s `learn`
on the 49 manifests and five controls, retain the checksums declared by
`/Script/ShooterGame.InteractableUserComponent`, then `merge` and `render`.
Each checksum appeared under just one group and wire name. The remaining
110 candidate checksums from unrelated groups were outside this change.

The paths of Closer, Clutch, Default, Flawless, TeamAce and Thrifty moved
from `/Game/` to `/Game/Ceremonies/`. The [scoped evidence](../tools/fixtures/scoped_type_evidence.json)
adds 13 identities with the same class, field and checksum as the older
paths. Independent reads of the original 49 exports consumed 902 main and
4,140 checkpoint windows exactly. Object references used one packed GUID,
display flags used one bit and inventory values used signed 32-bit integers.
The old paths and the separate HUD Ace ceremony are unchanged.

### Cache measurements

After other checks finished, the 9th, 25th and 45th inputs by ascending
file size were run four times per mode, alternating A/B order after one
warmup per binary and mode. Each entry is the median of 12 paired changes
from A to B. CPU includes child user and kernel time.

| Command | CPU time | Wall time | Peak working set |
|---|---:|---:|---:|
| `validate` | -9.66% | -8.12% | +4.98% |
| `export` | -3.62% | -7.01% | +1.92% |
| `export --checkpoints` | +1.03% | -7.21% | -0.04% |

Checkpoint export used less CPU in only four pairs. Repeat across builds
before claiming a general CPU improvement.

### Local checks

Variant C passed 914 Rust tests, 27 feature combinations, formatting, Clippy,
strict rustdoc, core-only CLI and container tests, and PyArrow interoperability.
Python 3.12 ran 1,236 tests with no failures and five symlink-related skips.
Those skips prevent a full documentation check from passing. The fast
documentation check passed. Linux and the whole private archive were outside
this run.

## China 13.11

The China 13.11 transform (`++Ares-Core+release-china-13.11`) and six published
known-plaintext test cases come from
[ValorantReplayParser PR #26](https://github.com/michel-giehl/ValorantReplayParser/pull/26)
(`c125de3`). The six published pairs match the
[Rust fixtures](../crates/vrf-transform/tests/data/recovered_china_1311_vectors.rs)
on bit count, seed, input and expected output, alongside eleven staging boundary
vectors derived from a separate translation of the reference algorithm.

The China 13.11 supplement checked five unique private China 13.11 replays
(changelist `2153565009`, corpus SHA-256
`b75084a887ac400584fc11d6ee8cef8242b2749fd85030b89b9bcd3666a24dbb`) with
`verify_build_corpus.py --strict-guid-case` using a Windows x64 release build
(Rust 1.86.0). All **5/5** replays meet every strict criterion (exit 0):

- ReplayData validation oracle: **2,400,620/2,400,620** scored main blocks
  (100%), zero content blocks lost, zero transform, framing, field-stream,
  packet or partial failures.
- Checkpoints: **70** checkpoint chunks and **91,944** checkpoint blocks walked
  with zero trailing bytes, zero decode errors and zero dropped RPC suffix bits.
  The strict checkpoint GUID cross-check matched **78,541** indexed and
  **252,756** literal entries with zero case aliases (`exact_pass: 5/5`).
- Typed overlay and independent evidence: **3,562,666/4,236,632** main (84.1%)
  and **280,186** checkpoint overlay values decoded with zero decode errors;
  `validate_type_evidence.py --compare-typed` matched **87,228** observed
  values with zero width failures or typed mismatches.
- Measured structured-array routes: all nine routes were observed across the
  five replays (`PlayerInfo`, `TrackedRewards`, `SelectedV2`, `KillData`,
  `ServerActiveEffects`, `RequestedIgnoreActors`, `ActiveBlinds`,
  `ProjectilePath`, and `FocusProjectiles`), with zero array errors,
  truncations, leaf decode errors or declaration refusals.
- High-level Python extractors (`extract_rounds`, `extract_kill_observations`,
  `extract_kill_ledger`, `extract_damage_events`,
  `extract_section_observations`, `extract_match_observations`,
  `extract_ability_lifecycle`, `extract_spike_carrier`,
  `extract_round_rewards`) succeeded on all five exports with zero invalid
  arrays and zero schema errors.

## Arithmetic evidence

The shared replay audit supplements the transform tests, which cover all 29
registered builds. The eighteen builds 11.06--12.09, 13.08 and 13.09 have 79
independently captured native-machine-code cases each; the eight builds
12.10--13.06 have eleven golden cases each; 13.10 has eleven fixed boundary
vectors, of which the 1-, 7-, 8-, 31- and 32-bit cases were checked against its
native reader (`crates/vrf-transform/tests/data/recovered_1310_vectors.rs`).
13.11 has eleven fixed boundary vectors and five additional published pairs
from the MIT-licensed [reference implementation](https://github.com/michel-giehl/ValorantReplayParser/releases/tag/v0.1.0-alpha.3).
china-13.11 has eleven fixed boundary vectors and six additional published pairs
from the MIT-licensed [reference implementation](https://github.com/michel-giehl/ValorantReplayParser/commit/c125de3).
The boundary cases are derived from the reference algorithm, not native executable captures.
These remain
different sources of arithmetic evidence, not substitutes for the replay
checks; [LEGACY_BUILD_SUPPORT.md](LEGACY_BUILD_SUPPORT.md) records the 48
samples used while adding 11.06--12.09.

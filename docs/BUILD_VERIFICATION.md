# Common build verification

The [committed report](../tools/fixtures/build_verification.json) covers
**1,063 distinct replays across 29 builds**. The table combines the original
run and six supplements. **1,062 passed** the checks in use at the time.
One [13.08 replay](#1308) failed a case-sensitive checkpoint path comparison.
These results span multiple source revisions. The [49-replay 13.11
comparison](#1311-integration-run) and the [0.6.0 revalidation](#060-revalidation)
are separate studies.

For the **original 24 builds through 13.06**, the runner deduplicated 1,074
paths by SHA-256 and checked 1,018 replays at `259ed10c`. All passed
validation and checkpoint export. The oracle accepted **657,565,897** scored
main blocks. The reader walked **24,015,541** checkpoint blocks and Python
matched **13,387,751** observed typed values to their raw bits. The executable
was unchanged at completion. Top-level `provenance`, `build_errors`,
`executable_changed` and `failures` describe this original run. Each entry in
`supplements` has its own verdict and provenance. The `builds` map combines
their nonoverlapping inputs.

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
| 13.11 | 4 | 4 | 3,191,222 | 118,604 | 106,629 |
| china-13.11 | 5 | 5 | 2,400,620 | 91,944 | 87,228 |

In the historical 1,018-replay audit, preserved unresolved RPC payloads total
**5,589,152 main / 1,666 checkpoint**.
Their associated skipped-bit counters are
**11,054,801,711 main / 377,598 checkpoint**.
The separately reported RPC suffix counters are
**24,926,105 main / 0 checkpoint bits**.
These nonzero populations remain outside a claim of complete semantic decoding.

## Public recheck

A release build at `cb96bd5b` passed `verify_build_corpus.py` with
`--strict-guid-case` on the [48 public full matches](LEGACY_BUILD_SUPPORT.md#reproducing-1106--1209)
and the [three short CI inputs](../.github/workflows/ci.yml). The input
hashes match 51 entries already counted above. This is a fresh check of
those entries. It does not increase the historical sample size.

| Inputs | Scored main blocks | Checkpoints | Checkpoint blocks | Typed values compared |
|---|---:|---:|---:|---:|
| 48 on 11.06–12.09 | 32,088,311 | 985 | 1,190,654 | 1,146,201 |
| 3 on 12.10, 12.11 and 13.00 | 29,046 | 19 | 4,207 | 582 |

All scored blocks passed. There were no typed mismatches, width failures
or lost RPCs. Both populations still contain whole unresolved RPC
payloads. See the [current array counts](LEGACY_BUILD_SUPPORT.md#public-row-counts)
and [movement checks](NATIVE_MOVEMENT_COMPONENTS.md#post-fix-public-validation).
The typed comparison covers only fields in the evidence specification
and can change when a new parser offers more values for comparison.

## 13.08

The first supplement checked two replays at `f609c3a`. The
[November 16 follow-up](#november-16-follow-up) added the third.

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
reader follows the index rule. The historical check required exact case. No
case-only mismatch was observed in the 1,018 exports above.

## 13.09

The second supplement checked four replays at `7213fc2`. The
[November 16 follow-up](#november-16-follow-up) added the fifth.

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

The third supplement checked one replay. Five short boundary cases had
independent native checks. The [arithmetic evidence](#arithmetic-evidence)
distinguishes those from the longer regression cases.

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

The fourth supplement checked 29 replays, 27 of 13.10, one of 13.09 and
one of 13.08. None of their SHA-256 identities overlaps an earlier supplement.
All **29/29** pass the same strict gate: **13,579,265/13,579,265** scored main
blocks, **502,931** checkpoint blocks across **396** checkpoint chunks, and
**417,193** observed values compared independently. Main and checkpoint array
errors, truncations and leaf decode errors are zero. The executable is
unchanged at completion. The table above includes all 29.

This run used the Rust sources of `6194bde` and a Python correction to
bundle naming and comparison. Three pinned public replays (12.10,
12.11 and 13.00) also pass the strict gate. On the additional 13.09 replay,
the bundle's events, movement and manifest are byte-identical before and
after the Python correction. Regression tests additionally cover shifted
regional fields, shifted nonregional fields, unknown declarations, legacy
output and the comparison tool's use of the replay's declarations.

The default evidence list does not contain the new regional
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

A [separate comparison after the icon and temporary-death changes](../tools/fixtures/upstream_audit_2026_11_16.json)
on those 29 replays checked 3,372,901 raw leaves and 889,409 typed values,
including 84,867 CombatReport `DamageIcon` references and 60 temporary-death
Point leaves. Keep this later count separate from the earlier 804,482.
The icon observations establish texture references, without identifying a
weapon or assigning damage credit.

## 0.6.0 revalidation

The 0.6.0 source (`8118350f0d632c1169e0f90c4da8887389e4828a`, release build,
Rust 1.86) was run against the archived private corpus: **1,011 unique
replays** of **24 builds** (11.06-12.09, 13.01, 13.02, 13.04-13.06, 13.08-13.10;
every file matched its catalogued size and SHA-256 before the run). This is a
separate measurement of the native movement component decoder and the
0.6.0 counter contract.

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

`tools/verify_build_corpus.py` searches each `--corpus` root recursively
and deduplicates by SHA-256. For each distinct replay it checks the following.

1. `vrfkit validate` must exit successfully, name a build, score at least
   one block and pass every scored block. The printed rate must agree to
   six decimal places. A rounded 100% alone cannot pass.
2. `vrfkit export --checkpoints` must succeed and produce all 13 Parquet
   tables. The branch must match validation. Required CLI counters must
   occur exactly once. The runner compares parser and sink counts, the
   printed main overlay partition, table row counts, selected manifest
   counters and checkpoint GUID paths.
3. Both passes must meet the loss and error checks for packets, partials,
   framing, transforms, field streams, RPCs, typed values, structs, movement,
   arrays and resource limits. A missing or malformed required count fails.
4. Python reads the specified fields directly from raw bits and compares
   observed values with their Rust types. Each replay needs at least one
   comparison and zero width or value failures. Missing fields are reported
   separately. The default list is
   [public_fixture_type_evidence.json](../tools/fixtures/public_fixture_type_evidence.json).
   Supply `--evidence FILE` for another specification.

The report counts clean replays over all unique inputs. Each build must
also have positive checkpoint block and decoded overlay counts, or it
appears in `build_errors`. The runner accepts [corroborated indexed case
aliases](CHECKPOINT_PATH_RESOLUTION.md) by default. `--strict-guid-case`
flags those inputs as failures while retaining their typed evidence.

Unresolved whole RPCs preserved as raw bytes remain visible. Skipped bits,
suffix bits, refused handle conflicts and untyped properties are counted.
RPC suffix bits fail this audit in the checkpoint pass only. A clean audit
establishes these checks on the observed data. It cannot establish the
meaning of every field or what the game displayed.

## Reproduce

Build in a clean checkout of the revision to measure. Set
`VRFKIT_CORPUS_DIR` to the input root and choose new work and report paths.
Repeat `--corpus` for additional roots. Private paths and exports stay in the
work directory. The example runs in PowerShell on Windows.

```powershell
$commit = git rev-parse HEAD
if ($LASTEXITCODE -ne 0) { throw "Cannot identify checkout" }
cargo +1.86.0 build --release -p vrfkit --locked
if ($LASTEXITCODE -ne 0) { throw "Build failed" }
python tools/verify_build_corpus.py --exe target/release/vrfkit.exe --parser-commit $commit --corpus "$env:VRFKIT_CORPUS_DIR" --work-dir audit-work --output audit-report.json --jobs 4
```

`--parser-commit` is optional. Use the full commit from the executable's
build record. The runner records the checkout commit and source digest
separately. It hashes working-tree bytes, so line endings matter. It also
records executable, runner, evidence and input digests and rechecks the
inputs and executable. Keep the work directory private. Review report
hashes before sharing them.

The default is four concurrent replays using `--executor thread`.
`--executor process` uses separate interpreters and more memory. On
Windows process mode supports up to 61 workers. Per-replay failures, a
changed executable or missing checkpoint evidence give exit 1 and appear
in the final report. Setup or I/O failures can prevent report creation.

The historical corpus and export baselines under `tools/baselines`
have separate provenance. In particular the 49 global and five China
13.11 corpus pins came from the 0.8.1 decoder. The earlier archive
recheck excluded the input for `build_1302.json`. The metrics baseline
requires an external checkout. See [usage](USAGE.md) for those commands.

## 13.11

The 13.11 supplement checked four unique private replays with ReplayData
validation, checkpoint-enabled export, and independent typed/raw evidence.
The original decoder reused the measured 13.10 CombatReport and damage
life-change layouts for 13.11. The current reader enables all 18 measured routes for global and China
13.11. See the [build matrix](LEGACY_BUILD_SUPPORT.md).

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

The combined source snapshot matches `5934822`. To repeat the historical
comparison with the current runner, add `--strict-guid-case` to the
[command above](#reproduce). Use the 49 inputs alone and fresh work and
report paths for each variant.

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
- In variant C all nine then-available routes were disabled on 13.11.
  The kill observation tool refused all 49 inputs. The player effects tool returned zero blind
  updates despite 3,099 main `ActiveBlinds` parents across 43 inputs. One
  independent check found 80 elements in a sample with zero reported updates.
  The current `totals.blind_coverage` distinguishes `parents_without_children`,
  `children_observed`, `unsupported_build` and `no_rows`.

### Follow-up changes

The current reader keeps raw array parents and emits children for admitted
layouts. The kill observation tool accepts global and China 13.11.
The ability evidence reader treats the high bit of `EffectID` as signed and
keeps `BlindId` unsigned. The seven interaction checksum entries each had
one declaring group and wire name in the samples.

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

## China 13.11

The China 13.11 transform (`++Ares-Core+release-china-13.11`) and six published
known-plaintext test cases come from
[ValorantReplayParser PR #26](https://github.com/michel-giehl/ValorantReplayParser/pull/26)
(`c125de3`). The six published pairs match the
[Rust fixtures](../crates/vrf-transform/tests/data/recovered_china_1311_vectors.rs)
on bit count, seed, input and expected output, alongside eleven staging boundary
vectors derived from a separate translation of the reference algorithm.

The China 13.11 supplement checked five unique private China 13.11 replays
(changelist `2153565009`) with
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
- Measured structured arrays. All nine routes then enabled appeared across the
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

# Review v1 and the viewer bridge

Review is an optional evidence layer in a redacted vrfview v1 bundle.
A native viewer bundle can be valid without it. Use strict validation for
producers, archival comparisons and release gates. Use inspection when a
viewer needs the surviving portion of a damaged extension.

```sh
python3 -B -S -m vrfkit_tools review viewer.json --round-trip
python3 -B -S -m vrfkit_tools review enriched.json --profile V1_20_BRIDGE --require-review
python3 -B -S -m vrfkit_tools review enriched.json --inspect
```

## Closed profiles

The integer `review.revision` is 1 for both profiles. Strict validation
selects the profile from **coverage keys**. A valid sparse document can have many unavailable
families and no populated arrays.

| Profile | Complete family vocabulary |
| --- | --- |
| `V1_16` | `wallPaths`, `gunRequests`, `weaponDrops`, `weaponPickups`, `transfers`, `ultSteps`, `ultUses`, `orbPickups`, `skillLineage`, `activeEffects`, `transitions`, `votes`, `timeouts`, `timerPauses`, `matchEnd`, `spikeClocks` |
| `V1_20_BRIDGE` | All 16 plus `deathSpots`, `lastSeen`, `forecasts` and `projectileRuns`. Live bridge packs use this profile even if `lastSeen` is unavailable. |
| `AUTO` | Resolve a complete profile by the rule below, or accept a core-only document when review is optional. |

1. Remove the known viewer core keys from both `provenance.layers` and
   `provenance.counts`. Separate nested counts `wallVertices` for
   `wallPaths`, `spottedTargets` for `deathSpots` and `forecastPoints` for
   `forecasts`. These never add families.
2. Require the two remaining key sets to be identical and exactly one of
   the two complete vocabularies. Reject unknown keys, mixed sets, a wrong
   explicit profile or spatial nested counts under the 16-family profile.
3. If there is no `review` and neither set declares coverage, allow core
   only unless `--require-review` is set. Orphan nested counts fail.
   If coverage exists without `review`, require zero counts and only
   `partial` or `unavailable` states throughout. A declared `empty` array
   still needs its witness.
4. Validate the revision, fields, counts, source links and diagnostics
   together. A claim of `present` needs rows. `empty` means checked and
   empty. `partial` marks known incompleteness. `unavailable` carries no
   payload. Preserve missing evidence in downstream reports.

For example, if `layers` has all 20 keys and `counts` has only 16, the
document fails even when all four extra arrays are empty. An explicit
profile cannot repair that disagreement. `matchEnd` is a singleton,
counted as zero or one. The nested totals must match the samples actually
observed. Diagnostics use the known family and loss vocabulary
(`Rejected`, `Unsupported`, `Conflict`, `Ambiguous`, `NoLink`). A positive
loss count must agree with partial or unavailable coverage.

## Limits and inspection

| Resource | Inclusive limit |
| --- | ---: |
| Decoded bundle | 256 MiB |
| Receipt | 128 MiB |
| Review records | 65,536 |
| Review samples | 262,144 |
| Samples per bounded piece | 8,192 |
| Consecutive projectile sample gap | 150 ms |

Reject duplicate JSON keys, nonfinite values, unsafe numeric ranges and
inconsistent links. Honor round boundaries and reveal times. An ordinal
must address the original sequence and respect its family-specific base.
Forecast offsets start at zero seconds and increase. A projectile run
starts at its recorded time, advances strictly, stays in its segment and
has no gap over 150 ms. Run ordinals follow the positions reserved for
forecasts. Never fill holes by sorting or renumbering.

`review.load_bundle` decodes a bounded JSON object, including gzip input.
Call `review.validate_review` to check the core and extension. Strict mode
fails on malformed families, lost links or inconsistent coverage.
`--round-trip` verifies equivalent plain and gzip JSON transfers.

`--inspect` checks the core first, then admits
whole families in dependency order. When a family is malformed, inspection
quarantines it and restores that family's tentative row and sample budget.
Surviving indices remain stable. A missing linked family may cause a link
to be dropped with a warning. An out-of-range ordinal cannot be redirected
to a convenient neighbor.

In inspection mode an incomplete legacy key set uses the explicit profile
or falls back to `V1_16` under `AUTO`. Payload names alone cannot select the
20-family profile. An unsupported revision leaves only a warning and the
core. Inspection warnings can accompany exit 0.

```python
from vrfkit_tools import review

bundle = review.load_bundle("enriched.json")
result = review.validate_review(bundle, profile=review.AUTO, inspect=True)
print(result.records, result.samples, result.quarantined)
for family, reason in result.warnings:
    print(family, reason)
```

Use the detached `result.review` and warnings. Keep the original for
independent verification. For a gameplay report, use
`vrfkit-tools review gameplay.json --gameplay-text` to return only
allowlisted reward names and ceremonies. Unknown labels retain their
positions as JSON nulls. Missing rewards yield a null `reward_names`.

Both `--inspect` and `--gameplay-text` exclude `--require-review` and
`--round-trip`. Choose one operation per call. Neither can be combined
with the producer checks below.

## Proving origin

Structure alone cannot prove a main-stream origin. Produce three documents
from the same replay and producer settings.

| Artifact | Production |
| --- | --- |
| `enriched.json` | Pack a checkpoint-enabled export with review on. |
| `core.json` | Pack the same export with review off. |
| `main-review.json` | Pack an independent main-only export with review on. |

```sh
vrfkit-tools review enriched.json --core core.json --main-only main-review.json --round-trip
vrfkit export --out main -- match.vrf
vrfkit export --out saved --checkpoints -- match.vrf
vrfkit-tools review saved --check-exports main --tools tools --round-trip
```

The first check uses `review.check_producer`. Removing review and its
associated provenance must leave the same core. The independent redacted
main result must agree on content, build, version, sample rate, roster,
coverage, diagnostics and extractor witnesses, allowing only the defined
manifest scope differences. The second route uses `review.check_exports`,
which verifies the exports and runs the trusted packer. Supply a trusted
adapter directory using `--tools` or `--tools-dir`. By default the tools
directory is next to the Python package. Reject links and never take
executable paths from evidence.

The control compares all six main Parquet files byte for byte, including
`partials`. If checkpoint rejections changed that table, this check fails.
The temporary copy keeps the main manifest and both checkpoint declaration
tables. It empties checkpoint actors, blocks, fields, GUID entries and net
GUIDs while preserving their schemas. With `--round-trip` the export check
verifies all three packed documents.

Use the [bridge installation procedure](../CONTRIBUTING.md#bridge-installation)
for the Parquet dependencies and the Python bridge from
[vrfview at e1359b63](https://github.com/yakisoba0728/vrfview/tree/e1359b63d851858e70c50cac4d01bf58a23dbc8b).
Its `python/vrfview_bridge` views, review receipts, adapter and packer are
the consumer contract. A failed control is a failed producer check.
Inspection warnings do not satisfy it.

## Bridge adapters

Exactly 24 generated Python files live in `tools/`. They are compatibility
entry points for the pinned bridge. Use the [package CLI](USAGE.md#python-commands)
for analysis. The first 18 are subprocesses. File producers take
`--export ROOT --out FILE`. Directory producers take
`--export-dir ROOT --out-dir DIR` and write named NDJSON streams plus
`receipt.json`, including valid empty streams.

| File under `tools/` | Output | Additional contract |
| --- | --- | --- |
| `extract_rounds.py` | Parquet | Round boundaries and results |
| `extract_spike_carrier.py` | Parquet | Carrier evidence, optional `--strict` |
| `extract_active_effects.py` | Parquet | Optional second table with `--tracks FILE` |
| `extract_damage_events.py` | Parquet | Damage observations |
| `extract_map_targeting.py` | JSON | `--recover-unresolved` only with checkpoints |
| `extract_spike_interactions.py` | JSON | Interaction evidence, optional `--with-beeps` |
| `extract_engagements.py` | Directory | Engagement streams |
| `extract_ability_resources.py` | Directory | Resource streams, optional `--with-checkpoints` |
| `extract_lives.py` | Directory | Life intervals, optional `--with-checkpoints` |
| `extract_firing.py` | Directory | Shot evidence |
| `extract_blinds.py` | Directory | Blind evidence, optional `--with-checkpoints` |
| `extract_armor.py` | Directory | Requires checkpoint fields |
| `extract_patch_geometry.py` | Directory | Requires checkpoint fields |
| `extract_ground_volumes.py` | Directory | Requires checkpoint fields |
| `extract_cellular_patches.py` | Directory | Requires checkpoint fields |
| `extract_wall_paths.py` | JSON | Review wall pieces, optional `--with-directions` |
| `extract_match_observations.py` | JSON | Review match evidence and source map, optional `--with-checkpoints` |
| `extract_ultimate_balance.py` | Directory | Writes, balances, uses, spans, snapshots and source map, optional `--with-checkpoints` |

The other six expose `build(root: Path, ...)` with attribute-bearing
objects to `python -I -B review_adapter.py NAME TOOLS ROOT DEST`. The
consumer supplies these keyword arguments. Preserve object methods,
equality, hashable keys, physical order and refusals.

| File under `tools/` | Adapter arguments | Evidence |
| --- | --- | --- |
| `extract_item_custody.py` | `with_inputs=False`, `with_combat=False` | Edges, receipts, releases, `unconfirmed()` |
| `ultimate_evidence.py` | `with_combat=False` | Orbs, reciprocal holds, `twin()`, pickups |
| `ability_lineage.py` | No extra arguments | Lifetimes, `includes()`, ordered observations |
| `extract_effect_phases.py` | `with_blinds=False`, `with_effects=False`, `with_programs=False` | Named parameters, spans, clocks, anchors |
| `combat_evidence.py` | `with_effects=False` | `confirmed_alarms()`, sightings and invalid signals |
| `projectile_contacts.py` | `with_placements=False` | `PATH`, `STOP`, plans, paths, stops and movement |

The consumer reserves an optional `last_seen.py` producer. This adapter
set omits it, so `lastSeen` has `unavailable` coverage and a zero count.
Keep its coverage key in the 20-family profile. Rounds and spike events
cannot establish a last sighting. Keep `tools/` free of an initializer.

### Provenance and regeneration

The adapters resolve the adjacent package from `__file__`, independently
of the working directory and `PYTHONPATH`. Their shared template avoids
sibling imports. The pinned SHA-256 covers sorted, length-framed relative
paths and bytes of package sources and runtime data, excluding adapters
and caches. Verify before import and again before publishing or returning.
Changed content, links, shadowed modules and stale executable artifacts
must fail closed.

For the match and ultimate-balance source map, the visible key is the
adapter basename and the value is SHA-256 of its raw bytes. Any package
change updates the pin in each regenerated adapter, so this digest can
change even when every observation is unchanged. A parent receipt also
records the digest of each nested receipt. Verify those links against
the exact files that produced the result.

Verify the manifest and `actors`, `fields`,
`events` and `net_guids` Parquet hashes before and after the call. Use
verified main-only copies for spatial producers. Check output hashes and
receipt witnesses, including for zero rows. Reject changed inputs,
malformed receipts, missing witnesses or duplicate keys.

After changing a package source or catalog, regenerate all adapters from
the template and check for drift. Coordinate the write with the bridge
owner.

```sh
python3 -B -S -m vrfkit_tools audit shims --write
python3 -B -S -m vrfkit_tools audit shims --check
```

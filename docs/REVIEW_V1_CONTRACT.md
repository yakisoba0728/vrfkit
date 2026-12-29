# Review v1 export contract

A `vrfview` version 1 bundle can carry an optional `review` object with
`revision` equal to the integer `1`. The enriched bridge owns publication.
`tools/review_v1_contract.py` checks the resulting JSON, cross-references,
coverage, clocks and independent producer controls. Existing gameplay JSON,
core arrays and default exports stay unchanged.

## Running a check

Use a private directory for inputs and intermediate exports. For an existing
bundle, the standard library and this checkout are sufficient. Compression is
detected by the gzip header. JSON must be UTF-8 with unique keys and finite
numbers. There is a separate 256 MiB limit on decoded JSON.

```sh
python tools/review_v1_contract.py private/review.json.gz --require-review --round-trip
python tools/review_v1_contract.py private/review.json --inspect
python tools/review_v1_contract.py private/review.json --core private/base.json --main-only private/control.json --round-trip
```

For a producer check from Parquet, install PyArrow and make the trusted
`vrfview_bridge` package importable. The following example assumes an installed
bridge. The two exports must come from the same input, tool version and
settings. Only checkpoint extraction changes.

```sh
vrfkit export private/input.vrf --low-resource --checkpoints --out private/full
vrfkit export private/input.vrf --low-resource --out private/main
python -B tools/review_v1_contract.py private/full --check-exports private/main --round-trip
```

The CLI reports counts and fixed warnings. Exit codes are 0 for success
(including quarantined families in inspection mode), 1 for a failed check and
2 for usage errors. A structural check cannot authenticate the origin of a
bundle. Run the producer checks on trusted inputs before publishing. Keep the
inputs private even when the bridge marks a bundle redacted.

## The 16 supported families

The v1 wire contract follows the deployed reader. Twelve families appear in
both inventories. Four additional viewer families are `weaponDrops`,
`weaponPickups`, `skillLineage` and `activeEffects`. The evidence proposals
`deathSpots`, `lastSeen`, `forecasts` and `projectileRuns` remain reserved.
Keep their source evidence in private histories. Adding a family requires a
publisher, reader, link and reveal rules, limits, coverage and round-trip tests.
The permissive reader ignores unknown families. The strict producer rejects
them and rejects reserved coverage entries.

All members below are arrays except the singleton `matchEnd`. The table gives
the closed row shapes in reader order. A question mark means the key may be
absent. Explicit null values are invalid in review rows. Codes, gun names,
teams, routes and phases must match the exact tokens in the checker.

| Family | Keys | Evidence and checks |
| --- | --- | --- |
| `wallPaths` | `route pieces p? active? baseEvents?` | A nonempty list of continuous pieces in one segment. Each contains nondecreasing `[t,x,y,z]` vertices. Routes are `tunnel`, `anchor`, `flame` or `screen`. Optional `{t,end?}` windows cannot overlap. Base wall event indices are unique and agree on player when known. |
| `gunRequests` | `t p op gun? make? cancel? by? purchase? registry?` | A `make` may name a gun. A `cancel` may link the latest open make. A `fulfill` carries purchase status and, when linked, both an earlier make and a same-time cancel. Only `exact` permits registry status and requires a distinct same-team buyer. |
| `weaponDrops` | `t p gun at?` | Physical release by the resolved player. |
| `weaponPickups` | `t p gun at? drop?` | Confirmed receipt. A linked drop must have the same gun, be no later, be in the same segment and be used once. Self-recovery can be a pickup. |
| `transfers` | `t from to gun pickup? request?` | Receipt time and distinct players. See the link rules below. |
| `ultSteps` | `t p held? acquired? interrupted?` | At most one per player and tick. At least one transmitted operand, or only `interrupted:true`. Held agrees with the same-time core state and is in 0 through 9. Acquired is positive and cumulative. An interruption clears continuity. |
| `ultUses` | `t p? repeatOf?` | Preserve native use events, including unattributed events. A repeat points to an earlier original at the same tick with the same optional player. |
| `orbPickups` | `t p at?` | Verified gatherer and collectible receipt. |
| `skillLineage` | `t event owner? instigator? hops?` | Unique active effect event. Require an owner or instigator. Only an instigator carries hops, one or two. |
| `activeEffects` | `t event p? end? signal?` | Nonoverlapping windows per effect. Signals `screen`, `cloud` and `burrowed` require wall, smoke and trap anchors respectively. |
| `transitions` | `t r phase` | `reset`, `buy`, `live`, `post`, `switch` or `result`. Match core boundaries. Allow a second overtime switch only across the live and post boundaries. A late result retains the declared display round. |
| `votes` | `t kind states stage? team? yes? no? needed? thresholdMet?` | `timeout`, `draw` or `surrender`. Nonempty `{t,code}` states begin at the vote tick with increasing codes 1 through 4. Draw stages are 1 through 3. Check counts and threshold independently. |
| `timeouts` | `t end vote?` | Nonoverlapping positive windows. An optional vote must be a unique successful timeout with code 3 at the opening tick. |
| `timerPauses` | `t paused` | Literal transmitted booleans, including false. They do not adjust replay time. |
| `matchEnd` | `t basis played awards winner? vote?` | Reconcile `played` counts for Red and Blue with core results. Keep `playedLeader`, `surrenderAwards` and `tiedWithoutWinner` separate. Awards are same-time `{t,index,team}` rows starting after the played results. A linked successful draw or surrender must precede or coincide with completion. |
| `spikeClocks` | `t event samples unreadable increases terminal? terminalAt?` | Unique exact plant at the same tick. Count unreadable samples within the total. Increases cannot exceed the readable transitions. Terminal time and `defused` or `exploded` must appear together and agree with any core terminal. |

### Indexing and time

- Times are absolute replay milliseconds. Indices and times are nonnegative
  safe integers. The producer emits integer tokens. Viewer import also
  accepts integral JSON numbers such as `1.0`, matching JavaScript.
  Player references are positive IDs in the public roster.
  Positions are finite `[x,y,z]` vectors. Never expose private object keys,
  raw rows, wire strings or account labels in review records.
- Sort by time stably before making links. Preserve equal-time input order
  and core array order. `event` and `baseEvents` address the final core events.
  `make`, `cancel`, `repeatOf`, `drop`, `pickup`, `request` and `vote` refer
  to zero-based positions in their target arrays. Award `index` is zero-based.
  A reference of zero is valid.
- `transfers.pickup` is optional in v1. Emit it for a verified linked receipt.
  It indexes `weaponPickups` exactly once. The pickup must match the transfer
  tick, gun and recipient and link a drop by the sender. Use confirmation
  time, even when the original pickup call was earlier. A transfer cannot
  describe recovery by the sender. An optional `request` points once to a
  matching exact fulfillment for this buyer, recipient and gun in the same
  segment at or before delivery. A purchase by itself proves no receipt.
- Display rounds and `transitions.r` start at 1. Never substitute a source
  round counter or use a displayed round as an array offset. Segments are
  half-open except that the final endpoint belongs to the last segment.
  A gap has no seek target. Votes, timeout and pause observations, completion
  and late results can fall outside a seekable segment. An observed open
  interval has no inferred end. A closed interval requires `end > t`.
- `observations(bundle)` returns the stable time order, source indices,
  child indices, seekability, display round and reveal time. A wall starts
  with its first vertex, with separate observations for active windows.
  Render only the prefix observed by the playback tick. Votes expand to
  individual states. Core ultimate flags and ability phases remain separate
  from native use marks.
- Reveal ordinary observations at their own tick. For a result, use the later
  of its tick and the round's post boundary, falling back to the next round's
  start. For a spike summary, use the same boundary and the terminal tick
  (or the plant tick when absent). For completion, use the later of its tick
  and the last result boundary. Delay the linked vote from decision code 3
  onward until at least completion reveal. A missing required boundary
  withholds the result under spoiler protection (`None` in Python).

## Limits, coverage and quarantine

The global limits are **65,536 records**, **262,144 spatial samples** and
**8,192 vertices per continuous piece**, all inclusive. Count each outer row
and the singleton once. Also count wall pieces, active windows, base event
references, vote states and award rows as records. Each wall vertex and each
standalone `at` vector costs one spatial sample. `spikeClocks.samples` is a
measurement count. Check limits before copying arrays and never truncate to
fit.

`provenance.counts` counts outer rows only, including zero or one for
`matchEnd`. Report the vertex total as `wallVertices` when publishing paths.
Use a separate `provenance.layers` entry per family.

| Layer | Meaning | Representation |
| --- | --- | --- |
| `present` | Verified output with no known loss | Nonempty |
| `empty` | Checked, no observations | `[]` or omitted singleton, count zero |
| `partial` | Missing, rejected, interrupted or conflicting evidence | Preserve only verified rows, possibly zero |
| `unavailable` | Route unavailable | Omit member, count zero |

A legacy missing layer is unknown. A bundle can omit the entire review when
the feature is off or no usable output exists. `validate` is strict by default
and `require_review=True` also rejects absence. Strict mode requires the
closed family set, all coverage entries for a supplied review, exact counts,
valid links and no warnings. Interrupted ultimate operands require partial
coverage. A positive family diagnostic for rejected, unsupported, conflicting,
ambiguous or unlinked evidence precludes a present or checked-empty claim.

`read_review` validates core first and returns a fresh review. Unknown
revisions are ignored with a revision warning. A malformed family is discarded
as a unit, its budget restored and its siblings retained. A missing or
quarantined target removes only its dependent optional link with a warning.
An invalid index into an available target rejects the referring family.
A coverage conflict warns without repairing counts. Never compact a bad list,
renumber downstream references or mutate the input. The strict check refuses
these losses.

## Main-stream evidence and producer controls

`check_producer(bundle, core, main_only)` compares three redacted enriched
bundles. Require consecutive anonymous `Player 1`, `Player 2` and subsequent
labels with no private roster fields. The first two inputs have checkpoints
enabled. The review-off control must match all core data and provenance after
removing only the documented review additions. The independently decoded
main control must match the build, projection, main manifest, source counts,
layers, diagnostics, review extractor receipts, complete core and review
facts, including same-time order. Runtime and checkpoint counters may differ.
A matching pair of supplied JSON documents alone cannot establish how they
were collected.

`check_exports` builds the three inputs with the installed bridge and the
local trusted extractors. It first requires matching manifests and byte-equal
main actors, events, fields, movement, net GUIDs and partials. The independent
decode must have checkpoints disabled. Some geometry readers need class
layout declarations absent from the main manifest. A private temporary
control carries only the two checked export group and field declaration
tables alongside the independent main data. Saved actor, field, object,
GUID entry and block tables contain **zero rows**. The temporary directory
is removed on exit. Omitting the declarations can disable geometry readers,
changing the core comparison. No checkpoint observation may create or alter
a main event, anchor, receipt, state, track or review row.

## Conditional evidence and public text

An initial ultimate balance has no measured prior value. Compare complete
operands before deriving a gain or debit. A balance fill, a global rule write,
a death pulse or a respawn alone cannot identify the source of a grant.
`History::unconfirmed_evidence()` and Python `History.unconfirmed_evidence()`
expose an exact gun relaunch or lift clearing at close when uniquely witnessed.
Without reciprocal ownership and inventory contents the call remains
unconfirmed, even when the same gun is picked up later.

Gameplay reward and ceremony strings stay private by default. For publication
of **labels only**, opt in with `MatchSummary::public_text()` in Rust or
`project_gameplay_text` in Python. The CLI equivalent is

```sh
python tools/review_v1_contract.py private/gameplay.json --gameplay-text
```

The result contains only `reward_names` and `ceremonies` in source order.
Each value is an exact token from the separate `REWARDS` and `CEREMONIES`
catalogs or null. Unknown, case-changed, padded and missing labels yield
null. Unavailable rewards yield a null list. No other gameplay fields are
copied. This operation leaves the private summary unchanged.

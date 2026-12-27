# Active gameplay effects in AbilitiesAndBuffs

ClassNetCache handle 1 carries an `ActiveGameplayEffects` FastArray. The
same payload appears under several names. A changed item gives a definition
reference, a server clock, effect parameters, attributes and optional
context references. A replication ID identifies an item on **one component**.
It can be written repeatedly. Count those writes separately from new items,
casts and kills.

## Extracting values

Use an export made with `--checkpoints`. The main manifest lacks a cache
slot count. The extractor checks that the measured checkpoint declarations
agree on 37 slots before applying that count to the main stream.

```bash
python tools/extract_gameplay_effects.py --export-dir match-export --out-dir gameplay-effects
```

- `windows.ndjson` contains the original bit window, source table and
  physical row ordinal, identity, route and either a complete delta or a
  rejection reason. It includes checkpoint observations. A missing payload
  can be recorded as a rejection. Non-binary data in a retained `raw_bits`
  cell stops publication.
- `histories.ndjson` groups main observations by actor, component and item
  ID in physical order. It preserves the first and last rows, repeated writes,
  changes to the server start time and the explicit deletion row where present.
  A base-key gap, a conflicting definition or a rejected window interrupts
  the affected history. The last observation of an open item does not
  establish when the effect expired.
- `receipt.json` contains hashes, counts including zeros, rejection reasons
  and declaration matches for observed attribute names. The command exits
  nonzero on rejected windows. The exported Parquet tables stay unchanged.

For Rust callers, [`gameplay_effects::decode`](../crates/vrf-decode/src/gameplay_effects.rs)
takes the payload bytes, logical bit count and either `Window::Body` or
`Window::ClassNetCache`. Supply exactly `ceil(bit_count / 8)` bytes.
Use `decode_reader` with a bounded bit reader for a window starting
inside a byte. `class_net_cache_body` checks the wrapped handle and
length before returning a view of the body.

The Rust caller must establish the build, stream, declarations and
component identity. The Python extractor checks these against the replay.
Both readers reject a partial item or trailing data. For numeric handles
and offsets alone, use [the structural reader](#extracting-the-numeric-observations).

## Finding the right window

In a study of **1,073 replays on 29 builds**, the extractor read 4,733,600 windows
with zero rejections. There were 4,106,844 changed items and 1,347,127
deletions. The six main routes and two checkpoint routes make eight stream and
route combinations. The table combines the two main trap routes and
keeps checkpoint state separate.

| Stream and route | Framing | Builds | Windows | Changes | Deletions |
|---|---|---:|---:|---:|---:|
| Main `cnc_h1` | Body | 27 | 4,150,032 | 3,531,882 | 1,261,421 |
| Main `chained_cnc_h1` | Body | 29 | 260,354 | 359,134 | 83,668 |
| Main `rep_layout_tail` | ClassNetCache | 26 | 98,220 | 98,259 | 2 |
| Main `named` | Body | 26 | 34,430 | 33,099 | 2,014 |
| Main `trap_cnc` and `trap_tail` | ClassNetCache | 11 | 496 | 480 | 22 |
| Checkpoint `chained_cnc_h1` | Body | 29 | 188,386 | 83,790 | 0 |
| Checkpoint `rep_layout_tail` | ClassNetCache | 8 | 1,682 | 200 | 0 |

The route names above refer to the following physical rows.

- `AbilitiesAndBuffsComponent._cnc_h1` is an additional view of the
  preceding preserved ClassNetCache payload. All 4,150,032 child windows
  match the declared width and bits in their parent. Count each once.
  The main route occurred on every measured build except 12.10 and 12.11.
  Its 13.00 evidence remains just six windows. No checkpoint example was
  found for the bare component.
- `AresAbilitySystemComponent.__vrfkit_chained_cnc_h1__` already contains
  the body extracted from a RepLayout tail. An unparsed tail under the
  same group is a separate route. It still has the ClassNetCache prefix.
- On `AresAbilitySystemComponent_ClassNetCache` read the **whole**
  `ActiveGameplayEffects` window. The adjacent `ActiveGameplayEffects._hN`
  rows are zero-bit fragments from treating it as an ordinary RPC. Replaying
  that short walk on all named parents accounts for all 25,852,495 main
  `rpc_suffix_bits_dropped` bits in this corpus, replay by replay. The
  complete bytes are in the parent.
- On the Nox wall trap, the component label is `AbilitySystemComp`. The
  495 preserved whole payloads and one preserved tail here require the
  exact trap actor class and component outer. The tail was seen only on
  13.05. Of 480 changes, 459 name `Debuff_Disabled_OwnerDead` and 21
  name `Debuff_Disabled`. The 459 owner-death observations follow a death
  of the character in the context by 8 to 16 ms.

The complete stream/build allowlist is in
[the extractor](../tools/extract_gameplay_effects.py). A wrapped row starts
with `SerializeInt(37)` equal to 1 and a minimal IntPacked bit length that
must equal the entire remainder. Checkpoint schemas use the checkpoint
index, group ordinal, path index and handle. Repeated checkpoint IDs are
insufficient. All 19,675 observed checkpoint declaration pairs have 63
component slots and 37 cache slots.

## Body grammar

Read bits least significant first. The support bit must be 1. Four signed
little-endian i32 words give `ArrayReplicationKey`, `BaseReplicationKey`,
`NumDeletes` and `NumChanged`. Read the deleted i32 IDs. Each change starts
with an i32 ID and goes straight into its member stream. There is **no
per-item checksum bit**. In an earlier test, the extra-bit interpretation
also closed 28,429 of 3,293,206 main bodies containing changes. Choosing
the first variant that closes would silently accept wrong boundaries.

A member is a minimal IntPacked handle plus one, an IntPacked bit width and
a bounded payload. A packed zero ends the member stream. All 4,106,844
changes use the same fifteen top-level handles in order. Each of the two
variable arrays carries an IntPacked count, one-based indices in order,
terminated member streams for the elements and a final packed zero.
Every member, array, item and enclosing delta must finish exactly. A repeated
ID anywhere in one delta is rejected.

| Zero-based handle | Declared member | Observed reading |
|---:|---|---|
| 26 | `Spec.Def` | Packed odd definition NetGUID |
| 27 | `Spec.ModifiedAttributes` | Array with handles 28 to 31 |
| 33, 34, 35 | `Duration`, `Period`, `ChanceToApplyToTarget` | Finite f32 each |
| 36, 37 | `DynamicGrantedTags`, `DynamicAssetTags` | One bit equal to 1 each |
| 38 | `Spec.Modifiers` | Array of `EvaluatedMagnitude` at 39, finite f32 |
| 41 | `Spec.StackCount` | Signed i32 |
| 42 | `Spec.GrantedAbilitySpecs` | Two packed zeros, 16 bits |
| 45 | `Spec.EffectContext` | Optional references and word below |
| 46 | `Spec.Level` | Finite f32 |
| 47 | `PredictionKey` | Two zero bits |
| 48 | `GrantedAbilityHandles` | Two packed zeros, 16 bits |
| 51 | `StartServerWorldTime` | Finite f32 in seconds |

The labels have independent structural evidence. The checked-in
[checksum tests](../tools/tests/test_gameplay_effects.py) reproduce all 20
name/checksum pairs, including nested handles. They use
`ActiveGameplayEffects / FActiveGameplayEffectsContainer`, the
`GameplayEffects_Internal` array and `FActiveGameplayEffect` element, then
`Spec / FGameplayEffectSpec` where applicable. Dropping the immediate
parent changes each checksum. A nested declaration may be absent only
when that payload is absent.

### Attributes and modifiers

Handle 28 holds an inline, length-prefixed, terminated UTF-8 name.
The field path at 29 has one segment with the same name, no instance
number and the same packed odd owner as `AttributeOwner` at 30. The
reader compares both copies. Handle 31 is the finite f32 `TotalMagnitude`.
All 11,008,235 attribute records resolved their owners. There were
13,565,644 evaluated magnitudes. Keep the two arrays separate. For
example, 646,755 changes in the four non-trap routes had no modified
attribute and one modifier.

Among 51 observed attribute names, 21 also bind to declared
`AresAttributeSet` leaves. The receipt records 10,936 matches across all
replay and checkpoint scopes. A match requires both `BaseValue` and
`CurrentValue` checksums under that specific `FGameplayAttributeData`
name, unique adjacent declarations and evidence for the name in that
scope. This identifies the property. A modifier need not cause a visible
write to either leaf.

### Effect context

Read a nine-bit 3 followed by a seven-bit mask. Only bits 0 and 1 have
been observed. They select a packed source and causer respectively.
A second, two-bit mask selects a 32-bit word and a final packed reference,
in that order. Extra fields require the source and present references
must be nonzero. Absent fields stay null. The last reference is labelled
`associated_net_guid` because it often, but not always, names equipment.
The word often agrees with a zero-based cast number. The observed
exceptions matter for any attempt to use it for attribution.

### Compare the word with independent cast evidence

Run [`extract_cast_effects.py`](../tools/extract_cast_effects.py) on the
checkpoint export. It groups
main-stream changes by source, causer, associated actor and optional
word. Keep the three distinct dynamic actors, then look up every
candidate effect location for the source. The causer must open within
20 seconds of the cast's first transmission at the exact exported spawn
point. Quantize each axis to tenths, rounding halves away from zero, then
convert to binary32. Require a unique location, the same round throughout,
a live causer at each update, an earlier item owner pointing to the
source and a unique occurrence of that item in the cast slot.

Both packet ID and replay time must fall between open and close,
inclusive. A reference can arrive before the causer's open in the same
millisecond. Keep that group as `outside_actor_interval` even if a later
spawn matches the location. Owner and slot writes must also belong to
the actor's live channel, including any change after dormancy. The
original open remains the evidence for the spawn position.

For a comparison with the Rust API, apply the
[single-position and packet checks](GAMEPLAY_API.md#cast-locations-and-effect-contexts).
The [public recheck](GAMEPLAY_API.md#comparing-cast-links) records how
many groups met both conditions.

The earlier time-only comparison linked 61,596 groups covering
1,204,142 changes. The measurements below describe that sample. For each
character, round and slot, sort the observed casts by phase and cast
time. Break a tie only when one multi-location map call accounts for
the entire tie in point order. The click comparison requires the same
owner, round and slot, exact X and Y, and click Z plus 65 within a
three-second window. Neither the word nor array position breaks a tie.
The word agreed with the linked cast's ordinal in 60,832 groups,
disagreed in 513 and lacked a comparison in 251.

`contexts.ndjson` keeps the selected cast even on disagreement.
`word_checks` lists the same slot's cast indices first observed strictly
before the causer opened, through its opening millisecond and through
the first effect update. Each list is in report order. Compare its count
minus one to the transmitted word only when both are available. An empty
list supplies no index, including when the transmitted word is zero.
These comparisons use first transmission times. They cannot establish
when an unreplicated cast occurred or the engine's internal counter.

The 513 disagreements split by ability as follows.

| Associated item | Groups | Before and through open | Only before | Only through | Neither |
|---|---:|---:|---:|---:|---:|
| `Sarge_4_MapTargetSmoke_Production` | 265 | 262 | 3 | 0 | 0 |
| `Gumshoe_Q_CageTrap` | 142 | 141 | 0 | 1 | 0 |
| `Thorne_4_SlowField_Production` | 44 | 39 | 0 | 4 | 1 |
| `Nox_BarbedWire` | 33 | 33 | 0 | 0 | 0 |
| `Wushu_4_Smoke` | 21 | 19 | 0 | 2 | 0 |
| `Gumshoe_4_CageTrap` | 8 | 8 | 0 | 0 | 0 |

For 512 groups the word equals one or both opening counts minus one.
Moving the cutoff two seconds earlier gives 447 agreements. Two seconds
later gives 248, as does counting through the first effect update.
In the remaining Thorne group, two resource decreases preceded the
patch opening by 1,352 ms and 110 ms. The second cast first appeared
219 ms **after** the opening. The word was 1 and the linked cast's
ordinal was 0. Counting visible casts at opening also fails as a general
rule. In 27,338 of the 60,832 groups that agree with cast order, neither
opening count supplies the same index. Keep the original evidence for
all three comparisons.

### Compare the references with damage calls

For `Debuff_GrievousWounds` changes, 409,209 observations had exactly one
`EventInstigatorPawn`, `DamageCauser` and `EquippableUsed` on damage calls
for the same target in the same millisecond. The comparison includes
repeat writes.

| Context field | Compared with | Equal | Different | Absent |
|---|---|---:|---:|---:|
| Source | `EventInstigatorPawn` | 408,849 | 359 | 1 |
| Causer | `DamageCauser` | 88,951 | 0 | 320,258 |
| Associated | `EquippableUsed` | 383,869 | 25,339 | 1 |

None matched the target itself in that comparison. Across all routes and
definitions 18,198 causer references lack a resolved class or static path.
Keep the numeric reference. The enclosing `OwnerActor` and `AvatarActor`
are poor substitutes for the source. Both equalled the enclosing actor
on all 629,578 values in the earlier measurement.

## Independent checks and lifetimes

A Rust bit reader and the Python extractor produced the same 718,948,336
bytes when the decoded fields were serialized in a fixed comparison
order, including every nested value, reference, float and ID. A separate
integer-shift reader checked the four non-trap routes before the two
trap envelopes were added. The tests mutate checksums, order, packed
integers, path segments, lengths, flags, floats and duplicate IDs and
exercise truncations. Only measured empty forms of the tag containers,
granted arrays and prediction key are accepted.

The 4,022,854 main changes split into 1,612,941 first observations and
2,409,913 repeat writes. Among repeats, 348,909 changed the start clock.
There were **zero** base-key gaps, definition conflicts and orphan
deletions. Explicit deletions closed 1,347,127 histories. The other
265,814 remained open at stream end. Do not derive an end time by adding
a duration to the first receipt time.

Two cross-stream controls used the non-trap routes.

1. Estimate each replay's clock offset from the median of
   `AuthStartWorldTime - time_ms / 1000`. For 1,598,027 of 1,612,461
   first observations, the server start clock is within 100 ms of the
   adjusted packet time. Moving the comparison two seconds later gives
   zero matches. Only 395,192 of 2,409,913 repeats pass the unshifted test.
2. Compare the first observation of a definition with a continuous effect
   played on the same actor. Count at most one match for each named cue
   in that millisecond. The right column shifts the cue lookup by two seconds.

| Definition and cue, with class affixes omitted | First observations | Same millisecond | +2 s |
|---|---:|---:|---:|
| `Buff_Sprinter_E_Sprint_SpeedBoost` and `FXC_Sprinter_E_SprintingActive` | 59,176 | 59,176 | 74 |
| `Debuff_RopeAscender` and `FXC_Ascender_OnRope` | 30,609 | 30,607 | 23 |
| `BombInteractionBuff` and `FXC_Bomb_Plant` | 17,628 | 14,508 | 31 |

A cosmetic play can repeat or be absent. Keep the item, cue and
[interaction evidence](INPUT_EVENTS.md) as separate observations.

## Extracting the numeric observations

```bash
python tools/extract_fastarray_observations.py --export-dir match-export --out-dir fastarray-observations
```

For handle offsets and widths, the original numeric reader writes
`observations.ndjson` and `receipt.json`. Its scope is the two
`AbilitiesAndBuffsComponent` routes, including checkpoint chained bodies.
It preserves the original bits, the physical row ordinal, coordinates,
header, deletions, changed IDs and bit offsets. Unsupported streams or
builds cause a rejection and a nonzero exit. On the earlier 1,018-export
sample this reader produced 4,430,654 observations with zero rejections
and an independent reader agreed with every boundary.

Both the numeric and gameplay readers expect raw windows. A populated
typed column (including zero, false or the empty string) or a checksum
on one of these markers rejects the row. The numeric reader stops before
publication if its source coordinates are invalid or the ID changes for
one checkpoint index.

`PatchVolume` uses a related delta header and a different item schema.
See [ground volume cells and their status](GROUND_VOLUMES.md).

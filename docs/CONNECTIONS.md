# Verify a player's connection records

The same player can appear in several copies of
`AllPlayersObfuscatedPlayerInformation`. Choosing an arbitrary copy can
give an old status. Use the owner reference, the PlayerState and the team
component to distinguish the copies.

From a [source build](ADOPTION.md), run the checker on a checkpoint
export and write the main history to a separate directory.

```bash
./target/release/vrfkit export match.vrf --out match-export --checkpoints --low-resource
python tools/check_connection_status.py --export-dir match-export
python tools/extract_connection_changes.py --export-dir match-export --out-dir changes
```

See [the Rust connection history](GAMEPLAY_API.md#connection-history)
for queries directly against the main replay stream.

The checker reads the original export. Its JSON contains only counts for
`fields`, `checkpoint_fields` and `events`. Keep the export private.
Account identifiers occur in the original bytes and in some typed columns.
An invalid declaration, reference, projection or array aborts the report.
Comparisons between independent observations can disagree and the counts
retain those differences.

The measurements below cover 1,073 replays from 29 builds, including
china-13.11, and 20,009 checkpoint populations. Each checkpoint has its
own actors, declarations and identity witnesses. Use `checkpoint_index`
even when two checkpoints have equal IDs. The checker requires a nonempty
`checkpoint_id` on each selected checkpoint field. For a given index the
label must agree with any labels in its actors and declarations. Older
actor and declaration tables can omit the label column.

## Read an original array

The following are zero-based parent handles. The counts exclude the
separate expanded children.

| Class | Handle | Measured builds | Main | Checkpoint |
|---|---:|---|---:|---:|
| `OwnerExclusivePlayerInfo` | 50 | 11.06 through 12.03 | 4,329 | 12,653 |
| `OwnerExclusivePlayerInfo` | 47 | 12.04 onward | 156,081 | 388,929 |
| `BaseJanusPlayerState` | 26 | 11.06 through 12.05 | 1,365 | 704 |
| `BaseJanusPlayerState` | 29 | 12.06 | 129 | 45 |
| `BaseReplayPlayerState` | 29 | 12.07 to 12.09 and 13.01 onward | 54,575 | 17,243 |
| `BaseObserverPlayerState` | 29 | 13.04 | 0 | 1 |

The intervals include only [measured builds](BUILD_VERIFICATION.md).
On 12.10, 12.11 and 13.00 the checker admits only owner handle 47.
The Janus and replay routes together are called `base` in the counts.
Check the full build string, opening class, actor lifetime and channel,
and require a top-level parent with checksum 1349268968.

Read a minimal IntPacked capacity. A nonzero IntPacked element number
gives the index plus one. Each nonzero member number gives its handle
plus one, followed by an IntPacked bit count and that many payload bits.
A zero ends the member list, then another zero ends the array.
Indices and member handles must increase within their respective lists.
Require complete consumption and zero high padding. The members can
cross byte boundaries.

| Offset from parent | Name | Checksum | Bits |
|---:|---|---:|---:|
| 1 | `SubjectUniqueId` | 436080552 | 408 |
| 2 | `bIsAfk` | 2128726062 | 1 |
| 3 | `ConnectionStatus` | 2394924769 | 3 |

Only status codes 1 through 4 were observed. Their enum names remain
unknown. The [Rust](RUST_API.md#additions-after-090) and Python readers
preserve omitted members. They agreed with independent integer reads on
all 636,054 windows, 2,416,055 changed slots and 6,858,534 leaves.
Changing one boundary, terminator, packed length, parent handle or
padding bit at a time produced 4,425,004 rejected variants.

Only owner handle 47 also had expanded children. All 6,247,723 children
appeared immediately before their parent in member order. Their actor,
packet, index, name, width and bytes matched. The checker also compares
each available typed value. Counting both representations as changes
would count the same writes twice.

## Resolve a slot

Use the [separate PlayerState fields](DATA.md#checking-playerstate-account-identity)
to join a subject to a local actor. Then check the manifest. Most arrays
hold at most five team members or ten players across both teams.

* Four replays, two each on 13.02 and 13.05, have eleven distinct player
  identities. The team sizes were five and six. One player in each had
  no observed character body. The reader requires all eleven identities
  for the larger capacities on this route.
* Two 13.04 replays have ten players and a separate observer. All 690
  extra account writes matched the observer's own `UniqueId` and `Subject`
  in the same population. The extra slot is last when present. A sparse
  update can leave it untouched.
* The single observer parent on a checkpoint contains only a status
  write at index 5. The declaration lists the parent and status member.
  No subject or AFK member is declared. The checker reports one `unbound`
  change and assigns it to nobody.

## Check owners before comparing copies

Follow `OwnerExclusivePlayerInfo.Owner` to a nonzero controller. Match
that controller against `PlayerState.Owner` in the same population.
All 149,179 main and 199,015 checkpoint arrays with a nonzero owner had
one matching PlayerState among their members. The matching state already
had a preceding owner write on 140,063 main arrays and 14,497 checkpoint
arrays. `owner_prior` counts only the preceding matches. A later write can
verify membership in a snapshot without proving what was known earlier.

Independently read the one-byte `241` code on that player's
`BombTeamComponent`. Every owner array contained players of a single
team, including partial arrays. Exclude the observer from this check.
Keep an explicitly null owner separate from a missing owner write.

Here is why the distinction matters. At each checkpoint compare the
pair `(bIsAfk, ConnectionStatus)` for each player across all copies.

| Comparison | Agreements | Checked |
|---|---:|---:|
| Copies with nonzero owners agree with one another | 199,800 | 199,800 |
| Copies without an owner write agree with one another | 53,026 | 198,260 |
| All copies with nonzero owners agree with the base record | 108,009 | 108,009 |
| The next player in manifest order agrees with that base record | 106,244 | 108,009 |
| Nonzero owners agree when the base pair differs from `(false, 4)` | 1,114 | 1,114 |
| The next player agrees on that subset | 40 | 1,114 |

The high overall control count reflects how often `(false, 4)` occurs.
A player with only one copy counts as unanimous. There were at least
two copies in 199,758 of the 199,800 owned comparisons.
The base comparison excludes eight observer entries.

## Test a main-stream prediction

Apply writes in physical order to the same actor's slot. Use the most
recent main observation at or before the checkpoint time. Compare the
ordered subject, AFK flag and status with that actor's independent
snapshot. No checkpoint supplies the starting state for another one.

* All 1,996,030 owner slots matched. Querying two seconds earlier matched
  1,888,338 and two seconds later matched 1,993,058.
* Of 108,017 base slots, carrying the last written value at the same
  index matched 98,480. Clearing omitted values on every subject change
  matched 77,866. A slot can change accounts. Never attribute an earlier
  player's behavior to a replacement based on this prediction.
* For a second comparison, if the ordered subjects differ, look ahead
  at most 600 ms for the first matching ordered roster. Use no AFK or
  status values to choose this time. This used a later roster for 978
  snapshots and matched 107,855 slots. Of the 162 differences, 159
  affected status and three affected AFK. This comparison uses future
  information and cannot establish when each change occurred.

## Reconstruct changes without checkpoints

`extract_connection_changes.py` uses only `manifest.json`, `fields.parquet`,
`actors.parquet` and `net_guids.parquet`. A normal export is enough. Choose
a new output directory outside that export.

`changes.ndjson` records the set of distinct `(bIsAfk, ConnectionStatus)`
pairs for each local PlayerState whenever that set changes. Read it in
time order. For a query between records, use the last record for that
PlayerState. Before the first record there is no observation.

1. Apply sparse edits by actor and array index. For each owner actor,
   take the last `Owner` and last array at or before the query time.
   Break timestamp ties by physical row ordinal on each stream.
2. Include all slots on that actor only while its last owner reference
   is nonzero. Check the controller against the player identities and
   team membership. A late owner can make an earlier array available.
3. Combine the observations by PlayerState. Exclude the observer.
   `consensus` means that at least one view exists and all views agree.
   `conflict` preserves the distinct values without selecting one.
   `missing` marks a return to no observed value. The last two leave
   both scalar fields null. Only a change in the **set of pairs** emits
   a record. Changing the number of identical copies alone emits none.

Each element of `votes` is a view at the recorded time. It identifies the
actor, controller and slot, with `owner_row_ordinal` and `array_row_ordinal`
in the unfiltered `fields.parquet`. The latest array can omit a member.
`subject_row_ordinal`, `afk_row_ordinal` and `status_row_ordinal` point to
the original parent writes that last supplied each member. Of 280,702
views in the report, 221,081 used at least one earlier member write.

The report found 56,256 changes at 97,961 candidate times. Of these changes
33,835 were unanimous and 22,421 had conflicting copies. No disappearance
was observed. A disagreement that changes into a different disagreement
stays in the same interval. Of 22,241 intervals, 13,503 reached agreement
within 50 ms and 18,833 within one second. Five were still open at the end
of the replay. Subtracting each start from `duration_ms` in `manifest.json`
leaves 4 to 1,702 ms. Three held both codes 2 and 4 with AFK false.
The other two held code 4 with both AFK values. Among the 22,236 resolved
intervals, 5,033 returned to the preceding unanimous pair. The longest
observed resolution took 47,359 ms.
A majority rule or a fixed short timeout would hide these differences.

### Check the prediction by player

Sample the main history at each checkpoint using only writes at or before
its time. Compare player values independently against the owner and base
arrays of that checkpoint. The checker keeps the `predicted_owner_` and
`predicted_base_` counts separate. These populations overlap.

| Checkpoint reference | Checked | Exact | Two seconds earlier | Two seconds later | Next player instead |
|---|---:|---:|---:|---:|---:|
| Unanimous owner views | 199,800 | 199,800 | 188,770 | 199,119 | 197,611 |
| Base player slots | 108,009 | 108,009 | 107,648 | 107,433 | 106,244 |

All 1,115 nondefault owner comparisons and all 1,114 nondefault base
comparisons agreed. The 162 differences left by the roster comparison
above are all covered. In this subset 79 pairs differed from `(false, 4)`.
Rotating the player by one manifest position matched 83 of 162, including
none of those 79. The per-player prediction does not use the 600 ms
lookahead. It leaves the original slot observations and their disagreements
intact. Checkpoint agreement does not assign names to the four codes.

## Compare controller assignments

Read `controllers.ndjson` alongside `changes.ndjson`. It contains one row
per main `PlayerState.Owner` write for a player in the manifest. Rows
follow physical field order. `raw_bits_hex` and `bit_count` preserve the
controller reference. A zero reference is an explicit clear. A null
`previous_controller_net_guid` means there was no earlier write for
this player. Use `previous_row_ordinal` to find the previous write,
even for a repeated value. Neither output contains account strings.
Keep both private.

For each assignment, look up all views of the player at the end of its
millisecond. Of 11,044 writes, 10,858 assigned a nonzero controller. For
**every nonzero assignment**, precisely one view had that controller
as its own `Owner`. Both its owner and its array were written in the same
millisecond as the assignment. That array explicitly wrote status 4 for
the player. Check that `status_row_ordinal` equals `array_row_ordinal`
to distinguish this from retaining an earlier code.

* The two view writes both preceded the player write in 9,116 cases
  and both followed it in 1,742. A lookup restricted to earlier rows
  would miss the second group.
* One millisecond earlier, no matching view was present. Looking up
  the next player in manifest order at the original time retained
  6,880 matches. Each owner array can contain several teammates.

All 10,671 player records across the replays had at least one nonzero
assignment. One player's first write was a clear. The `controllers`
counts in the receipt distinguish the four cases below. A conflict
means that at least two views disagree on the pair, even if they
agree on status.

| Write | Count | Conflicts | Unanimous status 4 | Unanimous status 1 |
|---|---:|---:|---:|---:|
| `initial`, first write nonzero | 10,670 | 2 | 10,668 | 0 |
| `after_clear`, nonzero after zero | 102 | 102 | 0 | 0 |
| `after_nonzero`, nonzero after nonzero | 86 | 85 | 1 | 0 |
| `clear`, explicit zero | 186 | 0 | 0 | 185 |

Of the 188 later nonzero assignments, 187 had conflicting views. Among
those 187, the set of pairs changed in the last millisecond in 186. The
`next_consensus` field gives the first strictly later change to a
unanimous pair, or null if none occurs. For 180 of the 188 writes this
change occurred within one second with status 4. This field uses future
observations and plays no part in the checkpoint prediction.

One clear repeated a zero. In 184 cases a view owned by the previous
controller was still present. One clear had unanimous status 3. Rotating
the player matched status 1 on only six clears. A true AFK flag occurred
on 56 clears. These observations link the codes to writes on the
controller and the player. They leave the reason for a clear and the
engine's status labels open.

## Compare switches and AFK writes

Use `events.parquet` and validate the original payloads of `roundStarted`
and `switchTeams`. On all 980 replays with a switch, the base array first
covered the complete player roster **8 to 586 ms after the first switch**.
None of the 93 other replays reached a complete base roster. All 2,848
slot replacements occurred at that first full update, including 2,765
subject-only changes. Four updates on 13.05 included the new subject and
AFK flag but omitted the status.

There were 188 explicit null writes to `SpawnedCharacter`. All fell
154 to 425 ms after a round start. For every one, the same PlayerState
had a true AFK write in both a nonzero-owner view and a base view in
the preceding 30 seconds. Shifting the window 30 seconds earlier found
none. Rotating the player by one manifest entry found one match in each
view. This checks a temporal association. The two flags alone do not
establish why a character disappeared.

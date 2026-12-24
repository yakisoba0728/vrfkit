# Verify a player's connection records

The same player can appear in several copies of
`AllPlayersObfuscatedPlayerInformation`. Choosing an arbitrary copy can
give an old status. Use the owner reference, the PlayerState and the team
component to distinguish the copies.

```text
vrfkit export <replay.vrf> --out <export> --checkpoints --low-resource
python tools/check_connection_status.py --export-dir <export>
```

The checker reads the original export. Its JSON contains only counts for
`fields`, `checkpoint_fields` and `events`. Keep the export private.
Account identifiers occur in the original bytes and in some typed columns.
An invalid declaration, reference, projection or array aborts the report.
Comparisons between independent observations can disagree and the counts
retain those differences.

The measurements below cover 1,073 replays from 29 builds, including
china-13.11, and 20,009 checkpoint populations. Each checkpoint has its
own actors, declarations and identity witnesses. Use `checkpoint_index`
even when two checkpoints have equal IDs.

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

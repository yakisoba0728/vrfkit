# Paprika's levitation zones

From a [source build](ADOPTION.md) in the repository root, use a local replay.

```bash
./target/release/vrfkit export match.vrf --out match-export --low-resource --checkpoints
python tools/extract_levitation.py --export-dir match-export --out-dir lift --with-effects
```

Use a fresh directory outside the export. `windows.ndjson` preserves raw
property and RPC parameter windows, including rejects. Redacted evidence
omits the bytes. For windows retained in full, a `raw_bits` value that is
neither binary nor null stops publication. `zones.ndjson` contains the
cast, the reported characters and their independent movement and force
observations. `pickups.ndjson` follows individual ground items through the
proxy pool. `--with-effects` adds the
[gameplay effect report](GAS_AND_PATCHVOLUME_INVESTIGATION.md) in `effects/`
and matches explicit context references. Physical row ordinals are zero
based within each input table. Keep these reports private.

Every selected window must have integer wire coordinates. An array or
parameterless call carrying a typed value, or a scalar with a second
populated value column, produces a rejection. The omitted stop parameter
and a transmitted false bit are distinct. Movement comparisons need
three finite numeric coordinates. Boolean and text columns supply no
position evidence.

In the 1,073-replay corpus, 44 recordings declared the relevant classes.
All counts below are physical observations, with checkpoint snapshots
kept separate. A proxy pool can survive multiple casts.

| Build | Replays | Main pools | Snapshot pools | Zones | Lists | Characters | DOME forces | Lifted items |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| 13.09 | 1 | 2 | 3 | 1 | 1 | 2 | 2 | 1 |
| 13.10 | 18 | 38 | 208 | 31 | 15 | 22 | 21 | 18 |
| 13.11 | 23 | 49 | 420 | 56 | 34 | 40 | 40 | 37 |
| china-13.11 | 2 | 4 | 36 | 8 | 4 | 7 | 7 | 2 |
| Total | 44 | 93 | 667 | 96 | 54 | 71 | 70 | 58 |

## Identify a cast

The zone actor's opening tick is the impact time. For all 96 zones,
`Owner` names the FullBendPop ability and `Instigator` names the Paprika
character. The same two references on a single projectile's opening packet
identify the projectile that sent the zero-bit `MulticastStopProjectile`
earlier on that tick. Check the ability's latest preceding `Owner`,
`Instigator` and `CreatedByCharacter` before `ProjectileThrown`. Require
all three to refer to the caster. Use the physical order of writes, even
when they share a millisecond.

The ability also sends `SetProjectileStopped` in two forms. In 99 calls a
clear checksum bit and packed zero terminator consume all nine bits.
The parameter is absent. The most recent such call preceded each of the
96 throws by 993 to 5,281 ms. Do not count these calls as throws. On each
impact tick, after the zone opens, one call contains the explicit one-bit
`ProjectileStopped` parameter set to true. The actor's separate replicated
flag turns true on that tick in 57 cases and 7 to 361 ms later in 39.
Pair that flag only within this cast. A later setup can reset both flags.

The last projectile movement matches the zone spawn within 0.5 world units
on each axis, 86 times on the impact tick and ten times 8 to 16 ms later.
The reader allows up to two 128 Hz steps plus 1 ms and 0.56 units per axis
for whole-unit movement, tenths on spawn and floating-point conversion.
In the 80 comparisons with another impact in the replay, no other impact
matched. Keep the zone's own close observation separate. Two zones have
no observed close.

## Read both array parents

Use each group's actual declarations in the main manifest and the
corresponding `checkpoint_index` for each snapshot. A checkpoint ID can
repeat. Handles below are zero based. On the wire, indices and handles
are packed with one added, a packed bit length bounds each member, and
packed zero terminates both the element and the list. Require an ordered,
complete list, exact consumption and unique nonzero dynamic references.

| Parent | Member | Wire value |
|---|---|---|
| `GameObject_Paprika_X_ForceProxyManager_C.Proxies` h14 | h15 `Proxies` | One packed reference to a force proxy |
| `GameObject_Paprika_X_LevitateZone_C.PlayerLevitatePositions` h15 | h16 `Player_7` | One packed character reference |
| Same | h17 `PlayerStartLocation_2` | Three little-endian f64 coordinates |
| Same | h18 `FloorLocation_4` | Three little-endian f64 coordinates |

The three abbreviated Blueprint names include their full property GUIDs
in the declaration. Reversing their checksums with `AActor*`, `FVector`
and `FVector` yields the same immediate parent checksum 2744927690.
The proxy entry's checksum reproduces through the `TArray` parent and
`AActor_Paprika_X_ForceModuleProxy_C*`. The Python reader, a separate
integer-shift walk and Rust `decode_struct_array_exact` plus field readers
agreed on the values of all 814 arrays over 821,512 bits.

Every pool lists 20 proxies, each with an independent `Owner` reference
back to that manager in its own opening packet. All 15,200 reciprocal
references matched in their original stream or snapshot. Snapshot pools
supply no evidence for a main-stream attachment.

The 54 position lists have one, two, four or five entries. All 71 starts
share X and Y with their floor, with start Z at or above floor Z. Each has
one same-character movement sample earlier in the tick within 10 cm.
No other character's sample meets that distance. The remaining 42 zones
have no reported list. Of those, 32 close on their opening tick and ten
overlap item attachments. An absent list stays null.

## Compare force, buff and death

For 70 listed characters, an earlier packet in the same tick carries
`NetMulticastApplyForceModule` on their own `ForceModuleManager`.
The nine ordered parameters include the zone as `Source`, the same
`Character` as the affected actor, module `ForceModule_Paprika_Levitate_DOME_C`
and duration 4.0 s. `SourceLocation` matches the zone spawn within 0.06
units per axis. None matches another zone at that tolerance. For each,
one later `NetMulticastRemoveForceModule` gives the same handle number
and type on that component. Both packet and time must be at or after
application. The observed span is 859 to 4,014 ms.

The same 70 characters have a same-tick
`Default__Buff_Paprika_X_BigLevitate_C` item with source = caster,
causer = zone and associated actor = ability. One listed character on
13.10 has neither observation. Leave both missing. The optional effect
join also records 47 later detain and 21 later slow assist-tail writes
matching that triple. They are separate observations.

All 70 lift histories have an explicit deletion. Forty-two share the
removal tick. For the rest, deletion minus force removal ranges from
-22 to +8 ms. In 39 cases a `characterDeath` for that character occurs
8 to 30 ms before removal. A death without a timestamp cannot supply
an offset. No such event was within 50 ms of the
two-second shifted control. These comparisons do not establish a removal
cause. Never substitute requested duration for a missing end.

## Follow a lifted pickup

1. Require a ground pickup's `AttachParent` to name a verified proxy.
   `AttachComponent` in the same packet must resolve to `Sphere` with
   that proxy as its outer. `MyEquippable` identifies the actual item.
2. Stop assigning motion at the pickup's close packet. Include the
   attachment tick, where a proxy can move earlier in the packet sequence.
   Of 13,652 main proxy movements, 13,596 fall in exactly one attachment
   and 56 stay unassigned. Of those 56, 39 arrive at or after close on
   the same tick and 17 arrive 7 to 9 ms later. All have zero velocity.
   Thirty-nine are at the origin and 17 match the projectile launch point.
3. At close, look for one new `EquippablePickupProjectile_C` in a later
   packet on that tick, with `MyEquippable_0` naming the same item.
   All 58 match, including five `BombEquippable_C` items. No matching
   transfer appeared two seconds later. The last assigned proxy position
   is within 0.56 units per axis of the launch in 55 cases and within
   30 cm in all 58.
4. At projectile close, 57 have a same-tick ground pickup with that item.
   This includes all five Spike items. For all 173 pickup, release and
   landing actors the item's own `Owner` independently names the actor
   on its opening tick. In the remaining case the rifle's owner becomes
   a character. A same-tick `ItemSlot.Contents` write names that rifle,
   and the character's preceding `ItemSlots` binds the slot at index zero.
   The binding has to precede the contents row in file order. Neither
   its packet number nor its replay time may be later than that row.
   The same inventory names the rifle in `NewCurrentEquippable` 156 ms
   later. This last write was a cross-check.

The pickup has no demonstrated direct reference to the zone.
`zone_time_candidates` includes open zones from the preceding four
seconds, excluding a zone at or after its observed close. All 58 have one
candidate. The pickup actors close 4,001 to 4,014 ms after its start.
Keep the candidate list even if empty or ambiguous. Timing alone does
not establish player credit.

# Schema allocation limits

Schema declarations can reserve field slots without transmitting field values.
Before aggregate limits were applied, a 215-byte synthetic live export table
declaring 16 empty groups with 65,536 slots each was accepted and reserved
33,554,432 bytes of field-slot storage on x86_64. Repeating these declarations
with distinct identities could keep growing the cache. A per-group count limit
alone did not bound that amplification.

`NetGuidCache` now applies these default resource limits to both live schema
exports and checkpoint schema tables:

| Resource | Default maximum |
| --- | ---: |
| Registered groups per cache | 4,096 |
| Declared field slots across those groups, including holes | 1,048,576 |
| Path spelling changes and index replacements | 256 |
| Simultaneous NetGUID mappings, including empty paths | 1,000,000 |
| UTF-8 group paths, lookup keys, leaves, field names and GUID paths | 128 MiB |

These limits are configurable resource policies. Each group pays for its own
path, all aliases and its leaf even when another group shares a key. Replacing
a mapping refunds the prior string length. Releasing group lookup tables
keeps the charge reserved for rebuilding them. Releasing the GUID table
refunds its path bytes. The separate per-checkpoint expansion budget still
applies to cumulative path input. Wire checks also apply within each group.
The default slot budget represents 32 MiB of logical field-slot storage on
the measured x86_64 target. The text budget measures UTF-8 lengths. Hash maps, temporary
incoming groups, allocator overhead and spare vector capacity need additional
memory. The limits are independent of total resident memory.

A custom cache budget of `usize::MAX` still requires an exact logical count.
An addition past that value returns `SchemaError::ResourceLimit` with the
requested size reported as `usize::MAX`. A group merge credits every displaced
name before charging its replacements. The cache also checks that a single
group's vector can fit within `isize::MAX` bytes, including on 32-bit hosts.
This check runs before a declaration allocates slots. A caller passing an
already constructed `NetFieldExportGroup` owns that allocation.

## Packet and export limits

A partial assembly can hold 256 KiB of payload. All assemblies together can
hold 64 MiB. The largest observed across 1,073 main streams and their
checkpoints was 213,062 bits. Either refusal follows the existing partial
payload preservation and resource counter path. In an export, a single
packet can stage at most 64 MiB of field records, including their struct
sizes, raw bytes, text values and repeated names. The checkpoint pass can
hold 64 MiB of partial records while waiting for the main pass, counting
each row, payload and checkpoint ID. Exceeding either staging limit fails
the export before publication.

Main and checkpoint actor tables charge 8 MiB of paths per row group.
Their field tables charge 32 MiB of names, text and payloads. The writer
queue also enforces each table's budget per batch. A single oversized row
travels alone. Shared paths and checkpoint IDs are charged per occurrence
because Arrow stores each occurrence. Path lookup caches evict entries
at 8 MiB of text per map. Eviction affects only lookup cost.

## Admission and error behavior

Wire readers call `declare_export_group`, which checks aggregate usage before
allocating the field-slot vector. The existing `add_export_group` API enforces
the same admission policy, but its caller has already allocated the supplied
group. Prefer the declaration API for untrusted declared counts.

Bare instance names over 4,096 UTF-8 bytes stay unresolved. The resolver
also skips a candidate before building or hashing it when it would exceed
the longest registered leaf. A sample of one replay per supported build had
a maximum bare GUID path of 78 bytes across both streams and a maximum
main-stream group leaf of 88 bytes.

An exact re-declaration leaves the schema generation and retained slots unchanged. Growing a group
charges only the growth; declaring fewer slots keeps the old slots. Replacing
an index with a new group releases the old group's charge. Alias and index
changes retain their existing merge behavior. An alias never takes a key from
the group whose own path it is. `clear` resets usage and keeps the configured
limits.

Changing a path spelling or reusing an index for a new group now updates
that group's lookup keys in place. Only keys shared by two or more groups
need a set of claimants. Removing the last claim to a longest leaf can also
require a scan of the remaining leaf lengths. See the
[registration measurements](PERFORMANCE_NOTES.md#registering-a-new-export-group).
Both operations still count against `max_lookup_rebuilds` and retain the
original `group lookup rebuilds` resource error for compatibility. Moving an
unchanged path to a new index costs no units. The earlier 57-replay export
sample covered 29 builds and saw zero charged declarations.

`release_group_lookup_tables` and `release_lookup_tables` retain the groups
and their slot charges. Group lookups miss until the next successful
registration restores the indexes, including aliases. A refused registration
leaves the indexes released. Use `clear` to discard the declarations too.

A refusal returns `SchemaError::ResourceLimit` through the existing frame or
checkpoint error path. It never reports a successful parse with a silently
dropped declaration. Previously accepted groups remain intact.

Within a checkpoint, every export group must have a distinct path index and
distinct replay path keys, including aliases. A collision raises
`SchemaError::CheckpointGroupCollision` before the observer sees the second
group, whichever spelling comes first. For a group that passes the identity
check, the observer sees the declaration before cache admission. If the slot
or group budget refuses it, no fields from that group reach the observer.

The CLI follows its existing export-failure behavior. Original replay files
remain read-only. Valid exports within the limits retain their schemas and
raw data preservation behavior.

## Library configuration

Add `vrf-schema` as a direct dependency from the same checkout to configure a
low-level cache. Raise limits only for inputs you trust.

```rust
use vrf_schema::{NetGuidCache, SchemaLimits};

fn main() -> Result<(), vrf_schema::SchemaError> {
    let mut cache = NetGuidCache::with_limits(
        SchemaLimits::default()
            .with_max_groups(8_192)
            .with_max_field_slots(2_097_152),
    );
    cache.declare_export_group("Example".into(), 1, 16)?;
    Ok(())
}
```

Zero is permitted: a zero group budget rejects every group, and a zero slot
budget permits only empty groups subject to the group limit. Raising a budget
raises the allocation an input can request.

`SchemaError` is `#[non_exhaustive]`: downstream matches need a wildcard arm
beside the new `ResourceLimit` variant. No exported column or valid-value decoding changes.

The high-level `vrfkit::ReplayReader` accepts the same `SchemaLimits` through
`read_with_schema_limits(data, limits, callback)` and
`read_path_with_schema_limits(path, limits, callback)`. Limits apply to the
entire main stream, including declarations in later ReplayData chunks, and
reset on the next call. Existing `read` and `read_path` calls use defaults.
See the [Reader configuration example](RUST_API.md#resource-limits).

`FrameError::Schema` now retains `SchemaError` as its typed source instead of
converting it to a `String`. Existing displayed messages are unchanged, and
`ReadError::Replay` exposes the cause through the standard error source chain.
Downstream code constructing or destructuring `FrameError::Schema(String)`
must handle the typed payload; use `to_string()` for logging. Checkpoint error
types also retain the schema source. By default the Reader skips checkpoints.
`ReadOptions::default().with_schema_limits(limits).with_checkpoints(true)`
applies those budgets to a fresh cache for each snapshot as well as the main
stream. File methods buffer individual container chunks.

## Checkpoint GUID path expansion

Each checkpoint permits at most **256 MiB of cumulative resolved UTF-8 GUID
path bytes**. A short indexed reference can name a long literal, so the
encoded archive size and GUID count alone do not bound expanded strings.
The parser charges every declaration, including literal, indexed, legacy
decimal and repeated-GUID entries, before invoking that entry's observer or
inserting it into the cache; indexed text is shared, never copied. The exact
boundary is accepted; the next excess byte returns `SchemaError::ResourceLimit` for
`checkpoint resolved GUID path bytes`.

Earlier observer calls remain provisional. A refused GUID entry is not
delivered or stored. Previously delivered declarations remain available;
truncated flags and invalid path indices retain their original error priority.
The budget starts afresh for each checkpoint archive. It is a separate fixed
checkpoint policy. It is independent of the configurable `SchemaLimits`,
total resident memory and the live stream's GUID paths.

The limit covers both cache strings and later owned summary-row expansion.
Merely sharing cached strings would move the same amplification into those
detached rows. This change rejects pathological expanded inputs explicitly;
it does not silently truncate names or discard raw indexed identities.

## Observed public-fixture margin

The following figures were measured from checkpoint declaration Parquet files
produced by the baseline parser at
`67c0a2d94fbcbeeefa56761f1bc13d9f6c829fb0`. They cover one public fixture per
listed build, 76 checkpoints in total, not the full private archive.

| Build | Checkpoints | Largest group count | Largest slot total | Largest single group |
| --- | ---: | ---: | ---: | ---: |
| 12.05 | 19 | 505 | 10,031 | 539 |
| 12.08 | 17 | 500 | 9,780 | 542 |
| 12.09 | 21 | 542 | 10,851 | 555 |
| 12.10 | 7 | 176 | 3,867 | 604 |
| 12.11 | 6 | 183 | 4,088 | 636 |
| 13.00 | 6 | 177 | 3,882 | 650 |

The method groups `checkpoint_export_groups.parquet` by `checkpoint_index`,
counts rows, and sums `declared_slots` within each checkpoint. The largest
observed checkpoint uses less than 14% of the group budget and less than 1.1%
of the slot budget. These observations do not establish
the maxima for untested builds or transient live-stream states.

Regression tests use small explicit budgets for growth, replacement, aliases,
cache resets, truncation precedence and checkpoint observations.
The default group-limit regression uses empty groups, keeping test allocations
small even when the limit is deliberately disabled during verification.

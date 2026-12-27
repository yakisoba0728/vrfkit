# Movement decode provenance

`ReplayReader` can return each movement sample together with the wire and
transport context that produced it. The companion rows support precise
cross-parser comparisons and allow callers to retain all decoded moves while
also grouping them by their actual component stream.

The existing `MovementRecord` values and the default `movement.parquet`
schema remain unchanged. `packet_id` continues to identify the packet that
completed a bunch. Provenance is a separate borrowed slice in a Reader record
batch; pair the slices by row position, not by timestamp. Both slices have the
same length and are valid only during the callback.

```rust
use std::convert::Infallible;
use vrfkit::{ReplayEvent, ReplayReader};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    ReplayReader::new().read_path("match.vrf", |event| {
        if let ReplayEvent::Records(batch) = event {
            for (movement, provenance) in batch.movement.iter()
                .zip(batch.movement_provenance)
            {
                if let Some(source) = provenance.source {
                    println!("{} -> {}, update {}, move {}: {}",
                        source.initial_packet_id,
                        source.completion_packet_id,
                        provenance.update_index,
                        provenance.move_index,
                        movement.timestamp);
                }
            }
        }
        Ok::<(), Infallible>(())
    })?;
    Ok(())
}
```

This example prints replay-derived identifiers; keep such output private when
working with a private replay. The API does not publish anything automatically.

## Optional move fields

Set `ReadOptions::with_movement_wire(true)` to read six additional fields
alongside the ordinary movement rows. This also applies to checkpoint
callbacks when you enable them. The associated `movement_wire` slice
has the same order and length as `movement` and `movement_provenance`.
The field is `None` by default and `Some(&[])` for an enabled batch
without moves.

```rust
use std::convert::Infallible;
use vrfkit::{ReadOptions, ReplayEvent, ReplayReader};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let options = ReadOptions::default().with_movement_wire(true);
    let mut optional_bytes = 0_u64;
    let summary = ReplayReader.read_path_with_options("match.vrf", options, |event| {
        if let ReplayEvent::Records(rows) = event {
            let wire = rows.movement_wire.expect("requested above");
            for (sample, raw) in rows.movement.iter().zip(wire) {
                assert_eq!(raw.variant1_flag.is_some(), sample.move_type == 1);
                optional_bytes += u64::from(raw.optional_byte.is_some());
            }
        }
        Ok::<(), Infallible>(())
    })?;
    assert!(optional_bytes <= summary.movement_rows);
    Ok(())
}
```

`MovementWire` exposes `rotation_yaw_multiplier`, `unused_byte`,
`rotation_input`, `optional_byte`, `flag48` and `variant1_flag`.
The names follow the low-level parser. `rotation_input_bytes()` returns
the six bytes of the 48-bit field in stream order. Distinguish an absent
optional byte from a transmitted zero and an absent variant-1 flag from
a transmitted false. The [movement input report](MOVEMENT_INPUTS.md)
checks each main sample against the export before interpreting any bytes.

A later error in a component preserves both its decoded prefix and the
whole original RPC. Each prefix move also gets a wire entry. The six values
alone cannot reproduce the complete input. For example, the component
envelope and the bit widths of the packed vectors are separate.

In an initial check on builds 11.09, 12.10, 13.01, 13.05 and 13.11,
an observation pass copied complete main-stream movement RPCs before
decoding. A separate bit reader walked the property loops, marker sequence,
vectors and native component boundaries. It compared all six extra values,
the ordinary movement record (including f32 bit patterns) and the array,
update, component and move indices with a fresh public Reader pass.
All 6,794,982 moves agreed, including 16,053 from reassembled bunches.
The ordinary movement Parquet file matched its baseline byte for byte
in all five cases. These files contained no checkpoint moves. Synthetic
snapshots exercise collection in that pass.

## Exact identity fields

| Field | Meaning |
| --- | --- |
| `initial_packet_id` | Packet ID from the authoritative reassembler's stored initial header; equals the current packet for an ordinary bunch |
| `completion_packet_id` | Packet that made the complete bunch available; equals the paired movement row's `packet_id` |
| `channel_index` | Channel containing the RPC |
| `actor_net_guid` | Actor identity of the content block |
| `object_net_guid` | Subobject identity; `None` means an actor block and `Some(0)` remains a distinct subobject value |
| `bunch_index` | Zero-based global ordinal of the completing bunch, including partial fragments in the count |
| `block_index` | Zero-based content-block ordinal within the whole, possibly reassembled bunch |
| `rpc_index` | Zero-based RPC callback ordinal in the completion packet, including other RPC names and channels |
| `rpc_handle` | Decoded RPC handle in that block's function table |
| `array_ordinal` | Zero-based occurrence of the RemoteCharacterUpdates array property in this RPC |
| `update_ordinal` | Zero-based arrival ordinal within that array |
| `update_index` | Sparse wire index, decoded as `encodedIndex - 1`; it need not equal the arrival ordinal |
| `component_ordinal` | Zero-based occurrence of ComponentDataStream in that update |
| `move_index` | Zero-based decoded move ordinal inside that component; the 3-bit marker wrapping after seven does not reset it |

The transport fields form `MovementSource`, held in
`MovementProvenance.source`. An absent source is explicit: low-level consumers
can decode an RPC without first framing a network block. The shared Reader
pipeline supplies the actual source for its movement rows. No packet-distance
heuristic or movement value is used to infer it. Packet and bunch ordinals are
local to one replication pass; checkpoint snapshots are separate streams.

Occurrence ordinals count encountered properties even when they emit no move.
A repeated sparse update index therefore retains distinct arrival ordinals.
Repeated arrays and repeated component properties are also kept separate.

## Lower-level consumers

`vrf_movement::decode_movement_rpc_with_context` calls
`FnMut(MovementMove, MovementContext)` for every successfully decoded move.
`MovementContext` supplies the five array/update/component/move fields above.
The existing `decode_movement_rpc` callback API delegates to the same decoder
and preserves its values, order and counters.

`vrf_net::pipeline::ReplicationSink::on_content_block_with_context` supplies
`ContentBlockContext` before a block's RPC callbacks. Its default delegates to
the original `on_content_block`, so existing sink implementations need no new
method. Overriding the new method allows consumers to retain the actual
initial/completion packet identities and bunch/block ordinals.

The internal sink collects companion records only when requested by a Reader.
The CLI's validate/export paths leave collection disabled, so they do not
allocate or retain a provenance vector per movement batch. Neither default
Parquet output nor JSONL converted from those tables gains these extra fields.

## Comparison limits

Provenance identifies emitted moves; it does not change the emission contract.
vrfkit emits each successfully decoded move. A reference implementation can
emit only the latest move of an update, replace repeated sparse array entries,
or replace an earlier component with a later empty component. Callers must
not assume that selecting the highest ordinal among emitted rows implements
those replacement rules: an empty or failed replacement may emit no row.

For strict comparisons, retain each actual array/update/component occurrence,
reject ambiguous cross-parser identities, and check all expected rows. Match
using wire identity before comparing character identity, movement timestamps,
position, velocity or rotation. A universal packet offset is not justified;
initial and completion packet IDs can have arbitrary distances.

A component can emit a valid prefix and fail on a later move. Its prefix keeps
its context, the existing error counters still increase, and the whole failed
RPC payload remains preserved as raw data. Callbacks remain provisional until
the Reader succeeds; successful traversal alone does not establish complete
semantic coverage. These fields do not reconstruct unknown movement flags or
unsupported native input/discrepancy bodies. The [native component decoder](NATIVE_MOVEMENT_COMPONENTS.md)
counts unsupported bodies as failures and preserves their whole RPC payloads.

## Versioned diagnostic JSONL

The source example writes movement values and their companion context together:

```sh
cargo +1.86.0 run --release -p vrfkit --example movement_provenance --locked -- match.vrf > movement-provenance.jsonl
```

Keep this output local: it contains character and actor identities. The file
starts with a `movement_provenance_header` record declaring schema version 1
and `float_precision: "f32"`. Each `move` record contains the source fields,
occurrence ordinals, decoded character/timestamp/state/type, and eight numeric
position/angle/velocity fields. An actor block uses explicit JSON null for its
object GUID; a subobject GUID of zero remains the integer zero.

The original f32 values are expanded exactly to f64 before JSON formatting.
This allows readers to recover their stored value, including signed zero,
without assuming that a short decimal f32 rendering is an exact f64 value.
Non-finite values, absent transport context or mismatched companion lengths
fail the example. No movement values are used to infer an identity.

A terminal `movement_provenance_summary` is written only after Reader traversal
succeeds. It includes movement count, movement/RPC loss/partial counters, block
verdict and skipped checkpoints. Earlier rows remain provisional: a truncated
file without that summary is incomplete. A complete traversal can still report
quality failures; consumers must inspect the counters and verdict. This example
does not publish files atomically and does not decode checkpoint snapshots.

## Compatibility and verification

This is additive to the existing low-level callbacks and `MovementRecord`.
Consumers constructing movement records or reading the default Parquet schema
do not need to change. Reader batch fields are non-exhaustive; consumers can
opt into the companion slice and copy only the identities they need.

Focused regression tests cover repeated array properties, repeated sparse
indices, empty/orphaned/failed components, marker wrap through 20 moves,
failed prefixes, two movement RPCs in one packet, actor versus subobject-zero
identity, enabled/disabled collection parity, buffer reuse and packet-local
RPC ordinals while the decode pass carries cumulative statistics. A network test
reassembles three fragments with packet IDs 7, 19 and 41, then processes an
ordinary packet 43, establishing the actual initial/completion identities and
ensuring the previous fragment origin cannot leak into the next block.

```sh
cargo +1.86.0 test -p vrf-movement --locked
cargo +1.86.0 test -p vrf-net --locked
cargo +1.86.0 test -p vrfkit --no-default-features --locked
```

The synthetic tests do not establish support for
previously unobserved game builds or reference emission contracts.

A regression test covers a packet-local RPC ordinal that once came from a
cumulative counter. The earlier five-build measurements predate that fix.

# Movement inputs from the replay

The ordinary `movement.parquet` has position, view angles and velocity.
It omits three input words and several flags carried on the same move.
Use [the Rust reader](MOVEMENT_PROVENANCE.md#optional-move-fields) to
retain those fields without changing the export schema. The moving actor
can be a character, a summoned pawn or a separate targeting form. It has a
different identity from the controller that sends the RPC.

## Check the wire samples

Build a local reader with the same parser as the export. Set `--reader`
to the executable you just built. This path selects a program to **run**.
Keep derived records private along with the source replay.

```bash
cargo +1.86.0 build --locked --release -p vrfkit --no-default-features --example movement_wire
```

The example streams main samples over a private binary pipe. Each record
carries the 14 ordinary movement fields, the additional values and the
[transport and update coordinates](MOVEMENT_PROVENANCE.md). The reader
preserves an absent object reference, absent optional byte and absent
variant flag separately from zero or false. The Python consumer checks
the build, physical row count, all 14 columns in order (including binary32
bits for signed zero), lost block count and movement sink counters. Missing,
surplus, reordered or changed ordinary samples fail the comparison. Rows
with identical ordinary columns remain distinguishable by position in the
stream. Do not associate a separate replay by clock or row count alone.

`tools/movement_wire.py` exposes `read(replay, reader, export, manifest,
visit)`. The callback gets a starting zero-based row ordinal and up to
65,536 rows at a time. Keep any files provisional until the call returns.
A successful return includes the count and hashes of the replay and
reader, checked before and after the read. The pipe is internal to these
tools. Save the original replay to preserve complete component and RPC
payloads, including bit windows that have no decoded sample.

An independent bit reader and the optional replay reader agreed on all
31,246,238 main samples in a one-replay-per-build pilot over 29 builds.
This included 92,279 samples whose source packet and completion packet
differed. Each sample also matched the ordinary columns and separately
captured extra words. No checkpoint samples appeared in this pilot.

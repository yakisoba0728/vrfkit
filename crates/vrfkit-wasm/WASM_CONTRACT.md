# Local replay conversion for vrfview

The package `@vrfkit/browser` is an ES module for a fresh dedicated worker.
ABI 1 produces a single anonymous `vrfview` v1 document at 12 Hz from the
main stream. Checkpoints are skipped. The caller owns admission, confirmation,
progress display, cancellation, validation, memory cleanup and installation.
Never pass a path, filename, URL or replay-derived exception to a UI or log.

## Entry points

```ts
export type ReadAt = (offset: number, length: number) => Uint8Array
export type Progress = (phase: 1 | 2 | 3, done: number, total: number) => void
export function abi_version(): number
export function convert_vrf_to_vrfview_json(
  fileBytes: number, readAt: ReadAt, progress: Progress, redact?: true
): Uint8Array
```

Load `vrfkit_wasm.js` lazily after admission. Initialize once with the
generated default export, `await init({module_or_path: response})`, where
`response` is the successful same-origin response for `vrfkit_wasm_bg.wasm`
served as `application/wasm`. A compiled WebAssembly.Module or module bytes
also work. Check `abi_version() === 1` before conversion. The initializer
returns the low-level exports including `memory` for high-water checks.
Call the named JS functions above. The raw exports use internal reference
tables and have a different calling convention.

1. Admit one local, immutable, nameless Blob. Use `Number.isSafeInteger` on
   its size. Accept 1 through 67,108,864 bytes inclusive. Require explicit
   user confirmation starting at 50,331,648 bytes. Reject a mixed selection,
   a remote input or a compressed outer file before loading the worker.
2. Conversion is synchronous. Read both passes from that Blob with the same
   callback. A worker can use `new Uint8Array(reader.readAsArrayBuffer(blob.slice(offset, offset + length)))`
   with a `FileReaderSync`. Return a fresh, exact-length, zero-offset view of
   a fixed nonshared ArrayBuffer. An input range has 1 through 262,144 bytes.
   The reader can seek backwards and skip ranges. Avoid whole-file reads.
3. A progress callback must return `undefined`. Phases 1 (evidence) and 2
   (motion) each start at `(phase, 0, fileBytes)` and report logical offsets
   through `(phase, fileBytes, fileBytes)`. Phase 3 (assembly) reports
   `(3, 0, 0)` once. Throttle display updates in JS. A Promise is invalid for
   either callback. To cancel synchronous work, terminate the worker.
4. Omit the last argument or use primitive `true`. Any other value except
   `undefined` fails before input I/O. No path, rate, checkpoint, debug or
   unredacted option exists.
5. On success transfer the returned `Uint8Array.buffer` with a transfer list
   and terminate the decoder before parsing. The array covers its entire
   independent JS buffer. It contains UTF-8 JSON with no gzip, BOM or trailing
   newline. Appending a single LF gives the native CLI byte representation.
6. Validate the bytes, schema, counters, limits and allowlisted strings
   against `browser-policy.json` before installing. Require format `vrfview`,
   version 1 and provenance `source: "vrfkit"`, `projection: "native"`,
   `redacted: true`, `sampleHz: 12` and the pinned producer version.
   Label player number n exactly `Player n`. A known map URL is a catalog
   token only. Never fetch it. Even anonymous play patterns can be recognizable.

## Limits and failure handling

One nonshared linear memory has a maximum of 4,096 standard pages (256 MiB).
The soft stop at 3,840 pages (240 MiB) applies at range and progress callbacks
and before success. Check memory again in the host. JS heap, artwork, the old
match, result bytes and browser overhead are separate allocations.

The index includes all raw moves in 256-row blocks. Limits include 8,192
pending mapped moves, 384,000 retained samples, 64 players, 256 rounds, 4,096
mapped resets, 128,000 states, 65,536 events and 16,384 loadouts. JSON is
capped at 33,554,432 bytes. Never truncate or publish a partial result.

The JS binding throws a number on an application failure. Match only the
exact integers below, without coercion. Discard the worker on a trap, an
exception of another type, protocol failure, timeout, stale job or cancellation.
Never display thrown text or infer a specific cause from an unclassified trap.
Keep the previous match and offer local native CLI conversion on failure.

| Code | Name | Trigger |
| ---: | --- | --- |
| 1 | INPUT_SIZE | Empty, nonnumeric, fractional, nonfinite or over 64 MiB |
| 2 | READ | Invalid range, exception, short input, changed extent or pass mismatch |
| 3 | CONTAINER | Bad replay framing, metadata or Event structure |
| 4 | VERSION | Unsupported build or format version |
| 5 | ENCRYPTED | Encrypted material |
| 6 | DECODE | Codec, frame or inconsistent gameplay evidence |
| 7 | ROSTER | Missing or rejected identity evidence |
| 8 | MOVEMENT | No valid movement for unambiguous players |
| 9 | TIMING | Invalid clock or round ordering |
| 10 | BUDGET | Resource, memory, work or projection limit |
| 11 | ORDER_LIMIT | Pending movement would exceed 8,192 |
| 12 | OUTPUT_LIMIT | Redacted JSON would exceed 32 MiB |
| 13 | PRIVACY | Redaction refused |
| 14 | CALLBACK | Invalid progress response or progress exception |
| 15 | SERIALIZE | Serialization failure or second-write length mismatch |

## Synthetic inputs

Set `VRFKIT_SYNTH_DIR` to an empty private directory outside the source tree.
Run `cargo +1.86.0 test --locked -p vrfkit-wasm --test fixture emit_browser_fixture -- --exact`.
One test produces `plain.bin`, `stored.bin` and the matching native JSON
goldens `plain.json` and `stored.json`. These exercise a split packet, two
skipped checkpoints, a late roster and a final correction. Pass only the bytes
to the worker. Remove all four files after the test.

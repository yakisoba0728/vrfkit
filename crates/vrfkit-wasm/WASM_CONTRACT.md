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

Each traversal also checks the following limits.

| Resource | Inclusive maximum |
| --- | --- |
| Header payload and following chunk count | 1 MiB and 65,536 chunks |
| ReplayData payload, declared plain size, total plain size | 32 MiB, 32 MiB, 512 MiB |
| Event payload and total Event bytes | 1 MiB and 16 MiB |
| Schema groups, slots, rebuilds, GUIDs and retained strings | 2,048, 262,144, 128, 131,072 and 16 MiB |
| Packets, fields, actors and raw moves | 2,000,000, 8,000,000, 1,000,000 and 4,194,304 |
| Borrowed fields and other packet rows with variable bytes | 8 MiB and 4 MiB per batch |

Pass A also allows 16,384 body bindings and 65,536 boundary inputs. Pass B
checks block minima and compatible summary counters. These checks assume an
immutable Blob. They cannot establish that two arbitrary callbacks return
identical content. Parser staging and projection count checks operate on
decoded data. The module memory maximum is the allocation backstop.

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

## Building and verifying the package

Build from a clean checkout. Use Python 3.11 or later, Rust 1.86.0 including
its standard library notices and the `wasm32-unknown-unknown` target,
`wasm-bindgen-cli` 0.2.126, Binaryen 123 (`wasm-opt`) and Node 26. The CLI
can be installed using a newer host compiler. The library uses Rust 1.86.0.
Set `OUT` to a private directory outside the source tree. Both the package
directory and the adjacent tarball and digest must be new.

```sh
rustup target add --toolchain 1.86.0 wasm32-unknown-unknown
cargo +stable install --locked --version 0.2.126 wasm-bindgen-cli
python3 crates/vrfkit-wasm/build.py --out-dir "$OUT/pkg"
(cd "$OUT" && sha256sum -c vrfkit-browser-*.tgz.sha256)
```

The script audits the locked target graph, verifies the linked imports and
memory limits, instantiates the optimized ES module and exercises the actual
binding against native synthetic fixtures. It generates a private, script-free
`@vrfkit/browser` package, a deterministic npm-format tarball and a SHA-256
sidecar covering the tarball and every file. Check the digest against the
trusted pin before extracting. Require the exact source revision and version
in `build.json`. An untagged local handoff has `tag: null`. Preserve the
licenses and notices when distributing the JS and Wasm assets.

## Independent ABI check

Set `VRFKIT_SYNTH_DIR` to an empty private directory outside the source tree.

```sh
export VRFKIT_SYNTH_DIR
cargo +1.86.0 test --locked -p vrfkit-wasm --test fixture
node crates/vrfkit-wasm/tests/module.mjs "$OUT/pkg"
node crates/vrfkit-wasm/tests/abi.mjs "$OUT/pkg" "$VRFKIT_SYNTH_DIR"
```

The `emit_browser_fixture` test produces `plain.bin`, `stored.bin` and the
matching native goldens `plain.json` and `stored.json`. These exercise a split
packet, two skipped checkpoints, a late roster and a final correction. A
separate test writes `order-limit.bin` for error 11. Pass only bytes to the
worker. Remove all five files after the test. The build script runs these
checks in a temporary directory and removes it automatically.

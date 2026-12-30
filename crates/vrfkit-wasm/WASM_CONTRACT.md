# @vrfkit/browser ABI 1

## Worker protocol

Use one fresh dedicated worker per immutable, local Blob. Reject remote
sources, mixed selections and outer compression. Check that the byte count
is a safe integer from 1 through 67,108,864. Obtain confirmation for inputs
of 50,331,648 bytes or more. Give the worker a nameless Blob, never a path,
file name, URL or user identity.

Load the ES module only after admission. Supply the generated default
initializer with an object containing `module_or_path`, either the successful
same-origin response for `vrfkit_wasm_bg.wasm` with MIME type
`application/wasm`, its bytes or a compiled WebAssembly module. The returned
exports include `memory`. Call the JS binding functions below. The low-level
exports use an internal calling convention.

```ts
export function abi_version(): number
export type ReadAt = (offset: number, length: number) => Uint8Array
export type Progress = (phase: 1 | 2 | 3, done: number, total: number) => void
export function convert_vrf_to_vrfview_json(
  fileBytes: number, readAt: ReadAt, progress: Progress, redact?: true
): Uint8Array
```

A worker can read the Blob synchronously with this callback.

```js
const reader = new FileReaderSync()
function readAt(offset, length) {
  return new Uint8Array(reader.readAsArrayBuffer(blob.slice(offset, offset + length)))
}
```

- Check `abi_version() === 1`. Redaction is mandatory. Omit the fourth
  argument or supply primitive `true` or `undefined`. All other values fail
  before either callback. There are no rate, checkpoint or debug options.
- Both callbacks run synchronously. A promise is invalid. Return an exact
  fresh Uint8Array over an entire fixed, unshared ArrayBuffer, starting at
  zero and disjoint from Wasm memory. Each miss requests the lesser of
  262,144 bytes and the remaining length. The reader may seek, skip
  checkpoint bodies and revisit offsets. Both passes must see identical
  bytes. Matching counters cannot prove that an arbitrary callback is stable.
- Progress must return `undefined`. Phases 1 (evidence) and 2 (motion) each
  start at zero and advance strictly to the input length, with that length
  as total. Progress describes logical positions, including skipped bytes.
  Assembly reports `(3, 0, 0)` once. Throttle UI updates on the host.
- A successful result is a transferable independent Uint8Array spanning its
  entire buffer. Transfer the buffer, then terminate the decoder before
  parsing. Decode as strict UTF-8 without BOM, gzip or final newline. Adding
  one LF must give the plain native CLI bytes at 12 Hz.
- Validate against the trusted `browser-policy.json` before installation.
  Require format `vrfview`, version 1, source `vrfkit`, projection `native`,
  redacted true, sampleHz 12 and the pinned producer version. Check all keys,
  counters, bounds and strings. Player labels are `Player n` using only
  local numbers. Map URLs are catalog tokens and must never be fetched.
  Anonymous play patterns may still be recognizable.

## Budgets

The module defines one unshared memory with a 4,096-page maximum (256 MiB).
It stops at 3,840 pages (240 MiB) around callbacks and before success.
Check high water on the host too. Budget separately for JS, the input Blob,
output, prior match and UI. Wasm reuses one input window. To detect reuse
across callbacks without additional module imports, this binding retains
JS buffer identities for the two passes. These can keep up to 512 windows
(128 MiB) alive in JS until the window reader drops.

| Per traversal | Inclusive cap |
| --- | --- |
| Header payload, following chunks | 1 MiB, 65,536 |
| ReplayData payload, declared plain, cumulative plain | 32 MiB, 32 MiB, 512 MiB |
| Event payload, aggregate Event bytes | 1 MiB, 16 MiB |
| Schema groups, slots, rebuilds | 2,048, 262,144, 128 |
| GUIDs, retained strings | 131,072, 16 MiB |
| Packets, fields, actors, raw moves | 2,000,000, 8,000,000, 1,000,000, 4,194,304 |
| Borrowed fields, other rows including variable storage per batch | 8 MiB, 4 MiB |

The viewer indexes future minima every 256 raw moves, checks them and the
pass summaries on reread, and allows at most 8,192 pending mapped moves.
Evidence allows 64 players, 16,384 bindings, 256 rounds and 65,536 boundary
inputs. Projection allows 384,000 samples, 4,096 mapped resets, 128,000
states, 65,536 events and 16,384 loadouts. Count JSON before allocating
the independent result. Enforce 33,554,432 bytes and check the exact length
again when writing. Never install a partial result.

## Errors

The binding throws an integer. Use strict equality without coercion.
Terminate the worker on cancellation, timeout, a stale job, protocol error,
trap or failure. Keep the prior match and offer local CLI conversion.
Never log or display thrown text, raw metadata or input-derived identifiers.

| Code | Name | Meaning |
| ---: | --- | --- |
| 1 | INPUT_SIZE | Invalid type, noninteger, nonfinite, zero, negative or over limit |
| 2 | READ | Bad range, read callback failure, changed extent or pass mismatch |
| 3 | CONTAINER | Invalid framing, metadata or Event structure |
| 4 | VERSION | Unsupported branch or version |
| 5 | ENCRYPTED | Encrypted replay |
| 6 | DECODE | Codec, frame or evidence failure |
| 7 | ROSTER | Unusable roster |
| 8 | MOVEMENT | No valid movement for identified players |
| 9 | TIMING | Invalid clock or round order |
| 10 | BUDGET | Memory, work or projection cap |
| 11 | ORDER_LIMIT | Pending movement exceeds 8,192 |
| 12 | OUTPUT_LIMIT | JSON exceeds 32 MiB |
| 13 | PRIVACY | Invalid redaction argument |
| 14 | CALLBACK | Progress threw or returned a value |
| 15 | SERIALIZE | Serialization failed or the byte count changed |

## Verification and packaging

Use Python 3.11+, Node 26, Rust 1.86.0 with the wasm32-unknown-unknown target
and standard library notices, wasm-bindgen-cli 0.2.126 and Binaryen 123.
The build checks the isolated locked graph, preserves the 268435456-byte
linker maximum, remaps paths and optimizes the web module. Run from the root.

```sh
python3 -B -S crates/vrfkit-wasm/build.py --boundary-only
```

This mode verifies package members and digests, checks memory and imports,
and runs the ABI in a real worker. It compares successful conversions with
native CLI bytes, verifies two identical archives and removes the staging
directory on exit.

To retain the package, choose a new directory outside a clean checkout
and leave both adjacent artifact names unused.

```sh
python3 -B -S crates/vrfkit-wasm/build.py --out-dir "$OUT/pkg"
(cd "$OUT" && sha256sum -c vrfkit-browser-*.tgz.sha256)
```

The private package has no install scripts. Check the archive against a
trusted digest before extracting, verify the exact revision and version in
`build.json` and preserve all notices. The tag is null for an untagged
revision. The adjacent digest covers the archive and each installed file.

To run the tests separately against the retained package, start in the same
checkout and set `OUT` as above. The Rust test writes four synthetic binaries.
The native CLI supplies comparison JSON for the three successful inputs at
12 Hz. The order-limit input only checks error 11. Keep all JSON bytes except
the CLI's single final LF. The subshell removes its private fixtures on exit.

```sh
(
  set -eu
  VRFKIT_SYNTH_DIR=$(mktemp -d)
  export VRFKIT_SYNTH_DIR
  trap 'rm -rf "$VRFKIT_SYNTH_DIR"' EXIT
  cargo +1.86.0 test --locked -p vrfkit-wasm --test contract
  python3 -B -S -c '
import os, pathlib, subprocess
root = pathlib.Path(os.environ["VRFKIT_SYNTH_DIR"])
cli = ["cargo", "+1.86.0", "run", "--locked", "-p", "vrfkit", "--bin", "vrfkit",
       "--", "vrfview", "--sample-hz", "12", "--"]
for label in ("plain", "stored", "at-limit"):
    data = subprocess.check_output([*cli, root / (label + ".bin")])
    if not data.endswith(b"\n") or data[:-1].endswith((b"\n", b"\r")):
        raise ValueError("Invalid native document terminator")
    (root / (label + ".json")).write_bytes(data[:-1])
'
  node crates/vrfkit-wasm/tests/module.mjs "$OUT/pkg"
  node crates/vrfkit-wasm/tests/abi.mjs "$OUT/pkg" "$VRFKIT_SYNTH_DIR"
)
```

# @vrfkit/node

Native Node-API 8 bindings for the vrfkit replay reader. The package exposes
CommonJS and named ESM exports and includes TypeScript declarations. It uses
the native Rust engine with gzip enabled. There are no runtime npm dependencies.

## Build from the repository

Use Node.js 18 or newer, Rust 1.86.0 and the host's Rust linker. In
`crates/vrfkit-node`, run

```sh
npm run build
npm test
npm pack
```

The build script finds Cargo's release library and stages it as
`vrfkit-node.node` beside `index.js`. The tests generate small fixtures with
`vrf-testkit` and exercise the loaded addon. The package tarball includes the
**current platform's binary**. Build and pack on each deployment platform.
Install the matching tarball into the consuming application. TypeScript
projects need the Node.js types (`@types/node`).

Keep the package external to JavaScript bundlers. Ship the native file next
to the entry point and load it in a Node process. In Electron keep the native
file unpacked. For a Next.js route use the Node.js runtime.

## Example

```js
import { gameplayPath, validatePath, toVrfviewBytes } from '@vrfkit/node';

export async function summarize(path) {
  const check = await validatePath(path);
  if (!check.passed) return { verdict: check.verdict, details: JSON.parse(check.report) };
  return JSON.parse(await gameplayPath(path));
}

export function viewer(upload) {
  return toVrfviewBytes(upload, { sampleHz: 12, gzip: true });
}
```

## API

`abiVersion()` returns 1. `version()` returns the addon package version.
`supportedBuilds()` returns a fresh array of the engine's supported branch strings.

Each `Path` method accepts a regular file path as a string. Each `Bytes` method
accepts a `Buffer` or `Uint8Array` and reads only the given view.

| Methods | Promise result |
| --- | --- |
| `inspectPath`, `inspectBytes` | JSON string containing file size, replay information, header fields and chunk counts |
| `validatePath`, `validateBytes` | `{ passed, verdict, report }` with a boolean, verdict label and JSON report string |
| `gameplayPath`, `gameplayBytes` | Redacted gameplay v1 JSON string |
| `timelinePath`, `timelineBytes` | Public timeline JSON string ending in LF |
| `toVrfviewPath`, `toVrfviewBytes` | Redacted vrfview v1 JSON as a `Buffer`, optionally gzip compressed |

`inspectPathSync` and `inspectBytesSync` return the same inspection string
synchronously. They block the calling thread.

Inspection and validation accept an optional second argument
`{ redact: true }` by default. Set `redact: false` only for private use.
Inspection then includes the friendly name, timestamp, GUID, platform and
branch. Validation includes the branch. Neither report includes roster text,
raw diagnostics, encryption keys or opaque header data.

Inspection checks the physical container and can describe an unknown build.
Validation checks ReplayData content blocks and skips checkpoints. It
resolves to `passed`, `failed` or `no_content_blocks` in `verdict`.
Only `passed` sets the boolean to true. A structurally unreadable replay
rejects. A valid replay can still lack the roster or movement needed for a
viewer bundle.

Timeline methods accept a category string as the optional second argument.
For example, `await timelinePath(path, "gameplay,damage,melee")` collects
those three categories in one main-stream read. Omit the argument or use
`"all"` for the original 23 categories and JSON schema version 1. Use
`"everything"` for all 34. Any added category selects version 2. Supply
unique names and use presets alone. Invalid selections reject with
`ERR_VRF_ARGUMENT`. A refused category fails the read.

Viewer options default to `{ sampleHz: 12, gzip: false }`. Use an integer
from 0 through 1000. Zero retains every distinct timestamp. Both gameplay
and viewer JSON end with one LF. Decompressing the gzip member yields the
exact plain viewer bytes.

## Input lifetime and limits

Inputs may contain **1 through 268,435,456 bytes (256 MiB)**. Viewer output
is bounded at 512 MiB after the selected encoding. Timelines are limited to
1,000,000 events and the current Node runtime's `buffer.constants.MAX_STRING_LENGTH`.
An oversized result rejects with `ERR_VRF_LIMIT`. The engine's structural
limits also apply.

All asynchronous file I/O, replay parsing, projection, JSON serialization
and compression run on libuv workers. Path calls keep a checked file handle
and avoid copying the full replay. Prefer them for large files. Byte calls
copy into owned Rust memory in chunks of at most 2 MiB, yielding between
chunks. Keep the input file or byte view unchanged until its promise settles.
Each concurrent byte call has its own copy. Limit in-flight uploads to fit
your server's memory budget and shared worker pool.

## Errors

Async calls reject with an `Error`. Sync calls throw. Check `error.code`
instead of parsing the message. Replay failures use fixed messages and omit
the input path and replay contents.

| Code | Meaning |
| --- | --- |
| `ERR_VRF_ARGUMENT` | Invalid path, byte view or options, or the input view changed during staging |
| `ERR_VRF_EMPTY` | Empty input |
| `ERR_VRF_TOO_LARGE` | Input exceeds 256 MiB |
| `ERR_VRF_IO` | Unavailable file or I/O failure |
| `ERR_VRF_CONTAINER` | Invalid or truncated container |
| `ERR_VRF_UNSUPPORTED` | Unmeasured build |
| `ERR_VRF_DECODE` | Replay or projection could not be decoded |
| `ERR_VRF_LIMIT` | Processing or output limit |
| `ERR_VRF_INTERNAL` | Internal failure caught at the native boundary |

## License

Apache-2.0. The package includes the repository license and notices in
`licenses/` and the binding-specific notices in [NOTICE.node.md](NOTICE.node.md).

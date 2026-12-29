# vrfkit C ABI v1

Build this standalone workspace from the repository root with Rust 1.86 or later.

```sh
cargo build --locked --release --manifest-path crates/vrfkit-ffi/Cargo.toml
```

Use [include/vrfkit.h](include/vrfkit.h) and link against `vrfkit_ffi`. Cargo
writes the shared, static and Rust libraries in `crates/vrfkit-ffi/target/release`
unless `CARGO_TARGET_DIR` overrides the target directory. Integrators using
a parent workspace with a `crates/*` member glob must exclude
`crates/vrfkit-ffi` from that workspace.

## Calling from native code

```c
#include "vrfkit.h"
#include <stdio.h>

int inspect(const char *path) {
    if (vrfkit_abi_version() != VRFKIT_ABI_VERSION) return 1;
    VrfkitBuffer buf;
    VrfkitStatus status = vrfkit_inspect_path(path, true, &buf);
    if (status != VRFKIT_STATUS_OK) {
        fprintf(stderr, "%s\n", vrfkit_status_message(status));
        return 1;
    }
    size_t written = fwrite(buf.ptr, 1, buf.len, stdout);
    vrfkit_buffer_free(buf);
    return written == buf.len ? 0 : 1;
}
```

Use the C calling convention, unsigned 32-bit status values, one-byte
booleans on common platforms, and a native pointer followed by a native
`size_t`. Pass the buffer by value to free. Copy the bytes before releasing
if the host needs them later. Never treat an output as a C string. Status
messages are static ASCII strings owned by the library. No error details,
input paths or panic payloads are returned.

All calls are synchronous. Rust unwinding panics during report generation
produce `VRFKIT_STATUS_INTERNAL_PANIC` and an empty buffer. Keep panic unwinding
enabled. The library leaves Rust's panic hook unchanged, so a hook may log to
stderr before a panic is caught. Invalid pointers, aborts, stack exhaustion
and allocator aborts cannot be recovered through this API.

## Outputs

`vrfkit_version` returns the UTF-8 package version. The following compact
UTF-8 JSON reports have `schema_version` 1. They are projections of the
public Rust reader APIs. Ignore unknown fields and use keys independently
of their order.

* **Inspect** uses `CheckpointReader::open` to read metadata and index
  checkpoint headers. It returns `checkpoint_count`, `replay_info` (duration
  in `length_in_ms`, compression, encryption, friendly name and timestamp
  ticks), and `header` (network and replay versions). Redaction sets
  `friendly_name`, `timestamp_ticks` and `replay_version.branch` to null.
  Session IDs and encryption keys are always omitted.
* **Validate** uses `ReplayReader::read_path`. Check `block_verdict` even on
  success. Only `passed` indicates successful block validation. Other values
  are `failed`, `no_content_blocks` and `unknown`. The report counts frames,
  packets, replay data chunks, events, unknown chunks, skipped checkpoints,
  partial rows and decode errors. Checkpoint payloads are skipped.
* **Gameplay** uses `gameplay::read_path`. It includes `block_verdict`,
  `players`, played `rounds`, `deaths`, and counts of `awarded_rounds` and
  `unknown_events`. Deaths reference players through replay-local numeric
  `player_state` values in `killer` and `victim`. Unresolved references,
  unknown teams and missing round observations can be null. Times are in
  milliseconds.

**Vrfview** returns the exact bytes of `Bundle::write_json` or
`Bundle::write_gzip`. Use a binary-safe host buffer. The compressed stream
includes a newline after the JSON document. Sampling at zero retains every
distinct timestamp. Movement and events can still be recognizable.

## Verification

From this crate directory on Linux, run the Rust tests and C smoke test.

```sh
cargo test --locked
cargo build --locked
lib="${CARGO_TARGET_DIR:-$PWD/target}/debug"
cc -std=c11 -Wall -Wextra -Werror -Iinclude tests/c_smoke.c \
   -L"$lib" -Wl,-rpath,"$lib" -lvrfkit_ffi -o "$lib/c_smoke"
"$lib/c_smoke"
```

For an opt-in parity check, set `VRFKIT_FFI_REPLAY` to a single small replay
with a supported roster and movement, then run
`cargo test --locked --test abi real_replay -- --ignored`. The test compares
both vrfview encodings byte for byte and checks summary fields without
printing replay content.

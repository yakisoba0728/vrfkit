# Vrfkit.Net

This managed package targets .NET 8 and can be referenced by .NET 8, 9 and 10
applications. Deploy a matching native `vrfkit_ffi` shared library with ABI 1
buffer support separately. Earlier ABI 1 libraries lack the byte entry points.

## Build, test and pack

Run from the vrfkit repository root on Linux with Rust 1.86.0 and the .NET 8 SDK.

```sh
export CARGO_TARGET_DIR="$PWD/target/ffi"
cargo +1.86.0 build --manifest-path crates/vrfkit-ffi/Cargo.toml --release --locked
export LD_LIBRARY_PATH="$CARGO_TARGET_DIR/release${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
cd bindings/csharp
dotnet test Vrfkit.Net.Tests -c Release
dotnet pack Vrfkit.Net -c Release
```

On Windows x64, run in PowerShell from the repository root with the MSVC
Rust toolchain and the .NET 8 SDK. The test host needs the .NET 8 runtime
even if a newer SDK is installed.

```powershell
if (!$env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR = "$PWD\target\ffi" }
cargo +1.86.0 build --manifest-path crates/vrfkit-ffi/Cargo.toml --release --locked
$lib = (Resolve-Path "$env:CARGO_TARGET_DIR\release").Path
$env:PATH = "$lib;$env:PATH"
dotnet test bindings/csharp/Vrfkit.Net.Tests -c Release
```

The NuGet package contains the managed library and XML documentation.
Put `libvrfkit_ffi.so`, `libvrfkit_ffi.dylib` or `vrfkit_ffi.dll` beside the
application or in the platform's native library search path. Match the
process architecture. Include the repository license and notices when
redistributing the native library.

## Read a replay

```csharp
using System.Text.Json;
using Vrfkit.Net;

static bool IsValid(byte[] replay)
{
    using var report = JsonDocument.Parse(Replay.ValidateBytes(replay));
    return report.RootElement.GetProperty("block_verdict").GetString() == "passed";
}
```

| File | Memory | Managed result |
| --- | --- | --- |
| `Replay.InspectPath(path)` | `Replay.InspectBytes(data)` | Metadata JSON. The default `redact: true` hides identifiers. |
| `Replay.ValidatePath(path)` | `Replay.ValidateBytes(data)` | Main-stream report. Check the verdict as shown above. |
| `Replay.GameplayPath(path)` | `Replay.GameplayBytes(data)` | Gameplay JSON with local player references. |
| `Replay.VrfviewPath(path, 12, true)` | `Replay.VrfviewBytes(data, 12, true)` | Redacted gzip. The defaults are 12 Hz and plain JSON. |

All readers return independent `byte[]` copies. The wrapper releases native
outputs even if copying fails. Keep the file or byte array unchanged during
the synchronous call. In-memory input is limited to 256 MiB. Viewer rates
are 0 for all timestamps or 1 to 1000 Hz. Plain JSON uses UTF-8.

Catch `VrfkitException` and inspect `Status` for native failures. Empty and
oversized input yield status 5 with valid options. Null arguments,
embedded path NULs and invalid UTF-16 paths throw argument exceptions.
`Replay.AbiVersion`, `Replay.Version` and `Replay.StatusMessage(code)` expose
native diagnostics. Tests use only synthetic data.

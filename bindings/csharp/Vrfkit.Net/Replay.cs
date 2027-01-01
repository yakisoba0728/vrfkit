using System.Runtime.InteropServices;
using System.Text;

namespace Vrfkit.Net;

/// <summary>Synchronous reader for stable files and immutable replay buffers.</summary>
/// <remarks>Returns managed copies. Native failures throw <see cref="VrfkitException"/>.</remarks>
public static class Replay
{
    /// <summary>Inclusive limit for in-memory readers, in bytes.</summary>
    public const int MaxInputBytes = 256 * 1024 * 1024;

    private static readonly UTF8Encoding StrictUtf8 = new(false, true);

    /// <summary>Native interface revision.</summary>
    public static uint AbiVersion => Native.vrfkit_abi_version();

    /// <summary>Native package version.</summary>
    public static string Version => Encoding.UTF8.GetString(Copy(Native.vrfkit_version(out var output), output));

    /// <summary>Copies a borrowed native status message into a managed string.</summary>
    public static string StatusMessage(VrfkitStatus status) =>
        Marshal.PtrToStringUTF8(Native.vrfkit_status_message(status)) ?? "unknown status";

    /// <summary>Returns UTF-8 metadata JSON. Disabling redaction can expose replay identifiers.</summary>
    public static byte[] InspectPath(string path, bool redact = true) =>
        Copy(Native.vrfkit_inspect_path(CheckPath(path), redact, out var output), output);

    /// <summary>Inspects an in-memory replay with the same redaction as <see cref="InspectPath"/>.</summary>
    public static byte[] InspectBytes(byte[] data, bool redact = true) =>
        Copy(Native.vrfkit_inspect_bytes(Input(data), (nuint)data.Length, redact, out var output), output);

    /// <summary>Returns validation JSON. Only a block_verdict of passed indicates success.</summary>
    public static byte[] ValidatePath(string path) =>
        Copy(Native.vrfkit_validate_path(CheckPath(path), out var output), output);

    /// <summary>Returns the same validation JSON as <see cref="ValidatePath"/>.</summary>
    public static byte[] ValidateBytes(byte[] data) =>
        Copy(Native.vrfkit_validate_bytes(Input(data), (nuint)data.Length, out var output), output);

    /// <summary>Returns gameplay JSON using replay-local player references.</summary>
    public static byte[] GameplayPath(string path) =>
        Copy(Native.vrfkit_gameplay_path(CheckPath(path), out var output), output);

    /// <summary>Returns the same gameplay JSON as <see cref="GameplayPath"/>.</summary>
    public static byte[] GameplayBytes(byte[] data) =>
        Copy(Native.vrfkit_gameplay_bytes(Input(data), (nuint)data.Length, out var output), output);

    /// <summary>Returns redacted viewer JSON or gzip. Use 0 for all timestamps or 1 to 1000 Hz.</summary>
    public static byte[] VrfviewPath(string path, ushort sampleHz = 12, bool gzip = false) =>
        Copy(Native.vrfkit_vrfview_path(CheckPath(path), sampleHz, gzip, out var output), output);

    /// <summary>Returns the same viewer JSON or gzip as <see cref="VrfviewPath"/>.</summary>
    public static byte[] VrfviewBytes(byte[] data, ushort sampleHz = 12, bool gzip = false) =>
        Copy(Native.vrfkit_vrfview_bytes(Input(data), (nuint)data.Length, sampleHz, gzip, out var output), output);

    private static string CheckPath(string path)
    {
        ArgumentNullException.ThrowIfNull(path);
        if (path.Contains('\0'))
            throw new ArgumentException("Path contains NUL.", nameof(path));
        // Reject unpaired surrogates before the marshaler can replace them.
        _ = StrictUtf8.GetByteCount(path);
        return path;
    }

    private static byte[] Input(byte[] data)
    {
        ArgumentNullException.ThrowIfNull(data);
        if (data.Length > MaxInputBytes)
            throw new VrfkitException(VrfkitStatus.Replay);
        // A non-null address with length zero denotes a malformed replay.
        return data.Length == 0 ? [0] : data;
    }

    private static byte[] Copy(VrfkitStatus status, Native.Buffer output)
    {
        if (status != VrfkitStatus.Ok)
            throw new VrfkitException(status);
        try
        {
            if (output.Length > (nuint)Array.MaxLength)
                throw new OverflowException("Native output exceeds the managed array limit.");
            var bytes = new byte[(int)output.Length];
            if (bytes.Length != 0)
                Marshal.Copy(output.Pointer, bytes, 0, bytes.Length);
            return bytes;
        }
        finally
        {
            // The pair must be returned by value, including if allocation fails.
            Native.vrfkit_buffer_free(output);
        }
    }
}

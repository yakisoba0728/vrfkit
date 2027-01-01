using System.Runtime.InteropServices;

namespace Vrfkit.Net;

internal static class Native
{
    private const string Library = "vrfkit_ffi";
    private const CallingConvention Cdecl = CallingConvention.Cdecl;

    [StructLayout(LayoutKind.Sequential)]
    internal struct Buffer
    {
        internal nint Pointer;
        internal nuint Length;
    }

    [DllImport(Library, CallingConvention = Cdecl, ExactSpelling = true)]
    internal static extern uint vrfkit_abi_version();

    [DllImport(Library, CallingConvention = Cdecl, ExactSpelling = true)]
    internal static extern nint vrfkit_status_message(VrfkitStatus status);

    [DllImport(Library, CallingConvention = Cdecl, ExactSpelling = true)]
    internal static extern VrfkitStatus vrfkit_version(out Buffer output);

    [DllImport(Library, CallingConvention = Cdecl, ExactSpelling = true)]
    internal static extern void vrfkit_buffer_free(Buffer output);

    [DllImport(Library, CallingConvention = Cdecl, ExactSpelling = true)]
    internal static extern VrfkitStatus vrfkit_inspect_path(
        [MarshalAs(UnmanagedType.LPUTF8Str)] string path,
        [MarshalAs(UnmanagedType.I1)] bool redact, out Buffer output);

    [DllImport(Library, CallingConvention = Cdecl, ExactSpelling = true)]
    internal static extern VrfkitStatus vrfkit_inspect_bytes(
        [In] byte[] data, nuint length, [MarshalAs(UnmanagedType.I1)] bool redact, out Buffer output);

    [DllImport(Library, CallingConvention = Cdecl, ExactSpelling = true)]
    internal static extern VrfkitStatus vrfkit_validate_path(
        [MarshalAs(UnmanagedType.LPUTF8Str)] string path, out Buffer output);

    [DllImport(Library, CallingConvention = Cdecl, ExactSpelling = true)]
    internal static extern VrfkitStatus vrfkit_validate_bytes([In] byte[] data, nuint length, out Buffer output);

    [DllImport(Library, CallingConvention = Cdecl, ExactSpelling = true)]
    internal static extern VrfkitStatus vrfkit_gameplay_path(
        [MarshalAs(UnmanagedType.LPUTF8Str)] string path, out Buffer output);

    [DllImport(Library, CallingConvention = Cdecl, ExactSpelling = true)]
    internal static extern VrfkitStatus vrfkit_gameplay_bytes([In] byte[] data, nuint length, out Buffer output);

    [DllImport(Library, CallingConvention = Cdecl, ExactSpelling = true)]
    internal static extern VrfkitStatus vrfkit_vrfview_path(
        [MarshalAs(UnmanagedType.LPUTF8Str)] string path, ushort sampleHz,
        [MarshalAs(UnmanagedType.I1)] bool gzip, out Buffer output);

    [DllImport(Library, CallingConvention = Cdecl, ExactSpelling = true)]
    internal static extern VrfkitStatus vrfkit_vrfview_bytes(
        [In] byte[] data, nuint length, ushort sampleHz,
        [MarshalAs(UnmanagedType.I1)] bool gzip, out Buffer output);
}

namespace Vrfkit.Net;

/// <summary>Result codes defined by the native C ABI.</summary>
public enum VrfkitStatus : uint
{
    /// <summary>A result is available.</summary>
    Ok = 0,
    /// <summary>A required pointer was null.</summary>
    NullPointer = 1,
    /// <summary>The path was invalid UTF-8.</summary>
    InvalidUtf8 = 2,
    /// <summary>The viewer sample rate exceeded 1000 Hz.</summary>
    InvalidRate = 3,
    /// <summary>The file could not be opened or read.</summary>
    Io = 4,
    /// <summary>Replay processing failed or the input exceeded the buffer limit.</summary>
    Replay = 5,
    /// <summary>The requested output could not be serialized.</summary>
    Serialization = 6,
    /// <summary>The native reader caught an internal panic.</summary>
    InternalPanic = 7,
}

/// <summary>A native reader error with a path-free message.</summary>
public sealed class VrfkitException : Exception
{
    /// <summary>The native failure code.</summary>
    public VrfkitStatus Status { get; }

    internal VrfkitException(VrfkitStatus status) : base(Replay.StatusMessage(status))
    {
        Status = status;
    }
}

using System.IO.Compression;
using System.Text;
using System.Text.Json;
using Xunit;

namespace Vrfkit.Net.Tests;

public sealed class ReplayTests
{
    [Fact]
    public void NativeVersionAndMessages()
    {
        Assert.Equal(1u, Replay.AbiVersion);
        Assert.True(Version.TryParse(Replay.Version, out _));
        Assert.Equal("ok", Replay.StatusMessage(VrfkitStatus.Ok));
        Assert.Equal("unknown status", Replay.StatusMessage((VrfkitStatus)uint.MaxValue));
    }

    [Fact]
    public void InvalidArgumentsAndNativeFailures()
    {
        static void Fails(VrfkitStatus expected, Func<byte[]> read)
        {
            var error = Assert.Throws<VrfkitException>(() => read());
            Assert.Equal(expected, error.Status);
            Assert.Equal(Replay.StatusMessage(expected), error.Message);
        }

        Assert.Throws<ArgumentNullException>(() => Replay.InspectBytes(null!));
        Assert.Throws<ArgumentNullException>(() => Replay.ValidatePath(null!));
        Assert.Throws<ArgumentException>(() => Replay.GameplayPath("test\0suffix"));
        Assert.Throws<EncoderFallbackException>(() => Replay.InspectPath("\ud800"));
        Fails(VrfkitStatus.Io, () => Replay.ValidatePath(""));
        Fails(VrfkitStatus.Replay, () => Replay.ValidateBytes([]));
        Fails(VrfkitStatus.Replay, () => Replay.GameplayBytes([1, 2, 3]));
        Fails(VrfkitStatus.InvalidRate, () => Replay.VrfviewBytes([0], 1001));
        Fails(VrfkitStatus.InvalidRate, () => Replay.VrfviewPath("", ushort.MaxValue));
    }

    [Fact]
    public void FileAndMemoryProjectionsMatch()
    {
        var text = File.ReadAllText(Path.Combine(AppContext.BaseDirectory, "viewer.txt"));
        var data = Convert.FromHexString(string.Concat(text.Where(c => !char.IsWhiteSpace(c))));
        var dir = Directory.CreateTempSubdirectory();
        try
        {
            // A valid surrogate pair must survive UTF-8 marshaling on Windows.
            var path = Path.Combine(dir.FullName, "test \uac00-\U0001F3AE");
            File.WriteAllBytes(path, data);
            foreach (var redact in new[] { true, false })
            {
                var metadata = Replay.InspectBytes(data, redact);
                Assert.Equal(Replay.InspectPath(path, redact), metadata);
                using var doc = JsonDocument.Parse(metadata);
                var name = doc.RootElement.GetProperty("replay_info").GetProperty("friendly_name");
                Assert.Equal(redact, name.ValueKind == JsonValueKind.Null);
            }
            Assert.Equal(Replay.ValidatePath(path), Replay.ValidateBytes(data));
            Assert.Equal(Replay.GameplayPath(path), Replay.GameplayBytes(data));
            var plain = Replay.VrfviewBytes(data, 0);
            Assert.Equal(Replay.VrfviewPath(path, 0), plain);
            var compressed = Replay.VrfviewBytes(data, 0, true);
            Assert.Equal(Replay.VrfviewPath(path, 0, true), compressed);
            using var gzip = new GZipStream(new MemoryStream(compressed), CompressionMode.Decompress);
            using var buffer = new MemoryStream();
            gzip.CopyTo(buffer);
            Assert.Equal(plain.Append((byte)'\n').ToArray(), buffer.ToArray());
        }
        finally
        {
            dir.Delete(recursive: true);
        }
    }
}

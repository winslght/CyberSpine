using System.Buffers;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using System.Text.Json;

namespace CyberSpine.WinUI;

internal enum RuntimeLogFilter : uint
{
    All = 0,
    Seen = 1,
    Judgement = 2,
    Execution = 3,
    Error = 4,
}

internal sealed record RuntimeLogReply(uint Version, string[] Lines, bool Limited, string? EmptyMessage);
internal sealed record AboutReply(uint Version, bool? Connected = null, string? ResidentVersion = null);

internal static partial class ResidentClient
{
    private const int LogOutputCapacity = 256 * 1024;
    private const int AboutOutputCapacity = 1024;

    [LibraryImport(Bridge, EntryPoint = "cyberspine_read_log_v1")]
    [UnmanagedCallConv(CallConvs = [typeof(CallConvCdecl)])]
    private static unsafe partial int ReadLogNative(RuntimeLogFilter filter, byte* output, uint capacity);

    [LibraryImport(Bridge, EntryPoint = "cyberspine_read_about_v1")]
    [UnmanagedCallConv(CallConvs = [typeof(CallConvCdecl)])]
    private static unsafe partial int ReadAboutNative(byte* output, uint capacity);

    private unsafe delegate int DiagnosticRead(byte* output, uint capacity);

    internal static unsafe RuntimeLogReply? ReadLog(RuntimeLogFilter filter)
    {
        var reply = ReadDiagnostic<RuntimeLogReply>(
            (output, capacity) => ReadLogNative(filter, output, capacity), LogOutputCapacity);
        return reply is { Version: 1, Lines: not null } ? reply : null;
    }

    internal static unsafe AboutReply ReadAbout()
    {
        var reply = ReadDiagnostic<AboutReply>(ReadAboutNative, AboutOutputCapacity);
        if (reply is { Version: 1, Connected: not null })
            return reply;

        // Older bridge DLLs can still check connectivity without reporting the version.
        return new AboutReply(1, StartupStatus(checkOwner: false) == ResidentStartupStatus.Ready);
    }

    private static unsafe T? ReadDiagnostic<T>(DiagnosticRead read, int capacity) where T : class
    {
        var buffer = ArrayPool<byte>.Shared.Rent(capacity);
        try
        {
            int length;
            fixed (byte* output = buffer)
                length = read(output, (uint)capacity);

            return length > 0 && length <= capacity
                ? JsonSerializer.Deserialize<T>(buffer.AsSpan(0, length), JsonOptions)
                : null;
        }
        catch (Exception error) when (error is DllNotFoundException or BadImageFormatException
            or EntryPointNotFoundException or FileNotFoundException or FileLoadException or JsonException)
        {
            return null;
        }
        finally
        {
            ArrayPool<byte>.Shared.Return(buffer);
        }
    }
}

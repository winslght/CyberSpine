using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using System.Text.Json;

namespace CyberSpine.WinUI;

internal sealed record ActivityBounds(long DayStartMs, long RetainedFromDayStartMs);
internal sealed record ActivityRevision(long AsOfMs, string Revision);
internal sealed record ActivityGapTotals(ulong NotRunningMs, ulong DiscardedMs, ulong CollectionErrorMs);
internal sealed record HistorySegment(string? App, long StartMs, ulong DurationMs, string? GapReason = null);
internal sealed record ActivityHistoryReply(string Status, ActivityBounds? Bounds = null,
    ActivityRevision? Snapshot = null, ulong? ActiveMs = null, ulong? LockedMs = null,
    ulong? UnassignedMs = null, AppTotal[]? Apps = null, bool MoreApps = false,
    HistorySegment[]? Segments = null, int? Offset = null, bool HasMore = false, ActivityGapTotals? Gaps = null);

internal static partial class ResidentClient
{
    [LibraryImport(Bridge, EntryPoint = "cyberspine_history_v1")]
    [UnmanagedCallConv(CallConvs = [typeof(CallConvCdecl)])]
    private static unsafe partial int ReadActivityNative(byte* request, uint requestLength,
        byte* output, uint capacity);

    internal static ActivityHistoryReply ReadActivitySummary(long? dayStartMs) =>
        ReadActivity(new { view = "summary", dayStartMs });

    internal static ActivityHistoryReply ReadActivityPage(ActivityBounds bounds, ActivityRevision snapshot,
        string scope, string? app, int offset, int limit) =>
        ReadActivity(new { view = "page", bounds.DayStartMs, snapshot, scope, app, offset, limit });

    internal static ActivityHistoryReply LocateActivity(long atMs, ActivityRevision snapshot, int limit) =>
        ReadActivity(new { view = "locate", atMs, snapshot, limit });

    private static unsafe ActivityHistoryReply ReadActivity<T>(T query)
    {
        var request = JsonSerializer.SerializeToUtf8Bytes(query, JsonOptions);
        Span<byte> payload = stackalloc byte[42 * 1024];
        try
        {
            int length;
            fixed (byte* input = request)
            fixed (byte* output = payload)
                length = ReadActivityNative(input, (uint)request.Length, output, (uint)payload.Length);

            if (length == -2)
                return new("disconnected");
            return length > 0 && length <= payload.Length
                ? JsonSerializer.Deserialize<ActivityHistoryReply>(payload[..length], JsonOptions) ?? new("unavailable")
                : new("unavailable");
        }
        catch (EntryPointNotFoundException)
        {
            return new("older_bridge");
        }
        catch (Exception error) when (error is DllNotFoundException or BadImageFormatException)
        {
            return new("disconnected");
        }
        catch (JsonException)
        {
            return new("unavailable");
        }
    }
}

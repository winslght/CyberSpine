using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using System.Text.Json;

namespace CyberSpine.WinUI;

internal sealed record ActivityBounds(long DayStartMs, long RetainedFromDayStartMs);
internal sealed record ActivityRevision(long AsOfMs, string Revision);
internal sealed record ActivityGapTotals(ulong NotRunningMs, ulong DiscardedMs, ulong CollectionErrorMs);
internal sealed record ActivityHistoryReply(string Status, ActivityBounds? Bounds = null,
    ActivityRevision? Snapshot = null, ulong? ActiveMs = null, HistorySegment[]? Segments = null,
    int? Offset = null, bool HasMore = false, ActivityGapTotals? Gaps = null, int? Total = null);

internal static partial class ResidentClient
{
    [LibraryImport(Bridge, EntryPoint = "cyberspine_history_v1")]
    [UnmanagedCallConv(CallConvs = [typeof(CallConvCdecl)])]
    private static unsafe partial int ReadActivityNative(byte* request, uint requestLength,
        byte* output, uint capacity);

    internal static ActivityHistoryReply ReadActivitySummary(long? dayStartMs) =>
        ReadActivity(new { view = "summary", dayStartMs });

    private static ActivityHistoryReply ReadActivityPage(ActivityBounds bounds, ActivityRevision snapshot,
        string scope, int offset, int limit) =>
        ReadActivity(new { view = "page", bounds.DayStartMs, snapshot, scope, offset, limit });

    private static ActivityHistoryReply ReadActivityRange(ActivityWindow range, ActivityRevision? snapshot,
        string scope, int offset, int limit) =>
        ReadActivity(new
        {
            view = "range", range = new { range.StartMs, range.EndMs }, snapshot, scope, offset, limit,
        });

    internal static (string Status, ActivityReport? Report) ReadActivityReport(
        ActivityBounds bounds, ActivityRevision dayRevision, bool classified, bool recent,
        CancellationToken cancellation)
    {
        const int pageSize = 200;
        const int maxSegments = 192_000; // HistoryQuery's MAX_HISTORY_SEGMENTS.
        var window = ActivityWindow.ForDay(bounds.DayStartMs, dayRevision.AsOfMs, recent);
        if (window.StartMs >= window.EndMs)
            return ("no_records", null);

        var scope = classified ? "timeline" : "recorded";
        var records = new List<HistorySegment>();
        var previousEnd = window.StartMs;
        ActivityRevision? revision = recent ? null : dayRevision;
        int? total = null;
        while (!cancellation.IsCancellationRequested)
        {
            var offset = records.Count;
            var page = recent
                ? ReadActivityRange(window, revision, scope, offset, pageSize)
                : ReadActivityPage(bounds, dayRevision, scope, offset, pageSize);
            if (page.Status != "page")
                return (page.Status == "no_records" && offset > 0 ? "changed" : page.Status, null);
            if (page is not { Snapshot: { } actualRevision, Segments: { } segments, Total: int actualTotal } ||
                page.Bounds != bounds || actualRevision.AsOfMs != window.EndMs ||
                (revision is not null && actualRevision != revision) || page.Offset != offset ||
                actualTotal < offset || actualTotal > maxSegments ||
                (total is not null && total != actualTotal) ||
                segments.Length != Math.Min(pageSize, actualTotal - offset) ||
                page.HasMore != (offset + segments.Length < actualTotal))
                return ("changed", null);

            revision = actualRevision;
            total = actualTotal;
            foreach (var segment in segments)
            {
                if (segment.StartMs < previousEnd || segment.StartMs >= window.EndMs || segment.DurationMs == 0 ||
                    segment.DurationMs > (ulong)(window.EndMs - segment.StartMs))
                    return ("unavailable", null);

                previousEnd = segment.EndMs;
                // Older history returns lock rows without a reason in the recorded scope.
                records.Add(!classified && segment is { App: null, GapReason: null }
                    ? segment with { GapReason = "locked" } : segment);
            }
            if (!page.HasMore)
                return records.Count == 0 ? ("no_records", null) : ("report", new ActivityReport(window, records));
        }
        return ("unavailable", null);
    }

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

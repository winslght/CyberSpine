using System.Buffers;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using System.Text.Json;

namespace CyberSpine.WinUI;

internal sealed record DailySummaryReply(uint Version, string? Kind, DailySummarySnapshot? Summary);
internal sealed record DailySummarySnapshot(long CapturedAtMs, ulong ActiveMs, ulong AwayMs,
    Segment[] Segments, int[] Focus, int[][] Interruptions);
internal sealed record DailySummaryResult(DailySummaryReply? Reply, string? Error);

internal static partial class ResidentClient
{
    // The complete reply uses the resident's existing daily-summary frame limit.
    private const int DailySummaryCapacity = 8 * 1024 * 1024;

    [LibraryImport(Bridge, EntryPoint = "cyberspine_daily_summary_v2")]
    [UnmanagedCallConv(CallConvs = [typeof(CallConvCdecl)])]
    private static unsafe partial int ReadDailySummaryNative(byte* output, uint capacity);

    internal static unsafe DailySummaryResult ReadDailySummary()
    {
        var payload = ArrayPool<byte>.Shared.Rent(DailySummaryCapacity);
        try
        {
            int length;
            fixed (byte* address = payload)
                length = ReadDailySummaryNative(address, DailySummaryCapacity);

            if (length <= 0 || length > DailySummaryCapacity)
                return new(null, "暂时读不到今天的记录。");
            var reply = JsonSerializer.Deserialize<DailySummaryReply>(payload.AsSpan(0, length), JsonOptions);
            return reply switch
            {
                { Version: 2, Summary: null } => new(null, "暂时读不到今天的记录。"),
                { Version: 2, Kind: ("empty" or "short" or "ready" or "same_app" or "longest") and var kind,
                    Summary: { } summary } when ValidSummaryEvidence(summary, kind) => new(reply, null),
                _ => new(null, "小结格式不兼容，请更新客户端。"),
            };
        }
        catch (Exception error) when (BridgeError(error))
        {
            return new(null, "小结组件缺失或版本不一致，请更新客户端。");
        }
        finally
        {
            ArrayPool<byte>.Shared.Return(payload, clearArray: true);
        }
    }

    private static bool ValidSummaryEvidence(DailySummarySnapshot summary, string kind)
    {
        if (summary is not { Segments: { } segments, Focus: { } focus, Interruptions: { } interruptions } ||
            segments.Length > 48_000 || segments.Any(segment => segment is null) ||
            focus.Length > 3 || focus.Any(index => index < 0 || index >= segments.Length) ||
            (kind == "same_app" && focus.Length != 3) || (kind == "longest" && focus.Length == 0))
            return false;

        var previousEnd = 0;
        foreach (var range in interruptions)
        {
            // Adjacent interruptions can share their foreground record.
            if (range is not [var start, var end] || start < previousEnd || end - (long)start < 2 ||
                end >= segments.Length)
                return false;
            previousEnd = end;
        }
        return true;
    }
}

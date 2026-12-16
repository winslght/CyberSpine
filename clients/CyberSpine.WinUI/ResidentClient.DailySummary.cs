using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using System.Text.Json;

namespace CyberSpine.WinUI;

internal sealed record DailySummaryReply(uint Version, DailySummarySnapshot? Summary);
internal sealed record DailySummarySnapshot(long CapturedAtMs, string State, ulong ActiveMs, ulong AwayMs,
    string? Conclusion, SummaryEvidence Focus, SummaryEvidence Active, SummaryEvidence Interruptions,
    SummaryEvidence Away);
internal sealed record SummaryEvidence(int Total, Segment[][] Groups);
internal sealed record DailySummaryResult(DailySummarySnapshot? Summary, string? Error);

internal static partial class ResidentClient
{
    [LibraryImport(Bridge, EntryPoint = "cyberspine_daily_summary_v1")]
    [UnmanagedCallConv(CallConvs = [typeof(CallConvCdecl)])]
    private static unsafe partial int ReadDailySummaryNative(byte* output, uint capacity);

    internal static unsafe DailySummaryResult ReadDailySummary()
    {
        Span<byte> payload = stackalloc byte[64 * 1024];
        try
        {
            int length;
            fixed (byte* address = payload)
                length = ReadDailySummaryNative(address, (uint)payload.Length);

            if (length <= 0 || length > payload.Length)
                return new(null, "暂时读不到今天的记录。");
            var reply = JsonSerializer.Deserialize<DailySummaryReply>(payload[..length], JsonOptions);
            return reply switch
            {
                { Version: 1, Summary: null } => new(null, "暂时读不到今天的记录。"),
                { Version: 1, Summary.State: "empty" or "short" or "ready" } => new(reply.Summary, null),
                _ => new(null, "小结格式不兼容，请更新客户端。"),
            };
        }
        catch (Exception error) when (BridgeError(error))
        {
            return new(null, "小结组件缺失或版本不一致，请更新客户端。");
        }
    }
}

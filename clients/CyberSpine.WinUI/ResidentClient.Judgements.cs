using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using System.Text.Json;

namespace CyberSpine.WinUI;

internal sealed record JudgementHistoryReply(string Status, int Limit = 0, Judgement[]? Rounds = null);

internal static partial class ResidentClient
{
    [LibraryImport(Bridge, EntryPoint = "cyberspine_judgement_history_v1")]
    [UnmanagedCallConv(CallConvs = [typeof(CallConvCdecl)])]
    private static unsafe partial int ReadJudgementHistoryNative(byte* output, uint capacity);

    internal static unsafe JudgementHistoryReply ReadJudgementHistory()
    {
        Span<byte> payload = stackalloc byte[64 * 1024];
        try
        {
            int length;
            fixed (byte* output = payload)
                length = ReadJudgementHistoryNative(output, (uint)payload.Length);

            if (length == -2)
                return new("disconnected");
            return length > 0 && length <= payload.Length
                ? JsonSerializer.Deserialize<JudgementHistoryReply>(payload[..length], JsonOptions) ?? new("unavailable")
                : new("unavailable");
        }
        catch (EntryPointNotFoundException)
        {
            return new("older_bridge");
        }
        catch (Exception error) when (BridgeError(error))
        {
            return new("unavailable");
        }
    }
}

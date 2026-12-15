using System.Reflection;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using System.Text.Json;

namespace CyberSpine.WinUI;

internal sealed record Snapshot(uint Version, bool Connected, Live? Live, History? History,
    Judgement[]? Judgements, Rule[] Rules);
internal sealed record Live(string Recording, bool Enabled, Foreground? Foreground);
internal sealed record Foreground(string App, long StartedMs, long ObservedMs, ulong DurationMs);
internal sealed record History(ulong? TotalMs, AppTotal[] Apps, bool MoreApps, Segment[] Recent,
    ulong? LockedMs, ulong? UnassignedMs, Segment[] RecentUnassigned);
internal sealed record AppTotal(string App, ulong DurationMs);
internal sealed record Segment(string? App, long StartMs, ulong DurationMs);
internal sealed record Judgement(long AtMs, string Observed, string Assessment, string? Suggestion);
internal sealed record Rule(long AtMs, string Assessment);
internal sealed record ReadResult(Snapshot? Data, string? Error);

internal static partial class ResidentClient
{
    private const string Bridge = "cyberspine_ui_bridge";
    private static readonly JsonSerializerOptions JsonOptions = new()
    {
        PropertyNamingPolicy = JsonNamingPolicy.SnakeCaseLower,
        RespectRequiredConstructorParameters = true,
    };

    static ResidentClient() =>
        NativeLibrary.SetDllImportResolver(typeof(ResidentClient).Assembly, ResolveBridge);

    private static IntPtr ResolveBridge(string name, Assembly assembly, DllImportSearchPath? search)
    {
        if (name != Bridge)
            return IntPtr.Zero;

        return NativeLibrary.Load(Path.Combine(AppContext.BaseDirectory, Bridge + ".dll"),
            assembly, DllImportSearchPath.UseDllDirectoryForDependencies | DllImportSearchPath.System32);
    }

    [LibraryImport(Bridge, EntryPoint = "cyberspine_read_v1")]
    [UnmanagedCallConv(CallConvs = [typeof(CallConvCdecl)])]
    private static unsafe partial int ReadNative(byte* output, uint capacity);

    internal static unsafe ReadResult Read()
    {
        Span<byte> payload = stackalloc byte[64 * 1024];
        try
        {
            int length;
            fixed (byte* address = payload)
                length = ReadNative(address, (uint)payload.Length);

            if (length == -2)
                return new(null, "缺少后台路径。请用启动脚本指定正在运行的后台。");
            if (length <= 0 || length > payload.Length)
                return new(null, "暂时无法读取后台数据。");

            var snapshot = JsonSerializer.Deserialize<Snapshot>(payload[..length], JsonOptions);
            return snapshot is { Version: 1 }
                ? new(snapshot, null)
                : new(null, "后台数据显示格式不兼容。");
        }
        catch (Exception error) when (error is DllNotFoundException or BadImageFormatException
            or EntryPointNotFoundException or JsonException)
        {
            return new(null, "客户端组件缺失或版本不匹配。请重新构建。");
        }
    }
}

using System.Reflection;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using System.Text;
using System.Text.Json;
using System.Text.Json.Serialization;

namespace CyberSpine.WinUI;

internal sealed record Snapshot(uint Version, bool Connected, Live? Live,
    [property: JsonPropertyName("history")] ActivityPreview? ActivityPreview,
    Judgement[]? Judgements, Rule[] Rules, PendingReview[]? Reviews = null, WorkspaceReceipt[]? Receipts = null,
    OverviewCards? OverviewCards = null, bool RulesReadable = false);
internal sealed record ActivityPreview(ulong? TotalMs = null, AppTotal[]? Apps = null,
    bool MoreApps = false, Segment[]? Recent = null);
internal sealed record OverviewCards(OverviewCardLine Situation, OverviewCardLine Draft,
    OverviewCardLine Weekly, string[] Days);
internal sealed record OverviewCardLine(string Text, string? StaleText);
internal sealed record ReviewDetails(string Reason, long ExpiresAtMs);
internal sealed record TrialTarget(string Path);
internal sealed record PendingReview(string ProposalId, string ActionKind, bool ApproveEnabled = false,
    string? TargetLabel = null, TrialTarget? Trial = null, ReviewDetails? Details = null);
internal sealed record WorkspaceReceipt(long AtMs, string Text);
internal sealed record ReviewDecisionReply(string Message, string? Basis = null);
internal enum ReviewDecision : uint { Approve = 1, Ignore = 2, Reject = 3 }
internal sealed record PerceptionPlugin(string Id, string Name, string Description, string Icon,
    string Version, string Category, string State);
internal sealed record SensorSwitchReading(bool? Idle = null, bool? Wifi = null, bool? Power = null);
internal sealed record LiveSensors(bool? WifiConnected = null, bool? PowerOnBattery = null);
internal sealed record Live(string Recording, Foreground? Foreground, LiveSensors? Sensors = null,
    PerceptionPlugin[]? Plugins = null, SensorSwitchReading? SensorSwitches = null, int? FreshForMs = null);
internal sealed record LiveRead(bool? Connected, Live? Live);
internal sealed record Foreground(string App, long StartedMs, long ObservedMs, ulong DurationMs);
internal sealed record AppTotal(string App, ulong DurationMs);
internal sealed record Segment(string? App, long StartMs, ulong DurationMs);
internal sealed record Judgement(long AtMs, string Observed, string Assessment, string? Suggestion,
    string? Id = null, string? Outcome = null, string? Block = null)
{
    internal bool SentToReview => Outcome == "card_pending";

    internal string Result => Outcome switch
    {
        "context_blocked" => Block switch
        {
            "quiet_hours" => "当时是免打扰时段，没有继续判断",
            "session" => "当时无法确认桌面已解锁，没有继续判断",
            "approval" => "授权缺失或已失效，没有继续处理",
            "cooldown" => "上次拒绝后，暂时不再询问",
            _ => "当时的情况不允许继续处理",
        },
        "quiet" => "这次不用打扰你",
        "card_pending" => "建议打开工作区，已转到待确认",
        "review_advised" => "已给出建议：问你是否要打开工作区",
        "card_unavailable" => "建议打开工作区，但没能生成待确认项",
        "no_action_advised" => "云端看过了，没有建议打开工作区",
        "not_configured" => "判断服务还没配置",
        "timed_out" => "判断服务等太久没回应",
        "offline" => "当时没有可用网络",
        "provider_unavailable" => "判断服务暂时用不了",
        "invalid_advice" => "收到的建议无法使用",
        "interrupted" => "这轮还没有结果",
        "superseded" => "这轮已取消",
        _ => "这条记录没有可显示的处理结果",
    };
}
internal sealed record Rule(long AtMs, string Assessment);
internal sealed record ReadResult(Snapshot? Data, string? Error);

internal sealed record DialogueMessage(ulong Id, long AtMs, string Role, string Text,
    string? Backend, bool ContextUsed, string? Kind = null);
internal sealed record CodexQuotaWindow(int RemainingPercent, long? DurationMinutes, long? ResetsAtUnixSeconds);
internal sealed record CodexQuota(CodexQuotaWindow? Primary, CodexQuotaWindow? Secondary);

internal sealed record DialogueState(string Preference, string? ActiveBackend, bool DeepseekReady,
    bool CodexReady, bool Busy, string? StatusNotice, DialogueMessage[] Messages,
    string? DeepseekKeyStatus = null, string? CodexSource = null, string? CodexVersion = null,
    string? CodexStatus = null, CodexQuota? CodexQuota = null, bool CodexBundledNeedsLogin = false,
    string? CodexInstalledNotice = null, string? CodexBundledNotice = null, bool CodexChecking = false)
{
    internal const string UnknownCodexSource = "Codex 来源未知";

    internal string CodexSourceText => CodexSource switch
    {
        "installed" when !string.IsNullOrWhiteSpace(CodexVersion) => $"已安装 Codex（{CodexVersion}）",
        "installed" => "已安装 Codex（版本未知）",
        "bundled" when !string.IsNullOrWhiteSpace(CodexVersion) => $"集成 Codex（{CodexVersion}）",
        "bundled" => "集成 Codex",
        "checking" => "正在检查 Codex…",
        "unavailable" => "Codex 暂时用不了",
        "none" => "未检测到 Codex",
        _ => UnknownCodexSource,
    };
}
internal sealed record DialogueDetails(string? Backend, string Delivery, string? Activity,
    int FilteredLines, bool Limited, int HistoryMessages, int OmittedHistoryMessages, string? SourceNotice = null);
internal sealed record DialogueReply(uint Version, bool Connected, JsonElement? SendReply,
    DialogueState? State, string? Notice, DialogueDetails? Details = null);
internal sealed record DialogueReadResult(DialogueReply? Data, string? Error);

internal sealed record DialogueCommand(
    string Action,
    [property: JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)] string? Query = null,
    [property: JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)] string? Backend = null,
    [property: JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)] ulong? MessageId = null);

internal static partial class ResidentClient
{
    private const string Bridge = "cyberspine_ui_bridge";
    internal const int MaxDialogueQueryBytes = 1024;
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
    private static unsafe partial int ReadV1Native(byte* output, uint capacity);

    [LibraryImport(Bridge, EntryPoint = "cyberspine_read_v2")]
    [UnmanagedCallConv(CallConvs = [typeof(CallConvCdecl)])]
    private static unsafe partial int ReadV2Native(byte* output, uint capacity);

    [LibraryImport(Bridge, EntryPoint = "cyberspine_read_v3")]
    [UnmanagedCallConv(CallConvs = [typeof(CallConvCdecl)])]
    private static unsafe partial int ReadV3Native(byte* output, uint capacity);

    [LibraryImport(Bridge, EntryPoint = "cyberspine_overview_live_v1")]
    [UnmanagedCallConv(CallConvs = [typeof(CallConvCdecl)])]
    private static unsafe partial int ReadLiveNative(byte* output, uint capacity);

    internal static unsafe LiveRead ReadLive()
    {
        Span<byte> payload = stackalloc byte[8 * 1024];
        try
        {
            int length;
            fixed (byte* address = payload)
                length = ReadLiveNative(address, (uint)payload.Length);
            if (length > 0 && length <= payload.Length &&
                JsonSerializer.Deserialize<LiveRead>(payload[..length], JsonOptions) is { } reply)
                return reply;
        }
        catch (Exception error) when (BridgeError(error))
        {
            return new(null, null);
        }
        return new(null, null);
    }

    [LibraryImport(Bridge, EntryPoint = "cyberspine_startup_status_v1")]
    [UnmanagedCallConv(CallConvs = [typeof(CallConvCdecl)])]
    private static partial int StartupStatusNative(uint checkOwner);

    internal static ResidentStartupStatus StartupStatus(bool checkOwner)
    {
        try
        {
            return (ResidentStartupStatus)StartupStatusNative(checkOwner ? 1u : 0u);
        }
        catch (Exception error) when (BridgeError(error))
        {
            return ResidentStartupStatus.BridgeUnavailable;
        }
    }

    [LibraryImport(Bridge, EntryPoint = "cyberspine_decide_v2")]
    [UnmanagedCallConv(CallConvs = [typeof(CallConvCdecl)])]
    private static unsafe partial int DecideNative(ulong idLow, ulong idHigh, ReviewDecision decision, ulong window,
        byte* output, uint capacity);

    [LibraryImport(Bridge, EntryPoint = "cyberspine_dialogue_v1")]
    [UnmanagedCallConv(CallConvs = [typeof(CallConvCdecl)])]
    private static unsafe partial int DialogueNative(byte* input, uint length, byte* output, uint capacity);

    internal static unsafe ReviewDecisionReply Decide(string id, ReviewDecision decision, ulong window)
    {
        if (!UInt128.TryParse(id, out var proposalId))
            return new("无法识别这条建议，请刷新。");

        Span<byte> payload = stackalloc byte[1024];
        try
        {
            int length;
            fixed (byte* address = payload)
                length = DecideNative((ulong)proposalId, (ulong)(proposalId >> 64), decision, window,
                    address, (uint)payload.Length);
            if (length > 0 && length <= payload.Length &&
                JsonSerializer.Deserialize<ReviewDecisionReply>(payload[..length], JsonOptions) is { } reply)
                return reply;
        }
        catch (Exception error) when (BridgeError(error))
        {
            return new("客户端组件缺失或版本不匹配。请重新构建。");
        }
        return new("没有收到后台回复，请查看最新建议和打开记录。");
    }

    internal static unsafe ReadResult Read()
    {
        Span<byte> payload = stackalloc byte[64 * 1024];
        try
        {
            int length;
            uint expectedVersion = 3;
            fixed (byte* address = payload)
            {
                try
                {
                    length = ReadV3Native(address, (uint)payload.Length);
                }
                catch (EntryPointNotFoundException)
                {
                    try
                    {
                        expectedVersion = 2;
                        length = ReadV2Native(address, (uint)payload.Length);
                    }
                    catch (EntryPointNotFoundException)
                    {
                        expectedVersion = 1;
                        length = ReadV1Native(address, (uint)payload.Length);
                    }
                }
            }

            if (length == -2)
                return new(null, "找不到配套后台的位置。请把整套程序放在本机磁盘后重开。");
            if (length <= 0 || length > payload.Length)
                return new(null, "暂时无法读取后台数据。");

            var snapshot = JsonSerializer.Deserialize<Snapshot>(payload[..length], JsonOptions);
            return snapshot?.Version == expectedVersion
                ? new(snapshot, null)
                : new(null, "客户端组件版本不一致。请重新构建客户端。");
        }
        catch (Exception error) when (BridgeError(error))
        {
            return new(null, "客户端组件缺失或版本不匹配。请重新构建。");
        }
    }

    private static bool BridgeError(Exception error) =>
        error is DllNotFoundException or BadImageFormatException or EntryPointNotFoundException or JsonException;

    internal static DialogueReadResult ReadDialogue() => CallDialogue(null);

    internal static DialogueReadResult SendDialogue(string query)
    {
        if (string.IsNullOrWhiteSpace(query))
            return new(null, "请先输入要说的话。");
        if (Encoding.UTF8.GetByteCount(query) > MaxDialogueQueryBytes)
            return new(null, "这条消息太长了，请精简后再发送。");
        return CallDialogue(new DialogueCommand("send", Query: query));
    }

    internal static DialogueReadResult ReadDialogueDetails(ulong? messageId) =>
        CallDialogue(new DialogueCommand("details", MessageId: messageId));

    internal static DialogueReadResult ResetDialogue() => CallDialogue(new DialogueCommand("reset"));

    internal static DialogueReadResult SetDialogueBackend(string backend) =>
        CallDialogue(new DialogueCommand("set_backend", Backend: backend));

    private static unsafe DialogueReadResult CallDialogue(DialogueCommand? command)
    {
        byte[]? inputBytes = command is null
            ? null
            : JsonSerializer.SerializeToUtf8Bytes(command, JsonOptions);
        Span<byte> payload = stackalloc byte[64 * 1024];
        try
        {
            int length;
            fixed (byte* inputPtr = inputBytes)
            fixed (byte* outputPtr = payload)
            {
                length = DialogueNative(
                    inputPtr,
                    inputBytes is null ? 0u : (uint)inputBytes.Length,
                    outputPtr,
                    (uint)payload.Length);
            }

            if (length == -2)
                return new(null, "缺少后台路径。请用启动脚本指定正在运行的后台。");
            if (length <= 0 || length > payload.Length)
                return new(null, "暂时无法读取对话状态。");

            var reply = JsonSerializer.Deserialize<DialogueReply>(payload[..length], JsonOptions);
            return reply is { Version: 1 }
                ? new(reply, null)
                : new(null, "对话数据格式不兼容。");
        }
        catch (Exception error) when (BridgeError(error))
        {
            return new(null, "客户端组件缺失或版本不匹配。请重新构建。");
        }
    }
}

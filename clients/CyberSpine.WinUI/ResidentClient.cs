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
    bool MoreApps = false, Segment[]? Recent = null, HistorySegment[]? RecentTimeline = null);
internal sealed record OverviewCards(OverviewCardLine Situation, OverviewCardLine Draft,
    OverviewCardLine Weekly, string[] Days);
internal sealed record OverviewCardLine(string Text, string? StaleText);
internal sealed record ReviewDetails(string Reason, long ExpiresAtMs, string? Proactivity = null);
internal sealed record TrialTarget(string Path);
internal sealed record PendingReview(string ProposalId, string ActionKind, bool ApproveEnabled = false,
    string? TargetLabel = null, TrialTarget? Trial = null, ReviewDetails? Details = null);
internal sealed record WorkspaceReceipt(long AtMs, string Text);
internal sealed record ReviewDecisionReply(string Message, string? Basis = null);
internal enum ReviewDecision : uint { Approve = 1, Ignore = 2, Reject = 3, Prepare = 4 }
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
    string? Id = null, string? Outcome = null, string? Block = null, JudgementEvidence? Evidence = null)
{
    internal bool SentToReview => Outcome == "card_pending";

    internal string Result => (Outcome, Evidence?.DecisionOutcome) switch
    {
        ("context_blocked" or "superseded", "review_advised") when Suggestion is { } suggestion => suggestion,
        ("context_blocked", _) => "这轮没有继续处理",
        ("quiet", _) => "这次不用打扰你",
        ("card_pending", _) => "建议打开工作区，已转到待确认",
        ("review_advised", _) => "建议询问你是否要打开工作区",
        ("card_unavailable", _) => "建议打开工作区，但没能生成待确认项",
        ("no_action_advised", _) => "云端看过了，没有建议打开工作区",
        ("not_configured", _) => "判断服务还没配置",
        ("timed_out", _) => "判断服务等太久没回应",
        ("offline", _) => "当时没有可用网络",
        ("provider_unavailable", _) => "判断服务暂时用不了",
        ("invalid_advice", _) => "收到的建议无法使用",
        ("interrupted", _) => "这轮没有保存处理结果",
        ("superseded", _) => "这轮已取消",
        _ => "这条记录没有可显示的处理结果",
    };
}
internal sealed record JudgementEvidence(string Local, bool? TopCalled = null,
    string? DecisionOutcome = null, string? ObservationCoverage = null);
internal sealed record Rule(long AtMs, string Assessment);
internal sealed record ReadResult(Snapshot? Data, string? Error);

internal sealed record DialogueMessage(ulong Id, long AtMs, string Role, string Text,
    string? Backend, bool ContextUsed, string? Kind = null, string? CodexSource = null);
internal sealed record CodexQuotaWindow(int RemainingPercent, long? DurationMinutes, long? ResetsAtUnixSeconds);
internal sealed record CodexQuota(CodexQuotaWindow? Primary, CodexQuotaWindow? Secondary);

internal sealed record DialogueTurnOutcome(ulong MessageId, string? Failure);

internal sealed record DialogueState(string Preference, string? ActiveBackend, bool DeepseekReady,
    bool CodexReady, bool Busy, string? StatusNotice, DialogueMessage[] Messages,
    string? DeepseekKeyStatus = null, string? CodexSource = null, string? CodexVersion = null,
    string? CodexStatus = null, CodexQuota? CodexQuota = null, bool CodexBundledNeedsLogin = false,
    string? CodexInstalledNotice = null, string? CodexBundledNotice = null, bool CodexChecking = false,
    string? InitialSelectionNotice = null, string? CodexInstalledProbe = null, string? CodexBundledProbe = null,
    DialogueTurnOutcome? TurnOutcome = null)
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
        "none" => "没找到 Codex 程序",
        _ => UnknownCodexSource,
    };

    internal string? SelectedCodexProbeText
    {
        get
        {
            var (source, probe) = Preference switch
            {
                "installed_codex" => ("已安装 Codex", CodexInstalledProbe),
                "bundled_codex" => ("集成 Codex", CodexBundledProbe),
                _ => ("", null),
            };
            var status = probe switch
            {
                "program_not_found" => "没找到程序",
                "startup_failed" => "启动失败",
                "timed_out" => "检查超时",
                "version_too_old" => "版本太旧",
                "version_unknown" => "读不到版本",
                "incompatible" => "缺少所需功能",
                "authentication_required" => "未登录或登录验证失败",
                "configuration_blocked" => "当前配置无法使用",
                _ => null,
            };
            if (status is null)
                return null;
            var version = string.IsNullOrWhiteSpace(CodexVersion) ? "" : $"（{CodexVersion}）";
            return $"{source} · {status}{version}";
        }
    }
}
internal sealed record DialogueDetails(string? Backend, string Delivery, string? Activity,
    int FilteredLines, bool Limited, int HistoryMessages, int OmittedHistoryMessages, string? SourceNotice = null,
    string? UsageSharePayload = null);
internal sealed record DialogueReply(uint Version, bool Connected, JsonElement? SendReply,
    DialogueState? State, string? Notice, DialogueDetails? Details = null, UsageShareReply? UsageShare = null);
internal sealed record UsageShareReply(string Status, string? Token = null, string? Recipient = null,
    string? Account = null, string? Payload = null, string? Description = null, string? Notice = null);
internal sealed record UsageShareRequest(string Action,
    [property: JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)] ulong? MessageId = null,
    [property: JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)] string? Token = null,
    [property: JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)] bool? Remember = null);
internal sealed record DialogueReadResult(DialogueReply? Data, string? Error);

internal sealed record DialogueCommand(
    string Action,
    [property: JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)] string? Query = null,
    [property: JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)] string? Backend = null,
    [property: JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)] ulong? MessageId = null,
    [property: JsonIgnore(Condition = JsonIgnoreCondition.WhenWritingNull)] UsageShareRequest? Request = null);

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

    internal static DialogueReadResult SendDialogue(string query, string? backend)
    {
        if (string.IsNullOrWhiteSpace(query))
            return new(null, "请先输入要说的话。");
        if (Encoding.UTF8.GetByteCount(query) > MaxDialogueQueryBytes)
            return new(null, "这条消息太长了，请精简后再发送。");
        return CallDialogue(new DialogueCommand("send", Query: query, Backend: backend));
    }

    internal static DialogueReadResult ReadDialogueDetails(ulong? messageId) =>
        CallDialogue(new DialogueCommand("details", MessageId: messageId));

    internal static DialogueReadResult ShareUsage(UsageShareRequest request) =>
        CallDialogue(new DialogueCommand("share_usage", Request: request));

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
                return new(null, command?.Action == "send"
                    ? "找不到配套后台，消息还没交给它。请完整解压 CyberSpine 后重开。"
                    : "缺少后台路径。请用启动脚本指定正在运行的后台。");
            if (length <= 0 || length > payload.Length)
                return new(null, command?.Action == "send"
                    ? "客户端没读到后台的接单回复。重试前请先看对话记录。"
                    : "暂时无法读取对话状态。");

            var reply = JsonSerializer.Deserialize<DialogueReply>(payload[..length], JsonOptions);
            return reply is { Version: 1 }
                ? new(reply, null)
                : new(null, command?.Action == "send"
                    ? "后台的接单回复与客户端版本不兼容。重试前请先看对话记录。"
                    : "对话数据格式不兼容。");
        }
        catch (JsonException) when (command?.Action == "send")
        {
            return new(null, "客户端读不懂后台的接单回复。重试前请先看对话记录。");
        }
        catch (Exception error) when (BridgeError(error))
        {
            return new(null, "客户端组件缺失或版本不匹配。请重新构建。");
        }
    }
}

using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using System.Text.Json;

namespace CyberSpine.WinUI;

internal sealed record ControlRevision(int[] Instance, ulong Generation);
internal sealed record ControlReading(ControlRevision? Revision, string State);
internal sealed record RecordingCommand(string Target, ControlRevision Revision);
internal sealed record SensorSettings(bool? Idle = null, bool? Wifi = null, bool? Power = null, PerceptionPlugin[]? Plugins = null);
internal sealed record RecordingReply(uint Version, ControlReading? Control, string? Notice, SensorSettings? Sensors);
internal sealed record SuggestionStatus(bool Enabled, bool CanEnable, bool CanDisable,
    ControlRevision Revision, ControlRevision? Confirmation, string? Notice);
internal sealed record SuggestionReply(uint Version, SuggestionStatus? Status);
internal sealed record AutostartReply(uint Version, string State, string? Notice,
    StartupOperation? Retry, string? RetryNotice);
internal sealed record SettingsResult<T>(T? Data, string? Error) where T : class;

internal enum StartupOperation : uint
{
    Read = 0,
    Enable = 1,
    Disable = 2,
    Repair = 3,
}

internal sealed record TrayWindowReply(uint Version, TrayWindowReading Reading,
    bool Configurable, bool? Open, string? Notice);

internal enum TrayWindowOperation : uint
{
    Read = 0,
    EnableOpening = 1,
    DisableOpening = 2,
}

internal enum TrayWindowReading
{
    Unknown = 0,
    // Older trays can still publish their original v1 values.
    DefaultGpui = 1,
    ExplicitWinUi = 2,
    InvalidSettingGpui = 3,
    DefaultGpuiMissing = 4,
    ExplicitWinUiMissing = 5,
    InvalidSettingGpuiMissing = 6,
    DefaultWinUi = 7,
    InvalidSettingWinUi = 8,
    ExplicitGpui = 9,
    ExplicitGpuiMissing = 10,
    WinUiMissingUseGpui = 11,
    WinUiFailedUseGpui = 12,
    WinUiUnavailable = 13,
    WinUiFailed = 14,
    ExplicitGpuiFailed = 15,
    OpeningDisabled = 16,
    SettingsUnreadable = 17,
}

internal enum ProactivityLevel : uint
{
    Quiet = 1,
    Active = 2,
    Delegate = 3,
}

internal sealed record ProactivityReply(uint Version, ProactivityLevel? Level, string? Notice);

internal static partial class ResidentClient
{
    [LibraryImport(Bridge, EntryPoint = "cyberspine_proactivity_settings_v1")]
    [UnmanagedCallConv(CallConvs = [typeof(CallConvCdecl)])]
    private static unsafe partial int ProactivityNative(uint operation, byte* output, uint capacity);

    internal static unsafe SettingsResult<ProactivityReply> Proactivity(ProactivityLevel? level) =>
        ReadSettings<ProactivityReply>((output, capacity) =>
            ProactivityNative((uint?)level ?? 0, output, capacity), reply => reply.Version);

    [LibraryImport(Bridge, EntryPoint = "cyberspine_tray_window_settings_v1")]
    [UnmanagedCallConv(CallConvs = [typeof(CallConvCdecl)])]
    private static unsafe partial int TrayWindowNative(uint operation, byte* output, uint capacity);

    internal static unsafe SettingsResult<TrayWindowReply> TrayWindow(
        TrayWindowOperation operation = TrayWindowOperation.Read) =>
        ReadSettings<TrayWindowReply>((output, capacity) =>
            TrayWindowNative((uint)operation, output, capacity), reply => reply.Version);

    [LibraryImport(Bridge, EntryPoint = "cyberspine_control_v1")]
    [UnmanagedCallConv(CallConvs = [typeof(CallConvCdecl)])]
    private static unsafe partial int ControlNative(byte* input, uint length, byte* output, uint capacity);

    [LibraryImport(Bridge, EntryPoint = "cyberspine_autostart_v1")]
    [UnmanagedCallConv(CallConvs = [typeof(CallConvCdecl)])]
    private static unsafe partial int AutostartNative(uint operation, byte* output, uint capacity);

    [LibraryImport(Bridge, EntryPoint = "cyberspine_workspace_suggestions_v1")]
    [UnmanagedCallConv(CallConvs = [typeof(CallConvCdecl)])]
    private static unsafe partial int SuggestionsNative(byte* input, uint length, byte* output, uint capacity);

    internal static unsafe SettingsResult<SuggestionReply> Suggestions(string operation = "read",
        ControlRevision? revision = null)
    {
        object command = revision is null ? operation :
            new Dictionary<string, ControlRevision> { [operation] = revision };
        var input = JsonSerializer.SerializeToUtf8Bytes(command, JsonOptions);
        return ReadSettings<SuggestionReply>((output, capacity) =>
        {
            fixed (byte* address = input)
                return SuggestionsNative(address, (uint)input.Length, output, capacity);
        }, reply => reply.Version);
    }

    private unsafe delegate int SettingsCall(byte* output, uint capacity);

    internal static unsafe SettingsResult<RecordingReply> Recording(RecordingCommand? command = null)
    {
        var input = command is null ? null : JsonSerializer.SerializeToUtf8Bytes(command, JsonOptions);
        return ReadSettings<RecordingReply>((output, capacity) =>
        {
            // Pinning a null array passes (null, 0) for a read.
            fixed (byte* address = input)
                return ControlNative(address, (uint)(input?.Length ?? 0), output, capacity);
        }, reply => reply.Version);
    }

    internal static unsafe SettingsResult<AutostartReply> Autostart(StartupOperation operation) =>
        ReadSettings<AutostartReply>((output, capacity) =>
            AutostartNative((uint)operation, output, capacity), reply => reply.Version);

    private static unsafe SettingsResult<T> ReadSettings<T>(SettingsCall call, Func<T, uint> version)
        where T : class
    {
        Span<byte> payload = stackalloc byte[2048];
        try
        {
            int length;
            fixed (byte* address = payload)
                length = call(address, (uint)payload.Length);

            if (length == -2)
                return new(null, "找不到后台路径，请用构建脚本重新指定。");
            if (length <= 0 || length > payload.Length)
                return new(null, "没有收到有效回复，请稍后再试。");

            var data = JsonSerializer.Deserialize<T>(payload[..length], JsonOptions);
            return data is not null && version(data) >= 1
                ? new(data, null)
                : new(null, "设置组件版本不匹配，请重新构建客户端。");
        }
        catch (Exception error) when (error is DllNotFoundException or BadImageFormatException
            or EntryPointNotFoundException or FileNotFoundException or FileLoadException)
        {
            return new(null, "设置组件缺失或版本不匹配，请重新构建客户端。");
        }
        catch (JsonException)
        {
            return new(null, "无法读懂后台回复，请重新构建客户端。");
        }
    }
}

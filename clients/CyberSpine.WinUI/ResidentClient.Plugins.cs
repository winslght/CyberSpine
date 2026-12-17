using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using System.Text.Json;

namespace CyberSpine.WinUI;

internal sealed record PluginInventory(PluginCard[]? Items, string[]? Enabled, string? Notice = null,
    bool ConfirmingSwitches = false)
{
    internal bool CanManage => Items is not null && Notice is null;
}

internal sealed record PluginCard(PerceptionPlugin Plugin, PluginDetails? Details = null)
{
    internal const string AppWindow = "app-window-perception";
    internal const string AppWindowName = "应用及窗口感知";
    internal const string Foreground = "foreground-perception";
    internal const string Window = "window-perception";

    internal string Id => Plugin.Id;
    internal string Name => Plugin.Name;
    internal string Description => Plugin.Description;
    internal string Icon => Plugin.Icon;
    internal string Version => Plugin.Version;
    internal string Category => Plugin.Category;
    internal string State => Plugin.State;
}

internal sealed record PluginDetails(PluginProcess? Process = null, PluginProcess? UpgradeProcess = null,
    string? Notice = null, string? PackageError = null, string? AvailableVersion = null,
    bool MissingMember = false);
internal sealed record PluginProcess(string Entry, PluginPermissions Permissions);
internal sealed record PluginPermissions(bool ForegroundApp, bool WindowTitle, bool Network);

internal sealed record PluginCommand(string Id, string Operation);
internal sealed record PluginChangeResult(string? Error = null, bool ConfirmingSwitches = false);
internal sealed record UsageRecording(bool Enabled, bool Recording, bool WindowTitles, bool ShowInvitation);
internal sealed record UsageRecordingResult(UsageRecording? State, string? Error = null);

internal static partial class ResidentClient
{
    private const string PluginsDisconnected = "常驻未连上";
    private const string PluginsReadOnly = "当前后台只能查看插件。请更新整套程序后再操作。";

    private sealed record PluginReply(uint Version, bool Connected, PerceptionPlugin[]? Plugins = null,
        string[]? Enabled = null, string? Error = null, string? Notice = null,
        Dictionary<string, PluginDetails>? Details = null, bool OperationApplied = false,
        UsageRecording? UsageRecording = null);

    [LibraryImport(Bridge, EntryPoint = "cyberspine_plugin_list_v1")]
    [UnmanagedCallConv(CallConvs = [typeof(CallConvCdecl)])]
    private static unsafe partial int PluginListNative(byte* output, uint capacity);

    [LibraryImport(Bridge, EntryPoint = "cyberspine_plugin_change_v1")]
    [UnmanagedCallConv(CallConvs = [typeof(CallConvCdecl)])]
    private static unsafe partial int PluginChangeNative(byte* input, uint length, byte* output, uint capacity);

    internal static PluginInventory ReadPlugins()
    {
        try
        {
            var reply = CallPlugins(null);
            if (!reply.Connected)
                return ReadLegacyPlugins();
            var confirming = IsConfirmingSwitches(reply);
            if (reply.Error is not null && !confirming)
                return new(null, null, PluginFailure(reply));

            var items = reply.Plugins?.Where(item => item is not null && !string.IsNullOrWhiteSpace(item.Id))
                .DistinctBy(item => item.Id)
                .Select(item => new PluginCard(item, reply.Details?.GetValueOrDefault(item.Id))).ToArray();
            return items is null
                ? new(null, null, "后台没有返回插件清单。")
                : ProjectInventory(items, reply.Enabled) with { ConfirmingSwitches = confirming };
        }
        catch (EntryPointNotFoundException)
        {
            return ReadLegacyPlugins();
        }
        catch (Exception error) when (IsPluginBridgeLoadError(error))
        {
            return new(null, null, "无法连接常驻。请用配套启动程序重新打开。");
        }
        catch (JsonException)
        {
            return new(null, null, "读不懂后台的插件清单。请更新整套程序。");
        }
    }

    internal static PluginChangeResult ChangePlugin(PluginCommand command)
    {
        try
        {
            var reply = CallPlugins(command);
            if (!reply.Connected)
                return new("没收到后台对这次操作的确认。请刷新查看插件状态。");
            if (reply.Error is null)
                return new();
            if (reply.OperationApplied && IsConfirmingSwitches(reply))
                return new(ConfirmingSwitches: true);
            return new(PluginFailure(reply));
        }
        catch (EntryPointNotFoundException)
        {
            return new(PluginsReadOnly);
        }
        catch (Exception error) when (IsPluginBridgeLoadError(error))
        {
            return new("无法连接常驻。请用配套启动程序重新打开。");
        }
        catch (JsonException)
        {
            return new("没收到后台对这次操作的确认。请刷新查看插件状态。");
        }
    }

    internal static UsageRecordingResult ReadUsageRecording() =>
        ChangeUsageRecording("inspect_recording");

    internal static UsageRecordingResult ChangeUsageRecording(string operation, bool titles = false)
    {
        try
        {
            var reply = CallPlugins(new(titles ? "usage-window-titles" : "usage-recording", operation));
            if (!reply.Connected)
                return new(null, "没有连上后台。");
            if (reply.UsageRecording is null)
                return new(null, "后台暂时无法提供使用记录设置。");
            return new(reply.UsageRecording, reply.Error is null ? null : PluginFailure(reply));
        }
        catch (Exception error) when (IsPluginBridgeLoadError(error) || error is EntryPointNotFoundException or JsonException)
        {
            return new(null, "暂时读不到使用记录设置。请用配套启动程序重新打开。");
        }
    }

    private static PluginInventory ReadLegacyPlugins()
    {
        var reply = ReadLive();
        if (reply is { Connected: true, Live.Plugins: { } plugins })
            return ProjectInventory(plugins.Select(plugin => new PluginCard(plugin)).ToArray(), null, PluginsReadOnly);

        // A newer bridge paired with an older resident may have no plugin RPC.
        // A connected snapshot distinguishes that from a resident that is down.
        var connected = reply.Connected ?? Read().Data?.Connected;
        return new(null, null, connected == true ? PluginsReadOnly : PluginsDisconnected);
    }

    private static bool IsConfirmingSwitches(PluginReply reply) =>
        reply.Error == "busy" && reply.Plugins?.Any(item => item?.Id == PluginCard.AppWindow) == true;

    private static PluginInventory ProjectInventory(PluginCard[] items, string[]? enabled, string? notice = null)
    {
        // Older residents still supply individual entries. Keep them visible
        // as one card, with management disabled until the resident is updated.
        var members = items.Where(item => item.Id is PluginCard.Foreground or PluginCard.Window).ToArray();
        if (members.Length == 0)
            return new(items, enabled, notice);

        var otherCards = items.Except(members);
        if (!items.Any(item => item.Id == PluginCard.AppWindow))
        {
            enabled ??= members.Where(item => item.State == "installed_enabled").Select(item => item.Id).ToArray();
            var state = members.All(item => item.State == "not_installed") ? "not_installed" : "installed_disabled";
            var version = members.FirstOrDefault(item => item.Id == PluginCard.Foreground &&
                (state == "not_installed" || item.State != "not_installed"))?.Version
                ?? members.FirstOrDefault(item => state == "not_installed" || item.State != "not_installed")?.Version;
            otherCards = otherCards.Append(new PluginCard(new PerceptionPlugin(
                PluginCard.AppWindow, PluginCard.AppWindowName, "记录正在使用的应用，读取当前窗口的摘要。",
                "apps", version ?? "", "perception", state)));
        }

        return new(otherCards.ToArray(), enabled, notice ?? PluginsReadOnly);
    }

    private static bool IsPluginBridgeLoadError(Exception error) =>
        error is DllNotFoundException or BadImageFormatException or FileNotFoundException or FileLoadException;

    private static string PluginFailure(PluginReply reply) => reply.Error switch
    {
        "unavailable" => "暂时读不到插件状态，请稍后刷新。",
        "busy" => "后台还没确认这次操作。请刷新查看结果。",
        "unknown_plugin" => "后台找不到这个插件，请刷新清单。",
        "invalid_package" => reply.Notice ?? "检查本地插件包失败。请查看 plugin.json、版本号和包内文件。",
        "not_installed" => "请先安装这个插件。",
        "already_installed" => "这个插件已经安装。",
        "no_upgrade" => "本地没有更新的版本。",
        "storage" => "后台没能更改插件文件或保存设置。",
        "package_cleanup" => "插件状态已更新，但旧文件没能删干净。",
        _ => string.IsNullOrWhiteSpace(reply.Notice) ? "后台没有完成这次操作，请稍后再试。" : reply.Notice,
    };

    private static unsafe PluginReply CallPlugins(PluginCommand? command)
    {
        Span<byte> payload = stackalloc byte[16 * 1024];
        var input = command is null ? null : JsonSerializer.SerializeToUtf8Bytes(command, JsonOptions);
        int length;
        fixed (byte* output = payload)
        fixed (byte* address = input)
            length = input is null
                ? PluginListNative(output, (uint)payload.Length)
                : PluginChangeNative(address, (uint)input.Length, output, (uint)payload.Length);

        if (length > 0 && length <= payload.Length &&
            JsonSerializer.Deserialize<PluginReply>(payload[..length], JsonOptions) is { Version: 1 } reply)
            return reply;

        throw new JsonException();
    }
}

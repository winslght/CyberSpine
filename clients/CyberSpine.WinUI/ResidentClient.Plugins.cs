using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using System.Text.Json;

namespace CyberSpine.WinUI;

internal sealed record PluginInventory(PluginCard[]? Items, string[]? Enabled, string? Notice = null)
{
    internal bool CanManage => Items is not null && Notice is null;
}

internal sealed record PluginCard(PerceptionPlugin Plugin, PluginDetails? Details = null)
{
    internal string Id => Plugin.Id;
    internal string Name => Plugin.Name;
    internal string Description => Plugin.Description;
    internal string Icon => Plugin.Icon;
    internal string Version => Plugin.Version;
    internal string Category => Plugin.Category;
    internal string State => Plugin.State;
}

internal sealed record PluginDetails(PluginProcess? Process = null, PluginProcess? UpgradeProcess = null,
    string? Notice = null);
internal sealed record PluginProcess(string Entry, PluginPermissions Permissions);
internal sealed record PluginPermissions(bool ForegroundApp, bool WindowTitle, bool Network);

internal sealed record PluginCommand(string Id, string Operation);

internal static partial class ResidentClient
{
    private const string PluginsDisconnected = "常驻未连上";
    private const string PluginsReadOnly = "当前后台只能查看插件。请更新整套程序后再操作。";

    private sealed record PluginReply(uint Version, bool Connected, PerceptionPlugin[]? Plugins = null,
        string[]? Enabled = null, string? Error = null, string? Notice = null,
        Dictionary<string, PluginDetails>? Details = null);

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
            if (reply.Error is not null)
                return new(null, null, PluginFailure(reply));

            var items = reply.Plugins?.Where(item => item is not null && !string.IsNullOrWhiteSpace(item.Id))
                .DistinctBy(item => item.Id)
                .Select(item => new PluginCard(item, reply.Details?.GetValueOrDefault(item.Id))).ToArray();
            return items is null
                ? new(null, null, "后台没有返回插件清单。")
                : new(items, reply.Enabled);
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

    internal static string? ChangePlugin(PluginCommand command)
    {
        try
        {
            var reply = CallPlugins(command);
            if (!reply.Connected)
                return "操作时常驻未连上。请刷新查看插件状态。";
            return reply.Error is null ? null : PluginFailure(reply);
        }
        catch (EntryPointNotFoundException)
        {
            return PluginsReadOnly;
        }
        catch (Exception error) when (IsPluginBridgeLoadError(error))
        {
            return "无法连接常驻。请用配套启动程序重新打开。";
        }
        catch (JsonException)
        {
            return "没收到后台对这次操作的确认。请刷新查看插件状态。";
        }
    }

    private static PluginInventory ReadLegacyPlugins()
    {
        var reply = ReadLive();
        if (reply is { Connected: true, Live.Plugins: { } plugins })
            return new(plugins.Select(plugin => new PluginCard(plugin)).ToArray(), null, PluginsReadOnly);

        // A newer bridge paired with an older resident may have no plugin RPC.
        // A connected snapshot distinguishes that from a resident that is down.
        var connected = reply.Connected ?? Read().Data?.Connected;
        return new(null, null, connected == true ? PluginsReadOnly : PluginsDisconnected);
    }

    private static bool IsPluginBridgeLoadError(Exception error) =>
        error is DllNotFoundException or BadImageFormatException or FileNotFoundException or FileLoadException;

    private static string PluginFailure(PluginReply reply) => reply.Error switch
    {
        "unavailable" => "暂时读不到插件状态，请稍后刷新。",
        "busy" => "后台正忙，请稍后再试。",
        "unknown_plugin" => "后台找不到这个插件，请刷新清单。",
        "invalid_package" => "本地插件包无法读取，或格式不对。",
        "not_installed" => "请先安装这个插件。",
        "already_installed" => "这个插件已经安装。",
        "no_upgrade" => "本地没有更新的版本。",
        "storage" => "后台没能保存插件设置。",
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

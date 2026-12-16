using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml.Controls;

namespace CyberSpine.WinUI;

public sealed partial class MainWindow
{
    private readonly DispatcherQueueTimer livePollTimer;
    private readonly DispatcherQueueTimer liveLeaseTimer;
    private Live? liveSnapshot;
    private bool? liveConnected;
    private long liveDeadline;
    private int liveFailures;
    private bool readingLive;

    private async Task RefreshLiveAsync()
    {
        if (readingLive || closing.IsCancellationRequested)
            return;

        readingLive = true;
        livePollTimer.Stop();
        try
        {
            var started = Environment.TickCount64;
            var reply = await Task.Run(ResidentClient.ReadLive);
            if (closing.IsCancellationRequested)
                return;

            liveConnected = reply.Connected;
            liveSnapshot = reply.Live;
            var received = Environment.TickCount64;
            var remaining = (liveSnapshot?.FreshForMs ?? 0) - (received - started);
            liveDeadline = received + Math.Max(0, remaining);
            liveFailures = reply.Connected == true ? 0 : Math.Min(3, liveFailures + 1);
            if (reply.Connected == false)
            {
                backendConnected = false;
                Connection.Title = "后台未连接";
                Connection.Message = "客户端会自动重连。";
                Connection.Severity = InfoBarSeverity.Warning;
                RenderOverviewCards(null, false);
                RenderJudgements(null, []);
                RenderReviews(null, null);
            }
            else if (reply.Connected == true && !backendConnected)
            {
                _ = RefreshAsync();
            }
            RenderLive();
        }
        finally
        {
            readingLive = false;
            if (!closing.IsCancellationRequested)
            {
                livePollTimer.Interval = TimeSpan.FromSeconds(liveFailures switch { 0 => 2, 1 => 3, 2 => 8, _ => 16 });
                livePollTimer.Start();
            }
        }
    }

    private void RenderLive()
    {
        liveLeaseTimer.Stop();
        var live = liveSnapshot;
        var foregroundState = PluginState(live?.Plugins, "foreground-perception");
        var windowState = PluginState(live?.Plugins, "window-perception");
        var remaining = liveDeadline - Environment.TickCount64;
        var foreground = live is { Recording: "running" } && foregroundState == "installed_enabled" && remaining > 0
            ? live.Foreground : null;
        var sensors = live is { Recording: "running" } && remaining > 0 ? live.Sensors : null;

        CurrentApp.Text = foreground?.App ?? (live switch
        {
            _ when liveConnected == false => "后台未连接",
            { Recording: "pausing" } => "正在暂停",
            { Recording: "paused" } => "记录已暂停",
            _ when foregroundState == "not_installed" => "前台记录未安装",
            _ when foregroundState == "installed_disabled" => "前台记录已关闭",
            { Recording: "running" } when foregroundState == "installed_enabled" => "暂未读到前台应用",
            _ => "读不到前台记录状态",
        });
        CurrentDetail.Text = foreground is null ? "" :
            $"已记录 {Duration(foreground.DurationMs)} · 自 {Time(foreground.StartedMs)} 起 · 观测于 {Time(foreground.ObservedMs)}（北京时间）";

        SensorNote.Text = live switch
        {
            { Recording: "pausing" } => "正在暂停，暂无新观测。",
            { Recording: "paused" } => "记录已暂停，暂无新观测。",
            { Recording: "running" } => WifiStatus(live.SensorSwitches?.Wifi, sensors?.WifiConnected),
            _ => "",
        };
        SensorSwitches.Text = live is null ? "" :
            $"前台 {PluginStateText(foregroundState)} · 窗口摘要 {PluginStateText(windowState)}" +
            $" · 空闲 {SwitchText(live.SensorSwitches?.Idle)} · Wi-Fi {SwitchText(live.SensorSwitches?.Wifi)}" +
            $" · 电源 {SwitchText(live.SensorSwitches?.Power)}";

        if (remaining > 0 && (foreground is not null || sensors is not null))
        {
            liveLeaseTimer.Interval = TimeSpan.FromMilliseconds(remaining);
            liveLeaseTimer.Start();
        }
    }

    internal static string? PluginState(PerceptionPlugin[]? plugins, string id) =>
        plugins?.FirstOrDefault(plugin => plugin.Id == id)?.State;

    internal static string PluginStateText(string? state) => state switch
    {
        "installed_enabled" => "开",
        "installed_disabled" => "关",
        "not_installed" => "未安装",
        "upgrade_available" => "可更新",
        _ => "状态待确认",
    };

    internal static string WifiStatus(bool? enabled, bool? connected) => (enabled, connected) switch
    {
        (false, _) => "Wi-Fi 感知未开启。",
        (true, true) => "Wi-Fi 已连接。",
        (true, false) => "Wi-Fi 未连接。",
        _ => "暂未读到 Wi-Fi 连接状态。",
    };

    private static string SwitchText(bool? enabled) => enabled switch
    {
        true => "开",
        false => "关",
        _ => "状态待确认",
    };
}

using Microsoft.UI.Dispatching;

namespace CyberSpine.WinUI;

public sealed partial class MainWindow
{
    // Match the resident's overview freshness window, including time spent delivering the reply.
    private const long LiveFreshMs = 5_000;
    private readonly DispatcherQueueTimer liveExpiryTimer;
    private Live? liveSnapshot;
    private long foregroundDeadline;
    private long sensorsDeadline;

    private void UpdateLive(Live? live)
    {
        liveSnapshot = live;
        var now = DateTimeOffset.UtcNow.ToUnixTimeMilliseconds();
        var tick = Environment.TickCount64;
        foregroundDeadline = tick + LiveRemainingMs(live?.Foreground?.ObservedMs, now);
        sensorsDeadline = tick + LiveRemainingMs(live?.Sensors?.ObservedMs, now);
        RenderLive();
    }

    internal static long LiveRemainingMs(long? observedMs, long now) =>
        observedMs is long at && at <= now && at > now - LiveFreshMs ? LiveFreshMs - (now - at) : 0;

    private void RenderLive()
    {
        liveExpiryTimer.Stop();
        var live = liveSnapshot;
        var tick = Environment.TickCount64;
        var foreground = live is { Recording: "running", Enabled: true } && tick < foregroundDeadline
            ? live.Foreground : null;
        var sensors = live is { Recording: "running" } && tick < sensorsDeadline ? live.Sensors : null;

        CurrentApp.Text = foreground?.App ?? (live switch
        {
            { Recording: "pausing" } => "正在暂停",
            { Recording: "paused" } => "记录已暂停",
            { Recording: "running", Enabled: false } => "前台记录未开启",
            { Recording: "running", Foreground: not null } => "上次前台观测已过期",
            { Recording: "running" } => "暂未读到前台应用",
            _ => "前台状态待确认",
        });
        CurrentDetail.Text = foreground is null ? "" :
            $"已记录 {Duration(foreground.DurationMs)} · 自 {Time(foreground.StartedMs)} 起 · 观测于 {Time(foreground.ObservedMs)}（北京时间）";

        SensorNote.Text = live switch
        {
            { Recording: "pausing" } => "正在暂停，暂无新观测。",
            { Recording: "paused" } => "记录已暂停，暂无新观测。",
            _ when sensors is not null => WifiStatus(sensors),
            { Recording: "running", Sensors.ObservedMs: not null } => "上次感知状态已过期，等待新观测。",
            { Recording: "running" } => "最近没有可确认的感知状态。",
            _ => "暂时读不到后台的感知状态。",
        };
        SensorSwitches.Text = live is null ? "" :
            $"感知开关：前台 {SwitchText(live.Enabled)} · 空闲 {SwitchText(sensors?.IdleEnabled)}" +
            $" · 屏幕摘要 {SwitchText(sensors?.ScreenEnabled)} · Wi-Fi {SwitchText(sensors?.WifiEnabled)}" +
            $" · 电源 {SwitchText(sensors?.PowerEnabled)}";

        var next = Math.Min(foreground is null ? long.MaxValue : foregroundDeadline,
            sensors is null ? long.MaxValue : sensorsDeadline);
        if (next != long.MaxValue)
        {
            liveExpiryTimer.Interval = TimeSpan.FromMilliseconds(Math.Max(1, next - Environment.TickCount64));
            liveExpiryTimer.Start();
        }
    }

    internal static string WifiStatus(LiveSensors sensors) => sensors switch
    {
        { WifiEnabled: false } => "Wi-Fi 感知未开启。",
        { WifiConnected: true } => "Wi-Fi 已连接。",
        { WifiConnected: false } => "Wi-Fi 未连接。",
        _ => "Wi-Fi 连接状态待确认。",
    };

    private static string SwitchText(bool? enabled) => enabled switch
    {
        true => "开",
        false => "关",
        _ => "待确认",
    };
}

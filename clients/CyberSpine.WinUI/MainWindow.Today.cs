using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using System.Globalization;
using Windows.System;

namespace CyberSpine.WinUI;

internal sealed record ActivityBasis(string Heading, string Scope, string? App = null,
    ulong? DurationMs = null, ulong Scale = 1, string DayLabel = "今天")
{
    public string Label => DurationMs is ulong duration
        ? $"{Heading} · {MainWindow.ActivityDuration(duration)}" : Heading;
    public bool CanOpen => DurationMs != 0;
    public string EmptyNotice => $"{DayLabel}没有这类时段。";
    public string ActionName => $"{Label}，点开看时段";
    public double Percent => 100.0 * DurationMs.GetValueOrDefault() / Scale;
    public Visibility ActionVisibility => CanOpen ? Visibility.Visible : Visibility.Collapsed;
    public Visibility EmptyVisibility => CanOpen ? Visibility.Collapsed : Visibility.Visible;
    public Visibility BarVisibility => DurationMs is > 0 ? Visibility.Visible : Visibility.Collapsed;
}

internal sealed record PeriodRow(string Name, string Range, string Duration);

public sealed partial class MainWindow
{
    private const int ActivityPageSize = 25;
    private const string ActivityDayChanged = "北京时间已换日。请刷新后查看今天的记录。";
    private static readonly ActivityFilter AllActivity = new(ActivityKind.All);

    private ActivityReport? activityReport;
    private long activityDayStartMs;
    private DateTime overviewActivityDay;
    private (ActivityBasis Basis, DateTime Day)? pendingActivityDrill;
    private HistorySegment[] periodRecords = [];
    private int activityOffset;
    private bool activityReading;

    private void OpenTodayClicked(object sender, RoutedEventArgs args) =>
        Navigation.SelectedItem = HistoryNavItem;

    private async Task ReadTodayAsync()
    {
        if (activityReading || closing.IsCancellationRequested)
            return;

        var drill = pendingActivityDrill;
        pendingActivityDrill = null;
        ClearToday("正在读取活动…");
        SetActivityReading(true);
        try
        {
            if (drill.HasValue)
                HistoryDay.SelectedIndex = 0;

            var yesterday = HistoryDay.SelectedIndex == 1;
            var recent = HistoryDay.SelectedIndex == 2;
            var selectedDay = BeijingDay().AddDays(yesterday ? -1 : 0);
            var dayStartMs = new DateTimeOffset(selectedDay, TimeSpan.FromHours(8)).ToUnixTimeMilliseconds();
            var reply = await Task.Run(() => ResidentClient.ReadActivitySummary(dayStartMs));
            if (closing.IsCancellationRequested)
                return;
            if (selectedDay != BeijingDay().AddDays(yesterday ? -1 : 0) ||
                (drill is { } target && target.Day != selectedDay))
            {
                ClearToday(ActivityDayChanged);
                return;
            }
            if (reply is not { Status: "summary", Bounds: { } bounds, Snapshot: { } revision, ActiveMs: ulong active } ||
                bounds.DayStartMs != dayStartMs)
            {
                ClearToday(ActivityMessage(reply.Status));
                historyTodayEmpty = !yesterday && reply.Status == "no_records";
                RenderUsageRecording();
                return;
            }

            var (status, report) = await Task.Run(() =>
                ResidentClient.ReadActivityReport(bounds, revision, reply.Gaps is not null, recent, closing));
            if (closing.IsCancellationRequested)
                return;
            if (selectedDay != BeijingDay().AddDays(yesterday ? -1 : 0))
            {
                ClearToday(ActivityDayChanged);
                return;
            }
            if (report is null)
            {
                ClearToday(ActivityMessage(status));
                historyTodayEmpty = !yesterday && status == "no_records" && active == 0;
                RenderUsageRecording();
                return;
            }

            activityReport = report;
            activityDayStartMs = dayStartMs;
            historyTodayEmpty = !yesterday && active == 0;
            RenderUsageRecording();
            HistoryNotice.Text = $"{selectedDay.ToString("yyyy-MM-dd", CultureInfo.InvariantCulture)}（北京时间）· 历史记录";
            RenderActivityChart(report);
            ActivityLocator.Visibility = HistoryPeriods.Visibility = Visibility.Visible;

            if (drill?.Basis is { Scope: "active", App: string app })
                ShowActivityDetails(new(ActivityKind.App, app), app);
            else
                ShowActivityDetails(AllActivity, "全部时段");
            if (drill.HasValue)
                BringActivityPeriodsIntoView();
        }
        finally
        {
            SetActivityReading(false);
            if (pendingActivityDrill is not null && HistoryPage.Visibility == Visibility.Visible)
                await ReadTodayAsync();
        }
    }

    private static ActivityBasis UsageBasis(string label, ulong duration, ulong scale, string scope, string? app = null) =>
        new(label, scope, app, duration, scale);

    private static DateTime BeijingDay(long? milliseconds = null) =>
        (milliseconds is long value ? DateTimeOffset.FromUnixTimeMilliseconds(value) : DateTimeOffset.UtcNow)
            .ToOffset(TimeSpan.FromHours(8)).Date;

    private void ShowActivityDetails(ActivityFilter filter, string heading, int offset = 0)
    {
        if (activityReport is not { } report)
            return;
        periodRecords = report.RecordsFor(filter);
        PeriodHeading.Text = heading;
        PeriodNotice.Text = filter.Kind switch
        {
            ActivityKind.Other => "这里合计用时排在前五名之后的应用。可以点开单个应用，也可以继续查看下方所有对应时段。",
            ActivityKind.Unassigned => "这些时段没有归到具体应用。每段会显示能核对的原因，原因不明时也会标明。",
            ActivityKind.Locked => "这些时段有电脑锁屏记录。",
            ActivityKind.All => "按时间列出选定区段的历史记录。点图上的色块可定位到对应时段。",
            _ => "逐段列出选定区段内的应用记录。用时按起止时间截在所选区段内。",
        };
        if (periodRecords.Length == 0)
            PeriodNotice.Text = "所选区段没有这类记录。";
        else if (filter.Kind != ActivityKind.All)
            PeriodNotice.Text += $" 占比按所选区段的 {ActivityDuration(report.Window.DurationMs)} 计算。";

        var members = filter.Kind == ActivityKind.Other
            ? report.OtherApps
            : report.OtherApps.Any(app => app.Filter == filter)
                ? report.MainRows.Where(row => row.Filter.Kind == ActivityKind.Other).Concat(report.OtherApps).ToArray()
                : [];
        ActivityOtherApps.ItemsSource = ChartRows(report, members);
        ActivityOtherApps.Visibility = Show(members.Length > 0);
        ShowActivityPage(offset);
    }

    private void ShowActivityPage(int offset)
    {
        activityOffset = offset;
        Periods.ItemsSource = periodRecords.Skip(offset).Take(ActivityPageSize)
            .Select(item => ToActivityPeriod(item, "timeline")).ToArray();
        UpdateActivityPaging();
    }

    private void UpdateActivityPaging()
    {
        ActivityPrevious.IsEnabled = !activityReading && activityOffset > 0;
        ActivityNext.IsEnabled = !activityReading && periodRecords.Length - activityOffset > ActivityPageSize;
    }

    private void ActivityLocateClicked(object sender, RoutedEventArgs args) => LocateActivity();

    private void ActivityClockKeyDown(object sender, KeyRoutedEventArgs args)
    {
        if (args.Key == VirtualKey.Enter)
        {
            args.Handled = true;
            LocateActivity();
        }
    }

    private void LocateActivity()
    {
        if (activityReading || activityReport is not { } report)
            return;
        if (BeijingDay(activityDayStartMs) != BeijingDay().AddDays(HistoryDay.SelectedIndex == 1 ? -1 : 0))
        {
            ClearToday(ActivityDayChanged);
            return;
        }
        if (!TryActivityInstant(ActivityClock.Text, activityDayStartMs, out var atMs))
        {
            ActivityLocateNotice.Text = "请输入 24 小时制时间，例如 14:30 或 14:30:15。";
        }
        else if (atMs < report.Window.StartMs || atMs >= report.Window.EndMs)
        {
            ActivityLocateNotice.Text = "这个时刻超出图上的区段。可以换区段，或刷新后再试。";
        }
        else if (ShowActivityAt(atMs))
        {
            return;
        }
        else
        {
            ActivityLocateNotice.Text = $"{Time(atMs)} 那段时间没有记录。";
        }
        ActivityClock.Focus(FocusState.Programmatic);
    }

    private bool ShowActivityAt(long atMs)
    {
        if (activityReport is not { } report)
            return false;
        var index = report.IndexAt(atMs);
        if (index < 0)
            return false;

        ShowActivityDetails(AllActivity, "全部时段", index / ActivityPageSize * ActivityPageSize);
        var record = ToActivityPeriod(report.Segments[index], "timeline");
        PeriodNotice.Text = $"已定位到「{record.Name}」· {record.Range} · {record.Duration}";
        ActivityLocateNotice.Text = "";
        BringActivityPeriodsIntoView();
        return true;
    }

    private static bool TryActivityInstant(string text, long dayStartMs, out long atMs)
    {
        atMs = dayStartMs;
        if (!DateTime.TryParseExact(text.Trim(), ["H:mm", "H:mm:ss"], CultureInfo.InvariantCulture,
                DateTimeStyles.NoCurrentDateDefault, out var time))
            return false;
        atMs += time.TimeOfDay.Ticks / TimeSpan.TicksPerMillisecond;
        return true;
    }

    private void ActivityBasisClicked(object sender, RoutedEventArgs args)
    {
        if (sender is not Button { DataContext: ActivityBasis { CanOpen: true } basis } ||
            HomePage.Visibility != Visibility.Visible)
            return;
        if (overviewActivityDay != BeijingDay())
        {
            OverviewActivityNotice.Text = ActivityDayChanged;
            OverviewActivityNotice.Visibility = Visibility.Visible;
            return;
        }
        pendingActivityDrill = (basis, overviewActivityDay);
        Navigation.SelectedItem = HistoryNavItem;
    }

    private void BringActivityPeriodsIntoView()
    {
        if (!closing.IsCancellationRequested && pendingActivityDrill is null &&
            HistoryPage.Visibility == Visibility.Visible && HistoryPeriods.Visibility == Visibility.Visible)
        {
            HistoryPeriods.StartBringIntoView();
            PeriodTitle.Focus(FocusState.Programmatic);
        }
    }

    private async void HistoryDayChanged(object sender, SelectionChangedEventArgs args)
    {
        if (HistoryPage?.Visibility == Visibility.Visible)
            await ReadTodayAsync();
    }

    private void ActivityPreviousClicked(object sender, RoutedEventArgs args) =>
        ShowActivityPage(activityOffset - ActivityPageSize);

    private void ActivityNextClicked(object sender, RoutedEventArgs args) =>
        ShowActivityPage(activityOffset + ActivityPageSize);

    private void SetActivityReading(bool reading)
    {
        activityReading = reading;
        if (closing.IsCancellationRequested)
            return;
        HistoryDay.IsEnabled = !reading;
        ActivityClock.IsEnabled = ActivityLocate.IsEnabled = !reading;
        UpdateActivityPaging();
    }

    private void ClearToday(string message)
    {
        activityReport = null;
        historyTodayEmpty = false;
        RenderUsageRecording();
        periodRecords = [];
        activityOffset = 0;
        HistoryNotice.Text = message;
        ActivityLocateNotice.Text = "";
        ActivityLocator.Visibility = HistoryCharts.Visibility = HistoryPeriods.Visibility = Visibility.Collapsed;
        ActivityTotals.ItemsSource = ActivityOtherApps.ItemsSource = Periods.ItemsSource = null;
        ActivityTimeline.Children.Clear();
    }

    private static string ActivityMessage(string status) => status switch
    {
        "no_records" => "所选区段没有可查的活动记录。",
        "outside_retention" => "这一天的活动记录已超过保留期限。",
        "disconnected" => "没有连上后台。请确认后台正在运行，再点击刷新。",
        "older_bridge" => "当前客户端组件还不能读取逐段记录，请更新客户端。",
        "changed" => "活动记录有更新。点击刷新后重新核对。",
        _ => "暂时读不到活动记录，请点击刷新。",
    };

    private static PeriodRow ToActivityPeriod(HistorySegment item, string scope) =>
        new(item.App ?? GapText(item.GapReason, scope),
            $"{ActivityTime(item.StartMs)} – {ActivityTime(item.EndMs, BeijingDay(item.EndMs) != BeijingDay(item.StartMs))}",
            ActivityDuration(item.DurationMs));

    private static string GapText(string? reason, string scope) => reason switch
    {
        "locked" => "电脑锁屏",
        "idle" => "没有记录 · 电脑一段时间没收到操作",
        "paused" => "没有记录 · CyberSpine 暂停了记录",
        "foreground_disabled" => "没有记录 · 前台应用记录未开启",
        "resident_stopped" => "没有记录 · CyberSpine 当时没在运行",
        "short_app" => "没有保存 · 应用停留太短",
        "write_failed" => "没有保存 · 应用用时没写入成功",
        "foreground_unavailable" => "读取失败 · 没读到正在用的应用",
        "session_unavailable" => "读取失败 · 没读到电脑是否锁屏",
        "poll_failed" => "读取失败 · CyberSpine 没读到这段活动",
        "sampling_interrupted" => "读取中断 · 当时没有留下中断原因",
        null when scope is "recorded" or "locked" => "电脑锁屏",
        _ => "原因不明 · 当时没有留下可核对的记录",
    };

    private static string ActivityTime(long milliseconds, bool includeDate = false) =>
        $"{Time(milliseconds, includeDate)}.{milliseconds % 1000:000}";

    internal static string ActivityDuration(ulong milliseconds)
    {
        var fraction = milliseconds % 1000;
        if (fraction == 0)
            return Duration(milliseconds);

        var seconds = milliseconds / 1000;
        var fractionalSeconds = $"{seconds % 60}.{fraction:000} 秒";
        return seconds switch
        {
            < 60 => fractionalSeconds,
            < 3600 => $"{seconds / 60} 分 {fractionalSeconds}",
            _ => $"{seconds / 3600} 小时 {seconds / 60 % 60} 分 {fractionalSeconds}",
        };
    }
}

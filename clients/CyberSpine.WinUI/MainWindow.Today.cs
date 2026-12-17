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
    private static readonly ActivityBasis AllActivity = new("全部时段", "timeline");

    private ActivityHistoryReply? todaySummary;
    private ActivityBasis currentBasis = AllActivity;
    private DateTime overviewActivityDay;
    private (ActivityBasis Basis, DateTime Day)? pendingActivityDrill;
    private int activityOffset;
    private bool activityHasMore;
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
            long? dayStartMs = yesterday
                ? new DateTimeOffset(BeijingDay().AddDays(-1), TimeSpan.FromHours(8)).ToUnixTimeMilliseconds()
                : null;
            var reply = await Task.Run(() => ResidentClient.ReadActivitySummary(dayStartMs));
            if (closing.IsCancellationRequested)
                return;
            if (drill is { } target &&
                (target.Day != BeijingDay() ||
                 (reply.Bounds is { } returnedBounds && BeijingDay(returnedBounds.DayStartMs) != target.Day)))
            {
                ClearToday(ActivityDayChanged);
                return;
            }
            if (reply is not
                {
                    Status: "summary", Bounds: { } bounds, Snapshot: { } revision,
                    ActiveMs: ulong active, LockedMs: ulong locked, UnassignedMs: ulong unassigned, Apps: { } apps
                })
            {
                ClearToday(ActivityMessage(reply.Status));
                historyTodayEmpty = !yesterday && reply.Status == "no_records";
                RenderUsageRecording();
                return;
            }

            todaySummary = reply;
            historyTodayEmpty = !yesterday && active == 0;
            RenderUsageRecording();
            var day = DateTimeOffset.FromUnixTimeMilliseconds(bounds.DayStartMs).ToOffset(TimeSpan.FromHours(8));
            var date = day.ToString("yyyy-MM-dd", CultureInfo.InvariantCulture);
            HistoryNotice.Text = revision.AsOfMs == day.AddDays(1).ToUnixTimeMilliseconds()
                ? $"{date}（北京时间）"
                : $"{date}，截至 {Time(revision.AsOfMs)}（北京时间）";
            var dayLabel = yesterday ? "昨天" : "今天";
            var all = AllActivity with { Scope = reply.Gaps is null ? "recorded" : "timeline", DayLabel = dayLabel };
            ActivityTotals.ItemsSource = ActivityTotalsForDay(all, active, locked, unassigned, apps);
            ActivityMoreApps.Visibility = Show(reply.MoreApps);
            ActivityLocator.Visibility = Visibility.Visible;
            HistorySummary.Visibility = Visibility.Visible;
            HistoryPeriods.Visibility = Visibility.Visible;
            await ReadActivityPageAsync(drill?.Basis ?? all, 0);
            if (drill.HasValue)
                BringActivityPeriodsIntoView();
        }
        finally
        {
            await FinishActivityReadAsync();
        }
    }

    private static ActivityBasis UsageBasis(string label, ulong duration, ulong scale, string scope, string? app = null) =>
        new(label, scope, app, duration, scale);

    private static List<ActivityBasis> ActivityTotalsForDay(ActivityBasis all, ulong active, ulong locked,
        ulong unassigned, AppTotal[] apps)
    {
        var longest = Math.Max(1UL, Math.Max(active, Math.Max(locked, unassigned)));
        longest = Math.Max(longest, apps.Select(app => app.DurationMs).DefaultIfEmpty().Max());
        ActivityBasis Basis(string label, ulong duration, string scope, string? app = null) =>
            UsageBasis(label, duration, longest, scope, app) with { DayLabel = all.DayLabel };

        var totals = new List<ActivityBasis> { all, Basis("前台应用", active, "active") };
        if (locked > 0)
            totals.Add(Basis("锁屏", locked, "locked"));
        if (unassigned > 0)
            totals.Add(Basis("未归类", unassigned, "unassigned"));
        totals.AddRange(apps.Select(app => Basis(app.App, app.DurationMs, "active", app.App)));
        return totals;
    }

    private static DateTime BeijingDay(long? milliseconds = null) =>
        (milliseconds is long value ? DateTimeOffset.FromUnixTimeMilliseconds(value) : DateTimeOffset.UtcNow)
            .ToOffset(TimeSpan.FromHours(8)).Date;

    private async Task ReadActivityPageAsync(ActivityBasis basis, int offset)
    {
        if (todaySummary is not { Bounds: { } bounds, Snapshot: { } revision })
            return;

        if (currentBasis != basis || Periods.ItemsSource is null)
        {
            SetPeriodBasis(basis);
            activityOffset = 0;
            activityHasMore = false;
            Periods.ItemsSource = null;
        }
        PeriodNotice.Text = "正在读取时段…";
        var reply = await Task.Run(() =>
            ResidentClient.ReadActivityPage(bounds, revision, basis.Scope, basis.App, offset, ActivityPageSize));
        if (closing.IsCancellationRequested)
            return;

        if (reply is { Status: "page", Offset: int actualOffset, Segments: { } segments } &&
            actualOffset == offset && reply.Bounds == bounds && reply.Snapshot == revision)
        {
            ApplyActivityPage(basis, actualOffset, reply.HasMore, segments);
            PeriodNotice.Text = segments.Length == 0
                ? $"截至这次读取，{basis.DayLabel}没有「{basis.Heading}」的时段。"
                : "";
        }
        else if (reply.Status is "changed" or "outside_retention" or "no_records" ||
                 reply.Status == "page")
        {
            ClearToday(ActivityMessage(reply.Status == "page" ? "changed" : reply.Status));
        }
        else
        {
            PeriodNotice.Text = ActivityMessage(reply.Status);
        }
    }

    private void SetPeriodBasis(ActivityBasis basis)
    {
        currentBasis = basis;
        PeriodHeading.Text = basis.Scope == "unassigned" ? basis.Label : basis.Heading;
    }

    private void ApplyActivityPage(ActivityBasis basis, int offset, bool hasMore, HistorySegment[] segments)
    {
        SetPeriodBasis(basis);
        activityOffset = offset;
        activityHasMore = hasMore;
        Periods.ItemsSource = segments.Select(item => ToActivityPeriod(item, basis.Scope)).ToArray();
    }

    private async void ActivityLocateClicked(object sender, RoutedEventArgs args) => await LocateActivityAsync();

    private async void ActivityClockKeyDown(object sender, KeyRoutedEventArgs args)
    {
        if (args.Key == VirtualKey.Enter)
        {
            args.Handled = true;
            await LocateActivityAsync();
        }
    }

    private async Task LocateActivityAsync()
    {
        if (activityReading || closing.IsCancellationRequested ||
            todaySummary is not { Bounds: { } bounds, Snapshot: { } snapshot })
            return;

        if (!TryActivityInstant(ActivityClock.Text, bounds.DayStartMs, out var atMs))
        {
            ActivityLocateNotice.Text = "请输入 24 小时制时间，例如 14:30 或 14:30:15。";
            ActivityClock.Focus(FocusState.Programmatic);
            return;
        }
        if (BeijingDay(bounds.DayStartMs) != BeijingDay().AddDays(HistoryDay.SelectedIndex == 1 ? -1 : 0))
        {
            ClearToday(ActivityDayChanged);
            return;
        }
        if (atMs >= snapshot.AsOfMs)
        {
            ActivityLocateNotice.Text = atMs > DateTimeOffset.UtcNow.ToUnixTimeMilliseconds()
                ? "这个时刻还没到。"
                : $"这个时刻的数据还没读到。这次只查到 {ActivityTime(snapshot.AsOfMs)} 之前，请刷新后再定位。";
            return;
        }

        var found = false;
        ActivityLocateNotice.Text = "正在定位时段…";
        SetActivityReading(true);
        try
        {
            var reply = await Task.Run(() => ResidentClient.LocateActivity(atMs, snapshot, ActivityPageSize));
            if (closing.IsCancellationRequested)
                return;

            if (reply is { Status: "page", Offset: int offset, Segments: { } segments } &&
                reply.Bounds == bounds && reply.Snapshot == snapshot && offset >= 0 && offset % ActivityPageSize == 0 &&
                segments.FirstOrDefault(item => ContainsActivityInstant(item, atMs)) is { } hit)
            {
                var basis = AllActivity with { DayLabel = HistoryDay.SelectedIndex == 1 ? "昨天" : "今天" };
                ApplyActivityPage(basis, offset, reply.HasMore, segments);
                PeriodNotice.Text = LocatedActivityNotice(hit, atMs);
                ActivityLocateNotice.Text = "";
                found = true;
            }
            else if (reply.Status is "changed" or "outside_retention" or "page")
            {
                ClearToday(ActivityMessage(reply.Status == "page" ? "changed" : reply.Status));
            }
            else
            {
                ActivityLocateNotice.Text = reply is { Status: "no_records" } && reply.Bounds == bounds
                    ? $"{Time(atMs)} 那段时间没有记录。"
                    : ActivityMessage(reply.Status == "no_records" ? "changed" : reply.Status);
            }
        }
        finally
        {
            await FinishActivityReadAsync();
        }
        if (found)
            BringActivityPeriodsIntoView();
        else if (!closing.IsCancellationRequested && HistoryPage.Visibility == Visibility.Visible &&
                 ActivityLocator.Visibility == Visibility.Visible)
            ActivityClock.Focus(FocusState.Programmatic);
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

    private static bool ContainsActivityInstant(HistorySegment item, long atMs) =>
        atMs >= item.StartMs && (ulong)(atMs - item.StartMs) < item.DurationMs;

    private static string LocatedActivityNotice(HistorySegment item, long atMs)
    {
        var name = item.App ?? (item.GapReason switch
        {
            "paused" => "CyberSpine 当时暂停了记录",
            "missing_evidence" => "数据不可用 · 当时没有留下能说明原因的记录",
            "write_failed" => "数据不可用 · 当时的应用用时没保存成功",
            "foreground_unavailable" => "数据不可用 · 当时没读到正在用的应用",
            "session_unavailable" => "数据不可用 · 当时没读到电脑是否锁屏",
            "poll_failed" => "数据不可用 · 后台没读到这段活动",
            "sampling_interrupted" => "数据不可用 · 记录中断，当时没有留下中断原因",
            _ => GapText(item.GapReason, "timeline"),
        });
        var end = item.StartMs + (long)item.DurationMs;
        var endText = ActivityTime(end, includeDate: BeijingDay(end) != BeijingDay(item.StartMs));
        return $"{Time(atMs)} · {name}（{ActivityTime(item.StartMs)} – {endText}）";
    }

    private async Task ShowActivityPageAsync(ActivityBasis basis, int offset)
    {
        if (activityReading || closing.IsCancellationRequested)
            return;

        SetActivityReading(true);
        try
        {
            await ReadActivityPageAsync(basis, offset);
        }
        finally
        {
            await FinishActivityReadAsync();
        }
    }

    private async void ActivityBasisClicked(object sender, RoutedEventArgs args)
    {
        if (sender is not Button { DataContext: ActivityBasis { CanOpen: true } basis })
            return;

        if (HomePage.Visibility == Visibility.Visible)
        {
            if (overviewActivityDay != BeijingDay())
            {
                OverviewActivityNotice.Text = ActivityDayChanged;
                OverviewActivityNotice.Visibility = Visibility.Visible;
                return;
            }
            pendingActivityDrill = (basis, overviewActivityDay);
            Navigation.SelectedItem = HistoryNavItem;
        }
        else if (!activityReading && HistoryPage.Visibility == Visibility.Visible)
        {
            await ShowActivityPageAsync(basis, 0);
            BringActivityPeriodsIntoView();
        }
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

    private async Task FinishActivityReadAsync()
    {
        SetActivityReading(false);
        if (pendingActivityDrill is not null && HistoryPage.Visibility == Visibility.Visible)
            await ReadTodayAsync();
    }

    private async void ActivityPreviousClicked(object sender, RoutedEventArgs args) =>
        await ShowActivityPageAsync(currentBasis, activityOffset - ActivityPageSize);

    private async void ActivityNextClicked(object sender, RoutedEventArgs args) =>
        await ShowActivityPageAsync(currentBasis, activityOffset + ActivityPageSize);

    private void SetActivityReading(bool reading)
    {
        activityReading = reading;
        if (closing.IsCancellationRequested)
            return;
        HistoryDay.IsEnabled = !reading;
        ActivityTotals.IsEnabled = !reading;
        ActivityClock.IsEnabled = ActivityLocate.IsEnabled = !reading;
        ActivityPrevious.IsEnabled = !reading && activityOffset > 0;
        ActivityNext.IsEnabled = !reading && activityHasMore;
    }

    private void ClearToday(string message)
    {
        todaySummary = null;
        historyTodayEmpty = false;
        RenderUsageRecording();
        activityOffset = 0;
        activityHasMore = false;
        HistoryNotice.Text = message;
        ActivityLocateNotice.Text = "";
        ActivityLocator.Visibility = Visibility.Collapsed;
        HistorySummary.Visibility = HistoryPeriods.Visibility = Visibility.Collapsed;
        ActivityTotals.ItemsSource = Periods.ItemsSource = null;
    }

    private static string ActivityMessage(string status) => status switch
    {
        "no_records" => "这一天没有可查的活动记录。",
        "outside_retention" => "这一天的活动记录已超过保留期限。",
        "disconnected" => "没有连上后台。请确认后台正在运行，再点击刷新。",
        "older_bridge" => "当前客户端组件还不能读取逐段记录，请更新客户端。",
        "changed" => "活动记录有更新。点击刷新后重新核对。",
        _ => "暂时读不到活动记录，请点击刷新。",
    };

    private static PeriodRow ToActivityPeriod(HistorySegment item, string scope) =>
        new(item.App ?? GapText(item.GapReason, scope),
            $"{ActivityTime(item.StartMs)} – {ActivityTime(item.StartMs + (long)item.DurationMs)}",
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

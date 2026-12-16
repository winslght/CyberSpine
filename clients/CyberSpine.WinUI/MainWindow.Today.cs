using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using System.Globalization;

namespace CyberSpine.WinUI;

internal sealed record ActivityBasis(string Label, string Heading, string Scope, string? App = null);
internal sealed record PeriodRow(string Name, string Range, string Duration);

public sealed partial class MainWindow
{
    private const int ActivityPageSize = 25;
    private static readonly ActivityBasis AllActivity = new("全部时段", "全部时段", "timeline");

    private ActivityHistoryReply? todaySummary;
    private ActivityBasis currentBasis = AllActivity;
    private int activityOffset;
    private bool activityHasMore;
    private bool activityReading;

    private void OpenTodayClicked(object sender, RoutedEventArgs args) =>
        Navigation.SelectedItem = HistoryNavItem;

    private async Task ReadTodayAsync()
    {
        if (activityReading || closing.IsCancellationRequested)
            return;

        long? dayStartMs = null;
        if (HistoryDay.SelectedIndex == 1)
        {
            var offset = TimeSpan.FromHours(8);
            var today = DateTimeOffset.UtcNow.ToOffset(offset).Date;
            dayStartMs = new DateTimeOffset(today.AddDays(-1), offset).ToUnixTimeMilliseconds();
        }
        ClearToday("正在读取活动…");
        SetActivityReading(true);
        try
        {
            var reply = await Task.Run(() => ResidentClient.ReadActivitySummary(dayStartMs));
            if (closing.IsCancellationRequested)
                return;
            if (reply is not
                {
                    Status: "summary", Bounds: { } bounds, Snapshot: { } revision,
                    ActiveMs: ulong active, LockedMs: ulong locked, UnassignedMs: ulong unassigned, Apps: { } apps
                })
            {
                ClearToday(ActivityMessage(reply.Status));
                return;
            }

            todaySummary = reply;
            var day = DateTimeOffset.FromUnixTimeMilliseconds(bounds.DayStartMs).ToOffset(TimeSpan.FromHours(8));
            var date = day.ToString("yyyy-MM-dd", CultureInfo.InvariantCulture);
            HistoryNotice.Text = revision.AsOfMs == day.AddDays(1).ToUnixTimeMilliseconds()
                ? $"{date}（北京时间）"
                : $"{date}，截至 {Time(revision.AsOfMs)}（北京时间）";
            var all = reply.Gaps is null ? AllActivity with { Scope = "recorded" } : AllActivity;
            var totals = new List<ActivityBasis> { all, Basis("前台应用", active, "active") };
            if (reply.Gaps is { } gaps)
            {
                totals.Add(Basis("没在记录", gaps.NotRunningMs, "not_running"));
                totals.Add(Basis("记录丢了", gaps.DiscardedMs, "discarded"));
                totals.Add(Basis("采集出错或原因没保存", gaps.CollectionErrorMs, "collection_error"));
            }
            else
            {
                totals.Add(Basis("锁屏", locked, "locked"));
                totals.Add(Basis("缺口原因没保存", unassigned, "unassigned"));
            }
            totals.AddRange(apps.Select(app => Basis(app.App, app.DurationMs, "active", app.App)));
            ActivityTotals.ItemsSource = totals;
            ActivityMoreApps.Visibility = Show(reply.MoreApps);
            HistorySummary.Visibility = Visibility.Visible;
            HistoryPeriods.Visibility = Visibility.Visible;
            PeriodHeading.Text = AllActivity.Heading;
            await ReadActivityPageAsync(all, 0);
        }
        finally
        {
            SetActivityReading(false);
        }
    }

    private static ActivityBasis Basis(string label, ulong duration, string scope, string? app = null) =>
        new($"{label} · {ActivityDuration(duration)}", label, scope, app);

    private async Task ReadActivityPageAsync(ActivityBasis basis, int offset)
    {
        if (todaySummary is not { Bounds: { } bounds, Snapshot: { } revision })
            return;

        PeriodNotice.Text = "正在读取时段…";
        var reply = await Task.Run(() =>
            ResidentClient.ReadActivityPage(bounds, revision, basis.Scope, basis.App, offset, ActivityPageSize));
        if (closing.IsCancellationRequested)
            return;

        if (reply is { Status: "page", Offset: int actualOffset, Segments: { } segments } &&
            actualOffset == offset && reply.Bounds == bounds && reply.Snapshot == revision)
        {
            currentBasis = basis;
            activityOffset = offset;
            activityHasMore = reply.HasMore;
            PeriodHeading.Text = basis.Heading;
            Periods.ItemsSource = segments.Select(item => ToActivityPeriod(item, basis.Scope)).ToArray();
            PeriodNotice.Text = segments.Length == 0 ? "这一项没有时段。" : "";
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
            SetActivityReading(false);
        }
    }

    private async void ActivityBasisClicked(object sender, RoutedEventArgs args)
    {
        if (!activityReading && sender is HyperlinkButton { DataContext: ActivityBasis basis })
        {
            HistoryPeriods.StartBringIntoView();
            await ShowActivityPageAsync(basis, 0);
        }
    }

    private async void HistoryDayChanged(object sender, SelectionChangedEventArgs args)
    {
        if (HistoryPage?.Visibility == Visibility.Visible)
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
        ActivityPrevious.IsEnabled = !reading && activityOffset > 0;
        ActivityNext.IsEnabled = !reading && activityHasMore;
    }

    private void ClearToday(string message)
    {
        todaySummary = null;
        activityOffset = 0;
        activityHasMore = false;
        HistoryNotice.Text = message;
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
        "locked" => "没在记录 · 电脑锁屏",
        "idle" => "没在记录 · 电脑没收到操作",
        "paused" => "没在记录 · 后台已暂停",
        "foreground_disabled" => "没在记录 · 前台应用记录未开启",
        "resident_stopped" => "没在记录 · 后台已退出",
        "short_app" => "记录丢了 · 应用停留太短，没保存",
        "write_failed" => "记录丢了 · 读取到了，没保存成功",
        "foreground_unavailable" => "采集出错 · 没读到正在用的应用",
        "session_unavailable" => "采集出错 · 没读到电脑是否锁屏",
        "poll_failed" => "采集出错 · 后台读取失败",
        "sampling_interrupted" => "采集出错 · 读数中断，原因没留下",
        "missing_evidence" => "缺口原因没保存",
        _ => scope == "unassigned" ? "缺口原因没保存" : "锁屏",
    };

    private static string ActivityTime(long milliseconds, bool includeDate = false) =>
        $"{Time(milliseconds, includeDate)}.{milliseconds % 1000:000}";

    private static string ActivityDuration(ulong milliseconds)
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

using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using System.Globalization;

namespace CyberSpine.WinUI;

internal sealed record ActivityBasis(string Label, string Heading, string Scope, string? App = null);
internal sealed record PeriodRow(string Name, string Range, string Duration);

public sealed partial class MainWindow
{
    private const int ActivityPageSize = 25;
    private static readonly ActivityBasis AllActivity = new("全部记录", "全部记录", "recorded");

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

        ClearToday("正在读取今天的活动…");
        SetActivityReading(true);
        try
        {
            var reply = await Task.Run(ResidentClient.ReadTodaySummary);
            if (closing.IsCancellationRequested)
                return;
            if (reply is not
                {
                    Status: "summary", Bounds: { } bounds, Snapshot: { } revision,
                    ActiveMs: ulong active, LockedMs: ulong locked, UnassignedMs: ulong gaps, Apps: { } apps
                })
            {
                ClearToday(ActivityMessage(reply.Status));
                return;
            }

            todaySummary = reply;
            var day = DateTimeOffset.FromUnixTimeMilliseconds(bounds.DayStartMs).ToOffset(TimeSpan.FromHours(8));
            HistoryNotice.Text = $"{day.ToString("yyyy-MM-dd", CultureInfo.InvariantCulture)}，截至 {Time(revision.AsOfMs)}（北京时间）";
            ActivityTotals.ItemsSource = new[]
            {
                AllActivity,
                Basis("前台应用", active, "active"),
                Basis("锁屏", locked, "locked"),
                Basis("未记录的间隔", gaps, "unassigned"),
            }.Concat(apps.Select(app => Basis(app.App, app.DurationMs, "active", app.App))).ToArray();
            ActivityMoreApps.Visibility = Show(reply.MoreApps);
            HistorySummary.Visibility = Visibility.Visible;
            HistoryPeriods.Visibility = Visibility.Visible;
            PeriodHeading.Text = AllActivity.Heading;
            await ReadActivityPageAsync(AllActivity, 0);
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
            ResidentClient.ReadTodayPage(bounds, revision, basis.Scope, basis.App, offset, ActivityPageSize));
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
            PeriodNotice.Text = segments.Length == 0 ? "这一项没有时段。" :
                basis.Scope == "unassigned" ? "这些间隔两边都有记录，期间没有活动记录。" : "";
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

    private async void ActivityPreviousClicked(object sender, RoutedEventArgs args) =>
        await ShowActivityPageAsync(currentBasis, activityOffset - ActivityPageSize);

    private async void ActivityNextClicked(object sender, RoutedEventArgs args) =>
        await ShowActivityPageAsync(currentBasis, activityOffset + ActivityPageSize);

    private void SetActivityReading(bool reading)
    {
        activityReading = reading;
        if (closing.IsCancellationRequested)
            return;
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
        "no_records" => "今天还没有活动记录。",
        "outside_retention" => "这一天的活动记录已超过保留期限。点击刷新可查看今天。",
        "disconnected" => "没有连上后台。请确认后台正在运行，再点击刷新。",
        "older_bridge" => "当前客户端组件还不能读取逐段记录，请更新客户端。",
        "changed" => "活动记录有更新。点击刷新后重新核对。",
        _ => "暂时读不到活动记录，请点击刷新。",
    };

    private static PeriodRow ToActivityPeriod(Segment item, string scope) =>
        new(item.App ?? (scope == "unassigned" ? "未记录的间隔" : "锁屏"),
            $"{ActivityTime(item.StartMs)} – {ActivityTime(item.StartMs + (long)item.DurationMs)}",
            ActivityDuration(item.DurationMs));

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

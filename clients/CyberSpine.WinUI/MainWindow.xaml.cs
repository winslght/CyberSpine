using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using System.Globalization;

namespace CyberSpine.WinUI;

public sealed partial class MainWindow : Window
{
    private readonly DispatcherQueueTimer timer;
    private readonly CancellationTokenSource lifetime = new();
    private readonly CancellationToken closing;
    private int failures;
    private bool refreshing;
    private bool updatingFilter;
    private AppRow[] appRows = [];
    private PeriodRow[] periodRows = [];
    private DecisionRow[] decisionRows = [];

    public MainWindow()
    {
        InitializeComponent();
        AppWindow.Resize(new(1120, 790));
        closing = lifetime.Token;
        timer = DispatcherQueue.CreateTimer();
        timer.IsRepeating = false;
        timer.Tick += Poll;
        Closed += (_, _) =>
        {
            timer.Stop();
            lifetime.Cancel();
            lifetime.Dispose();
        };
        Root.Loaded += OnLoaded;
        Navigation.SelectedItem = Navigation.MenuItems[0];
    }

    private async void OnLoaded(object sender, RoutedEventArgs args)
    {
        Root.Loaded -= OnLoaded;
        await RefreshAsync();
    }

    private async void Poll(DispatcherQueueTimer sender, object args) => await RefreshAsync();
    private async void RefreshClicked(object sender, RoutedEventArgs args) => await RefreshAsync();

    private async Task RefreshAsync()
    {
        if (refreshing || closing.IsCancellationRequested)
            return;

        // One worker at a time. A closed window discards its last response.
        timer.Stop();
        refreshing = true;
        RefreshButton.IsEnabled = false;
        try
        {
            var result = await Task.Run(ResidentClient.Read);
            if (closing.IsCancellationRequested)
                return;

            Render(result);
            failures = result.Data is { Connected: true } ? 0 : Math.Min(failures + 1, 3);
        }
        finally
        {
            refreshing = false;
            if (!closing.IsCancellationRequested)
            {
                RefreshButton.IsEnabled = true;
                timer.Interval = TimeSpan.FromSeconds(failures switch { 0 => 5, 1 => 8, 2 => 16, _ => 30 });
                timer.Start();
            }
        }
    }

    private void Render(ReadResult result)
    {
        var data = result.Data;
        var connected = data is { Connected: true };
        var partial = connected && (data!.Live is null || data.History is null || data.Judgements is null);
        var title = connected ? partial ? "后台已连接，部分数据暂不可用" : "后台已连接" : "后台未连接";
        var message = result.Error ?? (connected ? "" : "请确认后台正在运行。客户端会自动重连。");
        if (Connection.Title != title)
            Connection.Title = title;
        if (Connection.Message != message)
            Connection.Message = message;
        Connection.Severity = connected && !partial ? InfoBarSeverity.Success : InfoBarSeverity.Warning;

        var live = data?.Live;
        var foreground = live is { Recording: "running", Enabled: true } ? live.Foreground : null;
        CurrentApp.Text = foreground?.App ?? (live switch
        {
            { Recording: "pausing" } => "正在暂停",
            { Recording: "paused" } => "记录已暂停",
            { Recording: "running", Enabled: false } => "前台记录未开启",
            { Recording: "running" } => "暂未读到前台应用",
            _ => "前台状态不可用",
        });
        CurrentDetail.Text = foreground is null ? "" :
            $"已记录 {Duration(foreground.DurationMs)} · 自 {Time(foreground.StartedMs)} 起 · 更新于 {Time(foreground.ObservedMs)}（北京时间）";

        RenderHistory(data?.History);
        RenderJudgements(data?.Judgements, data?.Rules ?? []);
    }

    private void RenderHistory(History? history)
    {
        TodayTotal.Text = history switch
        {
            null => "今日活动暂不可用",
            { TotalMs: null, Apps.Length: 0 } => "今天还没有可统计的前台应用时段",
            { TotalMs: null } => "应用累计时长暂不可用",
            _ => $"已记录 {Duration(history.TotalMs!.Value)} · 条形表示占已记录前台应用用时的比例",
        };
        if (history is { MoreApps: true } or { Apps.Length: > 6 })
            TodayTotal.Text += " · 仅显示用时较长的应用";

        var rows = history?.Apps.Select(app =>
        {
            var percent = history.TotalMs is > 0 ? Math.Min(100, 100.0 * app.DurationMs / history.TotalMs.Value) : 0;
            return new AppRow(app.App, Duration(app.DurationMs), percent, $"占比 {percent:0.#}%");
        }).ToArray() ?? [];
        if (!appRows.SequenceEqual(rows))
        {
            appRows = rows;
            Apps.ItemsSource = rows.Take(6).ToArray();
        }

        HistoryNotice.Text = history is null ? "活动记录暂不可用" :
            $"今日累计 · 前台应用 {DurationOrUnavailable(history.TotalMs)} · 锁屏 {DurationOrUnavailable(history.LockedMs)} · 未归类 {DurationOrUnavailable(history.UnassignedMs)}";
        var periods = history is null ? [] : history.Recent
            .Select(segment => ToPeriod(segment, segment.App is null ? PeriodKind.Locked : PeriodKind.App))
            .Concat(history.RecentUnassigned.Select(segment => ToPeriod(segment, PeriodKind.Unknown)))
            .OrderByDescending(row => row.StartMs).ToArray();

        var options = new[] { new FilterOption("全部时段", null) }
            .Concat(rows.Select(row => new FilterOption(row.Name, row.Name)))
            .Concat(periods.Where(row => row.Kind == PeriodKind.App)
                .Select(row => new FilterOption(row.Name, row.Name))).Distinct().ToArray();
        if (Filter.ItemsSource is not FilterOption[] oldOptions || !oldOptions.SequenceEqual(options))
        {
            var selected = Filter.SelectedItem as FilterOption;
            updatingFilter = true;
            Filter.ItemsSource = options;
            Filter.SelectedItem = options.Contains(selected) ? selected : options[0];
            updatingFilter = false;
        }

        periodRows = periods;
        RenderPeriods();
    }

    private void RenderPeriods()
    {
        var app = (Filter.SelectedItem as FilterOption)?.App;
        var visible = app is null ? periodRows :
            periodRows.Where(row => row.Kind == PeriodKind.App && row.Name == app).ToArray();
        if (Periods.ItemsSource is not PeriodRow[] current || !current.SequenceEqual(visible))
            Periods.ItemsSource = visible;
        PeriodEmpty.Text = visible.Length == 0 ? "没有可显示的最近时段" : "";
        PeriodEmpty.Visibility = visible.Length == 0 ? Visibility.Visible : Visibility.Collapsed;
    }

    private void RenderJudgements(Judgement[]? judgements, Rule[] rules)
    {
        var rows = (judgements ?? []).Select(item => new DecisionRow(item.AtMs, "应用切换判断",
                item.Observed, item.Assessment, item.Suggestion))
            .Concat(rules.Select(item => new DecisionRow(item.AtMs, "本机规则",
                "", item.Assessment, null)))
            .OrderByDescending(item => item.AtMs).ToArray();
        if (!decisionRows.SequenceEqual(rows))
        {
            decisionRows = rows;
            Decisions.ItemsSource = rows;
            LatestDecision.Content = rows.FirstOrDefault();
        }
        JudgementNotice.Text = judgements is null ? "应用切换判断暂不可用" :
            rows.Length == 0 ? "后台还没有提供判断记录" : "最近的判断 · 北京时间";
        LatestEmpty.Text = rows.Length == 0 ? JudgementNotice.Text : "";
        LatestEmpty.Visibility = rows.Length == 0 ? Visibility.Visible : Visibility.Collapsed;
        LatestDecision.Visibility = rows.Length > 0 ? Visibility.Visible : Visibility.Collapsed;
    }

    private void Navigate(NavigationView sender, NavigationViewSelectionChangedEventArgs args)
    {
        if (args.SelectedItem is not NavigationViewItem item)
            return;

        Heading.Text = (string)item.Content;
        HomePage.Visibility = Show(item.Tag is "home");
        HistoryPage.Visibility = Show(item.Tag is "history");
        JudgementPage.Visibility = Show(item.Tag is "judgements");
        Scroll.ChangeView(null, 0, null, true);
    }

    private void AppClicked(object sender, ItemClickEventArgs args)
    {
        if (args.ClickedItem is AppRow row && Filter.ItemsSource is FilterOption[] options)
        {
            Filter.SelectedItem = options.FirstOrDefault(option => option.App == row.Name);
            Navigation.SelectedItem = Navigation.MenuItems[1];
        }
    }

    private void FilterChanged(object sender, SelectionChangedEventArgs args)
    {
        if (!updatingFilter)
            RenderPeriods();
    }

    private static PeriodRow ToPeriod(Segment item, PeriodKind kind)
    {
        var end = (long)Int128.Min(long.MaxValue, (Int128)item.StartMs + item.DurationMs);
        return new(item.StartMs, kind, kind switch
        {
            PeriodKind.Locked => "锁屏",
            PeriodKind.Unknown => "未归类",
            _ => item.App!,
        }, $"{Time(item.StartMs)} – {Time(end)}", Duration(item.DurationMs));
    }

    internal static string Time(long milliseconds, bool includeDate = false)
    {
        // Backend day boundaries and GPUI both use Beijing time.
        if (milliseconds is < -62135596800000 or > 253402271999999)
            return "时间不可用";
        return DateTimeOffset.FromUnixTimeMilliseconds(milliseconds).ToOffset(TimeSpan.FromHours(8))
            .ToString(includeDate ? "MM-dd HH:mm:ss" : "HH:mm:ss", CultureInfo.InvariantCulture);
    }

    private static string DurationOrUnavailable(ulong? milliseconds) =>
        milliseconds is ulong value ? Duration(value) : "暂无统计";

    private static string Duration(ulong milliseconds)
    {
        var seconds = milliseconds / 1000;
        return seconds switch
        {
            0 when milliseconds != 0 => "不足 1 秒",
            < 60 => $"{seconds} 秒",
            < 3600 => $"{seconds / 60} 分 {seconds % 60} 秒",
            _ => $"{seconds / 3600} 小时 {seconds / 60 % 60} 分 {seconds % 60} 秒",
        };
    }

    private static Visibility Show(bool value) => value ? Visibility.Visible : Visibility.Collapsed;

}

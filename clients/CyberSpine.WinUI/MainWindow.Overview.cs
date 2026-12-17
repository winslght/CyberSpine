using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using System.Globalization;
using System.Text.RegularExpressions;

namespace CyberSpine.WinUI;

internal sealed record OverviewBar(string Label, double Value, double Scale, bool HasValue = true)
{
    public double Percent => 100 * Value / Scale;
    public Visibility BarVisibility => HasValue ? Visibility.Visible : Visibility.Collapsed;
}

internal sealed record OverviewJudgementRow(long AtMs, string What, string? Result = null, string? Id = null)
{
    public bool IsAppJudgement => Result is not null;
    public string Heading => $"{MainWindow.Time(AtMs, true)} · {(IsAppJudgement ? "应用切换" : "本机规则变化")}";
    public Visibility ResultVisibility => IsAppJudgement ? Visibility.Visible : Visibility.Collapsed;
    public string ActionName => IsAppJudgement
        ? $"{Heading}。{What.TrimEnd('。')}。{Result}。在判断页查看"
        : $"{Heading}。{What.TrimEnd('。')}。在判断页查看";
}

public sealed partial class MainWindow
{
    private const string OverviewDisconnected = "没连上后台，暂时看不到记录。";
    private const int OverviewJudgementLimit = 5;
    private static readonly Regex DailyJudgementCount = new(
        @"\A(?:今天|昨天|[2-6] 天前)判断([0-9]{1,2})(?:\+)?轮、",
        RegexOptions.CultureInvariant);

    private ActivityPreview? overviewActivity;
    private Live? overviewSnapshotLive;
    private string? currentSituation;
    private OverviewJudgementRow? pendingOverviewJudgement;

    private void RenderOverviewCards(Snapshot? snapshot, DateTime? snapshotDay = null)
    {
        overviewSnapshotLive = snapshot?.Live;
        overviewActivityDay = snapshotDay.GetValueOrDefault();
        overviewActivity = snapshotDay == BeijingDay() ? snapshot?.ActivityPreview : null;
        UpdateOverviewActivityNotice();
        RenderUsageRecording();

        var apps = overviewActivity?.Apps ?? [];
        var longest = Math.Max(1UL, apps.Select(app => app.DurationMs).DefaultIfEmpty().Max());
        SetOverviewRows(OverviewAppBars, apps.Select(app =>
            UsageBasis(app.App, app.DurationMs, longest, "active", app.App)).ToArray());

        var periods = overviewActivity?.RecentTimeline;
        if (periods is null && overviewActivity?.Recent is { Length: > 0 } saved)
        {
            var recorded = saved.Reverse().Select(item => new HistorySegment(
                item.App, item.StartMs, item.DurationMs, item.App is null ? "locked" : null));
            var window = new ActivityWindow(saved[^1].StartMs, saved[0].StartMs + (long)saved[0].DurationMs);
            periods = new ActivityReport(window, recorded).Segments.Reverse().Take(saved.Length).ToArray();
        }
        SetOverviewRows(OverviewPeriods, (periods ?? []).Select(ToActivityPeriod).ToArray());
        OverviewRecentActivity.Visibility = Show(periods is { Length: > 0 });

        var cards = snapshot?.OverviewCards;
        var unavailable = backendConnected ? "暂时读不到后台记录。" : OverviewDisconnected;
        currentSituation = cards?.Situation.Text;
        RenderCurrentJudgement();
        RenderOverviewJudgements(snapshot);

        (DraftLine.Text, DraftBasis.Text) = cards?.Draft.Text switch
        {
            "暂无" => ("当前没有情况说明", "后台还没有准备新的情况说明。"),
            "暂无当前说明" => ("当前没有情况说明", "之前的说明已不再适用于当前情况。"),
            "已准备好，摘要暂不可用" => ("已准备一份说明", "暂时读不到这份说明的内容。"),
            "已准备好" or "暂无数据" or "暂时读不到" or "状态暂不可用" or "无法读取状态"
                => ("暂时读不到情况说明", "可以稍后刷新再看。"),
            null => (unavailable, unavailable),
            var summary => ("查看情况说明", summary),
        };

        var days = cards?.Days ?? [];
        WeeklyLine.Text = cards?.Weekly.Text switch
        {
            "近七日暂无记录。" => "近七天还没有判断记录。",
            "暂时无法读取近七日的计数。" => "暂时读不到近七天的判断次数。",
            var text => text ?? unavailable,
        };
        var bars = WeeklyBars(days);
        WeeklyNotice.Text = bars.Any(bar => bar.HasValue)
            ? "按天统计（北京时间）。条长表示当天的判断次数。"
            : days.Length > 0 ? "按天统计（北京时间）。" : WeeklyLine.Text;
        if (bars.Any(bar => bar.HasValue && bar.Label.Contains("判断99+轮", StringComparison.Ordinal)))
            WeeklyNotice.Text += " 99+ 按 99 画。";
        SetOverviewRows(WeeklyDays, bars);
    }

    private void UpdateOverviewActivityNotice()
    {
        var connected = liveConnected ?? backendConnected;
        var activity = overviewActivity;
        var live = liveSnapshot ?? overviewSnapshotLive;
        var foregroundState = PluginState(live?.Plugins, "foreground-perception");
        var noNewRecords = live?.Recording switch
        {
            "paused" => "记录已暂停。",
            "pausing" => "正在暂停记录。",
            _ when foregroundState == "not_installed" => "还没安装记录前台应用的插件。",
            _ when foregroundState == "installed_disabled" => "前台应用记录已关闭。",
            _ => "",
        };
        OverviewActivityLine.Text = activity switch
        {
            { TotalMs: ulong total } => $"今天共记录 {ActivityDuration(total)}",
            { Apps.Length: > 0 } => "查看各应用用时",
            { Apps.Length: 0 } when noNewRecords.Length > 0 => noNewRecords,
            { Apps.Length: 0 } => "今天还没有应用用时。",
            _ => connected ? "暂时读不到今天的应用用时。" : OverviewDisconnected,
        };
        OverviewActivityNotice.Text = activity switch
        {
            { Apps.Length: > 0, MoreApps: true } => "图里是用时最长的一部分应用，全部时段里可以查看其余应用。",
            { Apps.Length: > 0 } => "",
            { Apps.Length: 0, RecentTimeline.Length: > 0 } => "今天还没有应用用时。下方可以查看每段的情况。",
            { Apps.Length: 0 } => $"{noNewRecords}今天还没有应用用时。",
            _ => noNewRecords.Length > 0 && connected
                ? $"{noNewRecords}暂时读不到今天的用时记录。" : OverviewActivityLine.Text,
        };
        OverviewActivityNotice.Visibility = Show(OverviewActivityNotice.Text.Length > 0);
    }

    internal static OverviewBar[] WeeklyBars(string[] days)
    {
        // The bridge sends formatted daily summaries. Keep those labels even if
        // a newer bridge changes their format and the bar can no longer be drawn.
        var counts = days.Select(day =>
        {
            var match = DailyJudgementCount.Match(day);
            return int.TryParse(match.Groups[1].Value, NumberStyles.None, CultureInfo.InvariantCulture, out var count)
                ? (int?)count : null;
        }).ToArray();
        int scale = Math.Max(1, counts.DefaultIfEmpty().Max() ?? 0);
        return days.Select((day, index) => new OverviewBar(day, counts[index] ?? 0, scale,
            counts[index].HasValue)).ToArray();
    }

    private static void SetOverviewRows<T>(ItemsControl control, T[] rows)
    {
        if (control.ItemsSource is not T[] previous || !previous.SequenceEqual(rows))
            control.ItemsSource = rows;
    }

    private void RenderCurrentJudgement()
    {
        var message = PlainJudgement(currentSituation ??
            (backendConnected ? "暂时读不到后台记录。" : OverviewDisconnected));
        if (currentSituation == "还没判断，读数不可用。" &&
            liveSnapshot is { Recording: "running", SensorSwitches: { } switches })
        {
            var sensors = liveDeadline > Environment.TickCount64 ? liveSnapshot.Sensors : null;
            var wifi = switches.Wifi switch
            {
                false => "Wi-Fi 状态读取已关闭。",
                true when sensors is { WifiConnected: null } => "Windows 没有提供 Wi-Fi 连接状态。",
                _ => "",
            };
            var power = switches.Power switch
            {
                false => "电源状态读取已关闭。",
                true when sensors is { PowerOnBattery: null } => "Windows 没有提供供电方式。",
                _ => "",
            };
            if (wifi.Length > 0 || power.Length > 0)
                message = $"{wifi}{power}暂时无法判断。";
        }
        SituationLine.Text = CurrentJudgement.Text = message;
    }

    private static string PlainJudgement(string text) => text switch
    {
        "还没判断，还没收到读数。" => "还没收到使用记录，暂时没有判断。",
        "还没判断，现有读数不足以判断。" => "记录还太少，暂时没有判断。",
        "还没判断，读数不可用。" => "暂时读不到使用记录，还没有判断。",
        "暂不提醒，读数时间没有更新。" => "正在等新的读数，暂时不提醒。",
        "继续观察，刚发现网络断开。" => "继续观察，刚发现 Wi-Fi 未连接。",
        "继续观察，仍处于同一次断网中。" => "继续观察，Wi-Fi 仍未连接。",
        "继续观察，网络正在恢复。" => "继续观察，正在确认 Wi-Fi 已恢复。",
        "需要留意，网络已持续断开。" => "需要留意，Wi-Fi 已持续未连接。",
        _ => text,
    };

    internal static OverviewJudgementRow[] RecentOverviewJudgements(Snapshot? snapshot) =>
        (snapshot?.Judgements ?? []).Select(item => new OverviewJudgementRow(item.AtMs,
            string.IsNullOrWhiteSpace(item.Observed) ? "这次切换没有保存应用详情。" : item.Observed,
            item.Result, item.Id))
        .Concat((snapshot?.Rules ?? []).Select(item => new OverviewJudgementRow(item.AtMs,
            string.IsNullOrWhiteSpace(item.Assessment) ? "这次变化没有保存判断结果。" : PlainJudgement(item.Assessment))))
        .OrderByDescending(item => item.AtMs)
        .Take(OverviewJudgementLimit)
        .ToArray();

    internal static string OverviewJudgementNotice(bool connected, Snapshot? snapshot, int rowCount)
    {
        if (!connected)
            return OverviewDisconnected;

        var appsReadable = snapshot?.Judgements is not null;
        // An older bridge can prove that rules were read by returning at least one.
        var rulesReadable = snapshot is { RulesReadable: true } or { Rules.Length: > 0 };
        var notice = (appsReadable, rulesReadable) switch
        {
            (true, true) when rowCount == 0 => "还没有可查看的判断或变化记录。",
            (true, true) => "",
            (true, false) => "暂时读不到本机规则变化。",
            (false, true) => "暂时读不到应用切换判断。",
            _ => "暂时读不到判断或变化记录。",
        };
        return rowCount == 0 ? notice : $"{notice} 北京时间 · 点一条去判断页查看。".TrimStart();
    }

    private void RenderOverviewJudgements(Snapshot? snapshot)
    {
        var rows = RecentOverviewJudgements(backendConnected ? snapshot : null);
        SetOverviewRows(OverviewJudgements, rows);
        OverviewJudgementsNotice.Text = OverviewJudgementNotice(backendConnected, snapshot, rows.Length);
    }

    private void OverviewJudgementClicked(object sender, RoutedEventArgs args)
    {
        if (sender is not Button { Tag: OverviewJudgementRow row })
            return;

        pendingOverviewJudgement = row with { };
        selectedJudgementDay = null;
        RenderJudgementPage();
        Navigation.SelectedItem = JudgementNavItem;
    }

    private void BringOverviewJudgementIntoView(OverviewJudgementRow row)
    {
        var cards = Decisions.ItemsSource as JudgementCard[] ?? [];
        var date = JudgementDate(row.AtMs);
        var match = cards.FirstOrDefault(card => row.Id is { } id
            ? card.Judgement?.Id == id
            : card.Row.AtMs == row.AtMs && (card.Judgement is not null) == row.IsAppJudgement);
        if (match is null && date is { } day)
            match = cards.FirstOrDefault(card => JudgementDate(card.Row.AtMs) == day);

        if (match is not null)
        {
            Decisions.UpdateLayout();
            if (Decisions.ContainerFromItem(match) is UIElement container)
            {
                container.StartBringIntoView();
                return;
            }
        }

        if (date is { } target && JudgementDays.ItemsSource is JudgementDay[] days &&
            days.Any(day => day.Day == target))
        {
            selectedJudgementDay = target;
            RenderJudgementPage();
            JudgementNotice.StartBringIntoView();
        }
    }
}

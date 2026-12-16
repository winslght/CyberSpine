using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using System.Globalization;

namespace CyberSpine.WinUI;

internal sealed record JudgementDay(DateOnly Day, int Count, int Scale)
{
    public string DateLabel => Day.ToString("M月d日", CultureInfo.InvariantCulture);
    public string Label => $"{DateLabel} · {Count} 轮";
    public double Percent => 100.0 * Count / Scale;
}

public sealed partial class MainWindow
{
    private static readonly TimeSpan BeijingOffset = TimeSpan.FromHours(8);
    private DecisionRow[] decisionRows = [];
    private JudgementCard[] judgementCards = [];
    private Judgement[]? recentJudgements;
    private Rule[] judgementRules = [];
    private JudgementHistoryReply? judgementHistory;
    private DateOnly? selectedJudgementDay;
    private bool readingJudgementHistory;
    private int judgementConnectionRevision;

    private async Task RefreshJudgementHistoryAsync()
    {
        if (JudgementPage.Visibility != Visibility.Visible || !backendConnected ||
            readingJudgementHistory || closing.IsCancellationRequested)
            return;

        readingJudgementHistory = true;
        var revision = judgementConnectionRevision;
        try
        {
            var history = await Task.Run(ResidentClient.ReadJudgementHistory);
            if (closing.IsCancellationRequested || revision != judgementConnectionRevision)
                return;

            judgementHistory = history;
            RenderJudgementPage();
        }
        finally
        {
            readingJudgementHistory = false;
        }
    }

    private static JudgementCard ToJudgementCard(Judgement item) => new(
        new DecisionRow(item.AtMs, "应用切换判断", item.Observed, item.Assessment, item.Suggestion), item);

    private static JudgementCard ToRuleCard(Rule item) => new(
        new DecisionRow(item.AtMs, "本机规则", "", PlainJudgement(item.Assessment), null), null);

    private void RenderJudgements(Judgement[]? judgements, Rule[] rules)
    {
        recentJudgements = judgements;
        judgementRules = rules;
        if (!backendConnected)
        {
            judgementHistory = null;
            judgementConnectionRevision++;
        }

        var rows = (judgements ?? []).Select(ToJudgementCard).Concat(rules.Select(ToRuleCard))
            .OrderByDescending(card => card.Row.AtMs).Select(card => card.Row).ToArray();
        if (!decisionRows.SequenceEqual(rows))
        {
            decisionRows = rows;
            RenderLatestOverviewJudgement(rows.FirstOrDefault());
        }
        UpdateLatestOverviewJudgementNotice(rows.Length, judgements is not null);
        RenderJudgementPage();
    }

    private static DateOnly? JudgementDate(long atMs) =>
        atMs is >= -62135596800000 and <= 253402243199999
            ? DateOnly.FromDateTime(DateTimeOffset.FromUnixTimeMilliseconds(atMs).ToOffset(BeijingOffset).DateTime)
            : null;

    private void RenderJudgementPage()
    {
        var history = judgementHistory;
        var rounds = backendConnected && history is { Status: "available", Limit: > 0 }
            ? history.Rounds : null;
        var connected = backendConnected && history?.Status != "disconnected";
        var today = DateOnly.FromDateTime(DateTimeOffset.UtcNow.ToOffset(BeijingOffset).DateTime);
        var firstDay = today.AddDays(-6);
        if (selectedJudgementDay is { } filter && (filter < firstDay || filter > today))
            selectedJudgementDay = null;

        JudgementDay[] days = [];
        if (rounds is not null)
        {
            var byDay = rounds.ToLookup(round => JudgementDate(round.AtMs));
            var week = Enumerable.Range(0, 7).Select(offset => today.AddDays(-offset)).ToArray();
            var scale = Math.Max(1, week.Max(day => byDay[day].Count()));
            days = week.Select(day => new JudgementDay(day, byDay[day].Count(), scale)).ToArray();
        }
        SetOverviewRows(JudgementDays, days);
        JudgementHistoryNotice.Text = !connected ? "没连上后台，暂时看不到判断记录。"
            : rounds is not null ? $"最多保留最近 {history!.Limit} 轮应用切换判断。次数条只数这些记录。点日期看当天的判断（北京时间）。"
            : history?.Status switch
            {
                "older_bridge" => "当前版本不支持按天查看判断。请更新整套 CyberSpine。",
                null => "正在读取判断记录…",
                _ => "暂时读不到按天的判断记录。稍后可以刷新再看。",
            };

        var cards = connected
            ? (rounds ?? recentJudgements ?? []).Select(ToJudgementCard).Concat(judgementRules.Select(ToRuleCard))
                .OrderByDescending(card => card.Row.AtMs).ToArray()
            : [];
        var expanded = judgementCards.Where(card => card.IsExpanded).ToArray();
        foreach (var card in cards)
            card.IsExpanded = expanded.Any(card.SameJudgement);
        if (!judgementCards.SequenceEqual(cards))
            judgementCards = cards;

        var selected = selectedJudgementDay;
        var visible = selected is null ? judgementCards
            : rounds is null ? []
            : judgementCards.Where(card => card.Judgement is not null && JudgementDate(card.Row.AtMs) == selected).ToArray();
        SetOverviewRows(Decisions, visible);
        ClearJudgementDay.Visibility = Show(selected is not null);
        JudgementNotice.Text = selected is { } day
            ? FormatJudgementDayNotice(day, visible.Length, rounds is not null)
            : judgementCards.Length > 0 ? "最近的判断 · 北京时间"
            : rounds is not null || (connected && recentJudgements is not null) ? "还没有判断记录。" : "";
        JudgementNotice.Visibility = Show(JudgementNotice.Text.Length > 0);
    }

    private static string FormatJudgementDayNotice(DateOnly day, int count, bool readable)
    {
        var date = day.ToString("M月d日", CultureInfo.InvariantCulture);
        return !readable ? $"已选 {date}"
            : count == 0 ? $"{date}在保留的记录里没有应用切换判断。"
            : $"{date} · {count} 轮应用切换判断";
    }

    private void JudgementDayClicked(object sender, RoutedEventArgs args)
    {
        if (sender is Button { Tag: JudgementDay day })
        {
            selectedJudgementDay = day.Day;
            RenderJudgementPage();
            JudgementNotice.StartBringIntoView();
        }
    }

    private void ClearJudgementDayClicked(object sender, RoutedEventArgs args)
    {
        selectedJudgementDay = null;
        RenderJudgementPage();
    }
}

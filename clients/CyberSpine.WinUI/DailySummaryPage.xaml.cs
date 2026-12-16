using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;

namespace CyberSpine.WinUI;

public sealed partial class DailySummaryPage : UserControl
{
    private static readonly TimeSpan BeijingOffset = TimeSpan.FromHours(8);
    private readonly DispatcherQueueTimer dayTimer;
    private DailySummaryResult? result;
    private bool reading;
    private bool active;

    public DailySummaryPage()
    {
        InitializeComponent();
        dayTimer = DispatcherQueue.CreateTimer();
        dayTimer.IsRepeating = false;
        dayTimer.Tick += (_, _) =>
        {
            Render();
            if (active)
                StartDayTimer();
        };
        Unloaded += (_, _) => SetActive(false);
    }

    internal void SetActive(bool value)
    {
        active = value;
        dayTimer.Stop();
        if (!active)
            return;
        StartDayTimer();
        Render();
        if (result is null)
            _ = ReadAsync();
    }

    private void StartDayTimer()
    {
        var now = DateTimeOffset.UtcNow.ToOffset(BeijingOffset);
        dayTimer.Interval = now.Date.AddDays(1) - now.DateTime;
        dayTimer.Start();
    }

    private async void ReloadClicked(object sender, RoutedEventArgs args) => await ReadAsync();

    private async Task ReadAsync()
    {
        if (reading)
            return;

        reading = true;
        Render();
        try
        {
            result = await Task.Run(ResidentClient.ReadDailySummary);
        }
        finally
        {
            reading = false;
            if (active)
                Render();
        }
    }

    private void Render()
    {
        Conclusions.Children.Clear();
        Reload.IsEnabled = !reading;
        if (reading)
        {
            SummaryStatus.Text = "正在读取今天的记录…";
            return;
        }
        if (result?.Summary is not { } summary)
        {
            SummaryStatus.Text = result?.Error ?? string.Empty;
            return;
        }
        var today = DateTimeOffset.UtcNow.ToOffset(BeijingOffset).Date;
        var start = new DateTimeOffset(today, BeijingOffset).ToUnixTimeMilliseconds();
        if (summary.CapturedAtMs < start)
        {
            SummaryStatus.Text = "这份小结已超出保留期。只保留北京时间当天的活动记录，请刷新查看今天。";
            return;
        }
        if (summary.CapturedAtMs >= start + 86_400_000)
        {
            SummaryStatus.Text = "小结日期与今天不一致，请刷新。";
            return;
        }
        if (summary.State == "empty")
        {
            SummaryStatus.Text = "今天还没有时段记录。";
            return;
        }

        SummaryStatus.Text = $"截至 {MainWindow.Time(summary.CapturedAtMs)}（北京时间）。只统计已记录的时段。";
        if (summary.State == "short")
            SummaryStatus.Text += " 已记录的前台用时不足 1 小时。";

        AddEvidence($"前台用时 · {MainWindow.Duration(summary.ActiveMs)}",
            "把有应用在前台且有活动记录的时段加起来。", summary.Active);
        if (summary.State == "ready")
        {
            var focus = summary.Focus.Total == 0 ? "没有连续使用满 25 分钟的时段" :
                $"连续使用至少 25 分钟 · 最长的 {summary.Focus.Total} 段";
            AddEvidence(focus, "按同一个应用连续在前台的时长排序，最多取 3 段。", summary.Focus);
            AddEvidence($"短暂锁屏后继续使用 · {summary.Interruptions.Total} 次",
                "前台使用、不到 15 分钟的锁屏、恢复前台使用，三个时段连续才算一次。",
                summary.Interruptions, isInterruption: true);
        }
        AddEvidence($"锁屏用时 · {MainWindow.Duration(summary.AwayMs)}", "只加总有锁屏记录的时段。", summary.Away);
        if (summary.State == "ready")
            AddConclusion(summary);
    }

    private void AddConclusion(DailySummarySnapshot summary)
    {
        if (summary.Conclusion == "same_app")
        {
            var app = summary.Focus.Groups.FirstOrDefault()?.FirstOrDefault()?.App;
            var title = app is null
                ? "最长的三段连续使用集中在同一个应用"
                : $"最长的三段连续使用都在 {app}";
            AddEvidence(title, "比较今天按时长排在前三的时段。", summary.Focus);
        }
        else if (summary.Conclusion == "longest")
        {
            var longest = new SummaryEvidence(1, summary.Focus.Groups.Take(1).ToArray());
            var title = longest.Groups.FirstOrDefault()?.FirstOrDefault() is { } segment
                ? $"最长的一段 · {SegmentText(segment)}"
                : "最长的一段连续使用";
            AddEvidence(title, "取今天时长排第一且达到 25 分钟的时段。", longest);
        }
    }

    private void AddEvidence(string title, string reason, SummaryEvidence evidence, bool isInterruption = false)
    {
        var details = new StackPanel { Spacing = 6 };
        details.Children.Add(WrappingText(reason));
        var shown = evidence.Groups.Length;
        if (shown < evidence.Total)
        {
            title += $"（显示 {shown}/{evidence.Total} 条依据）";
            if (evidence.Total > 24)
                details.Children.Add(WrappingText("每项最多显示 24 条依据。"));
            if (shown < Math.Min(evidence.Total, 24))
                details.Children.Add(WrappingText("这次能显示的内容有限，部分依据省略。"));
        }
        if (evidence.Total == 0)
            details.Children.Add(WrappingText("没有符合这项统计的时段。"));
        foreach (var group in evidence.Groups)
        {
            var lines = string.Join("\n", group.Select(SegmentText));
            details.Children.Add(WrappingText(isInterruption ? $"一次短暂锁屏及前后记录\n{lines}" : lines));
        }

        var row = new Expander
        {
            Header = WrappingText(title),
            Content = details,
            HorizontalAlignment = HorizontalAlignment.Stretch,
            HorizontalContentAlignment = HorizontalAlignment.Stretch,
        };
        AutomationProperties.SetName(row, title);
        Conclusions.Children.Add(row);
    }

    private static TextBlock WrappingText(string text) => new()
    {
        Text = text,
        TextWrapping = TextWrapping.Wrap,
    };

    private static string SegmentText(Segment segment)
    {
        var end = (long)Int128.Min(long.MaxValue, (Int128)segment.StartMs + segment.DurationMs);
        return $"{segment.App ?? "锁屏"} · {MainWindow.Time(segment.StartMs)}–{MainWindow.Time(end)} · {MainWindow.Duration(segment.DurationMs)}";
    }
}

using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Automation.Peers;
using Microsoft.UI.Xaml.Controls;

namespace CyberSpine.WinUI;

public sealed partial class DailySummaryPage : UserControl
{
    private const int RecordsPerPage = 24;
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
        if (result?.Reply is not { Summary: { } summary } reply)
        {
            SummaryStatus.Text = result?.Error ?? string.Empty;
            return;
        }
        var today = DateTimeOffset.UtcNow.ToOffset(BeijingOffset).Date;
        var start = new DateTimeOffset(today, BeijingOffset).ToUnixTimeMilliseconds();
        if (summary.CapturedAtMs < start)
        {
            SummaryStatus.Text = "这份小结已超出保留期。请刷新查看今天。";
            return;
        }
        if (summary.CapturedAtMs >= start + 86_400_000)
        {
            SummaryStatus.Text = "小结日期与今天不一致，请刷新。";
            return;
        }
        if (reply.Kind == "empty")
        {
            SummaryStatus.Text = "今天还没有时段记录。";
            return;
        }

        SummaryStatus.Text = $"截至 {MainWindow.Time(summary.CapturedAtMs)}（北京时间）。只统计已记录的时段。";
        var shortDay = reply.Kind == "short";
        if (shortDay)
            SummaryStatus.Text += " 已记录的前台用时不足 1 小时。";

        var recent = summary.Segments.Reverse().ToArray();
        AddEvidence($"前台用时 · {MainWindow.Duration(summary.ActiveMs)}",
            "把有应用在前台且有活动记录的时段加起来。",
            recent.Where(segment => segment.App is not null).Select(segment => new EvidenceRecord(segment)).ToArray());
        var focusRecords = summary.Focus.Select(index => new EvidenceRecord(summary.Segments[index])).ToArray();
        if (!shortDay)
        {
            var focus = focusRecords.Length == 0 ? "没有连续使用满 25 分钟的时段" :
                $"连续使用至少 25 分钟 · 最长的 {focusRecords.Length} 段";
            AddEvidence(focus, "按同一个应用连续在前台的时长排序，最多取 3 段。", focusRecords);
            var interruptionRecords = summary.Interruptions.Reverse().SelectMany((range, index) =>
                Enumerable.Range(range[0], range[1] - range[0] + 1)
                    .Select(segment => new EvidenceRecord(summary.Segments[segment], index + 1))).ToArray();
            AddEvidence($"短暂锁屏后继续使用 · {summary.Interruptions.Length} 次",
                "前台使用、不到 15 分钟的锁屏、恢复前台使用，三个时段连续才算一次。",
                interruptionRecords);
        }
        AddEvidence($"锁屏用时 · {MainWindow.Duration(summary.AwayMs)}", "只加总有锁屏记录的时段。",
            recent.Where(segment => segment.App is null).Select(segment => new EvidenceRecord(segment)).ToArray());
        AddConclusion(reply.Kind, focusRecords);
    }

    private void AddConclusion(string? kind, EvidenceRecord[] focus)
    {
        if (kind == "same_app")
        {
            var app = focus[0].Segment.App;
            var title = app is null
                ? "最长的三段连续使用集中在同一个应用"
                : $"最长的三段连续使用都在 {app}";
            AddEvidence(title, "比较今天按时长排在前三的时段。", focus);
        }
        else if (kind == "longest")
        {
            AddEvidence($"最长的一段 · {SegmentText(focus[0].Segment)}",
                "取今天时长排第一且达到 25 分钟的时段。", [focus[0]]);
        }
    }

    private readonly record struct EvidenceRecord(Segment Segment, int Interruption = 0);

    private void AddEvidence(string title, string reason, EvidenceRecord[] records)
    {
        var details = new StackPanel { Spacing = 6 };
        details.Children.Add(WrappingText(reason));
        if (records.Length == 0)
            details.Children.Add(WrappingText("没有符合这项统计的时段。"));
        else if (records.Length <= RecordsPerPage)
            RenderRecords(details, records, 0, records.Length);
        else
            AddRecordPages(details, records);

        if (records.Length > RecordsPerPage)
            title += $"（共 {records.Length} 条时段记录，展开可翻页）";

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

    private static void AddRecordPages(StackPanel details, EvidenceRecord[] records)
    {
        var offset = 0;
        var position = WrappingText(string.Empty);
        AutomationProperties.SetLiveSetting(position, AutomationLiveSetting.Polite);
        var page = new StackPanel { Spacing = 6 };
        var previous = new Button { Content = "上一页" };
        var next = new Button { Content = "下一页" };
        var navigation = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
        navigation.Children.Add(previous);
        navigation.Children.Add(next);
        details.Children.Add(position);
        details.Children.Add(navigation);
        details.Children.Add(page);

        void ShowPage()
        {
            var end = Math.Min(offset + RecordsPerPage, records.Length);
            position.Text = $"当前显示第 {offset + 1}–{end} 条，共 {records.Length} 条。可翻页查看全部。";
            page.Children.Clear();
            RenderRecords(page, records, offset, end);
            previous.IsEnabled = offset > 0;
            next.IsEnabled = end < records.Length;
        }

        previous.Click += (_, _) => { offset -= RecordsPerPage; ShowPage(); };
        next.Click += (_, _) => { offset += RecordsPerPage; ShowPage(); };
        ShowPage();
    }

    private static void RenderRecords(StackPanel panel, EvidenceRecord[] records, int start, int end)
    {
        var lastInterruption = 0;
        for (var index = start; index < end; index++)
        {
            var record = records[index];
            if (record.Interruption != 0 && record.Interruption != lastInterruption)
            {
                var continued = index > 0 && records[index - 1].Interruption == record.Interruption ? "（续）" : "";
                panel.Children.Add(WrappingText($"第 {record.Interruption} 次短暂锁屏及前后记录{continued}"));
            }
            panel.Children.Add(WrappingText(SegmentText(record.Segment)));
            lastInterruption = record.Interruption;
        }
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

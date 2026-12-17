using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Shapes;
using Windows.UI;

namespace CyberSpine.WinUI;

internal sealed record ActivityChartRow(ActivityUsage Usage, double Percent, Brush? Swatch)
{
    public string Label => $"{Usage.Name} · {MainWindow.ActivityDuration(Usage.DurationMs)} · {PercentText}";
    public string ActionName => $"{Label}，点开核对";
    public Visibility SwatchVisibility => Swatch is null ? Visibility.Collapsed : Visibility.Visible;

    private string PercentText => Percent switch
    {
        < 0.01 => "< 0.01%",
        > 99.99 and < 100 => "> 99.99%",
        _ => $"{Percent:0.##}%",
    };
}

public sealed partial class MainWindow
{
    private readonly Brush[] activityColors =
    [
        new SolidColorBrush(Color.FromArgb(255, 30, 122, 208)),
        new SolidColorBrush(Color.FromArgb(255, 24, 142, 103)),
        new SolidColorBrush(Color.FromArgb(255, 151, 88, 190)),
        new SolidColorBrush(Color.FromArgb(255, 197, 109, 27)),
        new SolidColorBrush(Color.FromArgb(255, 206, 75, 126)),
        new SolidColorBrush(Color.FromArgb(255, 0, 148, 164)), // Other apps
        new SolidColorBrush(Color.FromArgb(255, 92, 104, 130)), // Locked
        new SolidColorBrush(Color.FromArgb(255, 112, 116, 92)), // Recording off / inactive
        new SolidColorBrush(Color.FromArgb(255, 153, 86, 52)), // Not saved
        new SolidColorBrush(Color.FromArgb(255, 177, 72, 79)), // Read / write problems
        new SolidColorBrush(Color.FromArgb(255, 119, 119, 119)), // Unknown
    ];

    private ActivityChartRow[] ChartRows(ActivityReport report, IEnumerable<ActivityUsage> rows) =>
        rows.Select(row => new ActivityChartRow(row, report.Percent(row.DurationMs),
            row.Color is int color ? activityColors[color] : null)).ToArray();

    private void RenderActivityChart(ActivityReport report)
    {
        var window = report.Window;
        ActivityRangeLabel.Text = $"{ActivityTime(window.StartMs)} – " +
            $"{ActivityTime(window.EndMs, BeijingDay(window.EndMs) != BeijingDay(window.StartMs))} · 查看全部时段";
        ActivityTotals.ItemsSource = ChartRows(report, report.MainRows);
        ActivityNoApps.Visibility = Show(!report.HasApps);
        ActivityCoverageNotice.Visibility = Visibility.Collapsed;
        HistoryCharts.Visibility = Visibility.Visible;
        DrawActivityTimeline();
    }

    private void ActivityTimelineSizeChanged(object sender, SizeChangedEventArgs args)
    {
        if (args.PreviousSize.Width != args.NewSize.Width)
            DrawActivityTimeline();
    }

    private void DrawActivityTimeline()
    {
        ActivityTimeline.Children.Clear();
        var width = ActivityTimeline.ActualWidth;
        if (activityReport is not { } report || width < 1)
            return;

        var markedColumns = new HashSet<int>();
        foreach (var segment in report.Segments)
        {
            var start = width * report.Window.Position(segment.StartMs);
            var length = width * report.Window.Position(segment.EndMs) - start;
            if (length < 1)
            {
                // A short record gets a one-unit tick at its actual start.
                // Several records may share a column. The list keeps every record.
                start = Math.Min(start, width - 1);
                if (!markedColumns.Add((int)start))
                    continue;
                length = 1;
            }

            var block = new Rectangle
            {
                Width = length,
                Height = ActivityTimeline.Height,
                Fill = activityColors[report.ColorOf(segment)],
                Tag = segment,
                UseLayoutRounding = false,
            };
            var row = ToActivityPeriod(segment);
            ToolTipService.SetToolTip(block, $"{row.Name} · {row.Range} · {row.Duration}");
            Canvas.SetLeft(block, start);
            ActivityTimeline.Children.Add(block);
        }
    }

    private void ActivityTimelineTapped(object sender, TappedRoutedEventArgs args)
    {
        if (activityReport is not { } report || ActivityTimeline.ActualWidth <= 0)
            return;

        var fraction = args.GetPosition(ActivityTimeline).X / ActivityTimeline.ActualWidth;
        var atMs = args.OriginalSource is Rectangle { Tag: HistorySegment segment }
            ? segment.StartMs
            : report.Window.StartMs + (long)(fraction * report.Window.DurationMs);
        ActivityCoverageNotice.Visibility = Show(!ShowActivityAt(atMs));
    }

    private void ActivityRangeClicked(object sender, RoutedEventArgs args)
    {
        ShowActivityDetails(AllActivity, "全部时段");
        BringActivityPeriodsIntoView();
    }

    private void ActivityChartRowClicked(object sender, RoutedEventArgs args)
    {
        if (sender is not Button { Tag: ActivityChartRow row })
            return;

        ShowActivityDetails(row.Usage.Filter, row.Label);
        BringActivityPeriodsIntoView();
    }
}

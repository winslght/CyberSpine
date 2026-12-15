using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace CyberSpine.WinUI;

public sealed partial class MainWindow : Window
{
    private static readonly RuntimeLogFilter[] LogFilters =
    [
        RuntimeLogFilter.All,
        RuntimeLogFilter.Error,
        RuntimeLogFilter.Judgement,
        RuntimeLogFilter.Seen,
    ];

    private bool logReading;

    private async void LogRefreshClicked(object sender, RoutedEventArgs args) => await RefreshLogAsync();

    private async void LogFilterChanged(object sender, SelectionChangedEventArgs args)
    {
        if (LogPage?.Visibility == Visibility.Visible)
            await RefreshLogAsync();
    }

    private async Task RefreshLogAsync()
    {
        if (logReading || closing.IsCancellationRequested || LogFilter.SelectedIndex < 0)
            return;

        var filter = LogFilters[LogFilter.SelectedIndex];
        logReading = true;
        LogFilter.IsEnabled = LogRefreshButton.IsEnabled = false;
        LogStatus.Text = "正在读取日志…";
        LogLines.ItemsSource = null;
        try
        {
            var result = await Task.Run(() => ResidentClient.ReadLog(filter));
            if (closing.IsCancellationRequested)
                return;

            LogLines.ItemsSource = result?.Lines;
            LogStatus.Text = result switch
            {
                null => "读不到日志，请刷新重试。",
                { Limited: true } => result.EmptyMessage is { } empty
                    ? $"只读取了最近一段日志。{empty}"
                    : "只读取了最近一段日志。",
                _ => result.EmptyMessage ?? "",
            };
        }
        finally
        {
            logReading = false;
            if (!closing.IsCancellationRequested)
                LogFilter.IsEnabled = LogRefreshButton.IsEnabled = true;
        }
    }

    private async Task RefreshAboutAsync()
    {
        var version = typeof(MainWindow).Assembly.GetName().Version?.ToString() ?? "无法确认";
        ClientVersion.Text = $"客户端版本：{version}";
        LogReaderVersion.Text = "正在读取日志组件版本…";
        var readerVersion = await Task.Run(ResidentClient.ReadLogReaderVersion);
        if (!closing.IsCancellationRequested)
            LogReaderVersion.Text = $"日志组件版本：{readerVersion ?? "无法确认"}";
    }
}

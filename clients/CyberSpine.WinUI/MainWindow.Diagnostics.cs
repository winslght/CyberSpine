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
        RuntimeLogFilter.Execution,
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

    private void OpenLogDirectoryClicked(object sender, RoutedEventArgs args)
    {
        // The Windows shell can use COM extensions that require the UI thread's STA.
        var error = ResidentClient.OpenLogDirectory();
        LogDirectoryStatus.Text = AboutLogDirectoryStatus.Text = error ?? "";
        LogDirectoryStatus.Visibility = AboutLogDirectoryStatus.Visibility =
            error is null ? Visibility.Collapsed : Visibility.Visible;
    }

    private async void AboutRefreshClicked(object sender, RoutedEventArgs args) => await RefreshAboutAsync();

    private async Task RefreshAboutAsync()
    {
        if (closing.IsCancellationRequested || !AboutRefreshButton.IsEnabled)
            return;

        var version = typeof(MainWindow).Assembly.GetName().Version?.ToString();
        ClientVersion.Text = $"客户端版本：{version ?? "无法确认"}";
        AboutRefreshButton.IsEnabled = false;
        ResidentVersion.Text = "正在读取后台版本…";
        try
        {
            var reply = await Task.Run(ResidentClient.ReadAbout);
            if (!closing.IsCancellationRequested)
                ResidentVersion.Text = DescribeResidentVersion(version, reply);
        }
        finally
        {
            if (!closing.IsCancellationRequested)
                AboutRefreshButton.IsEnabled = true;
        }
    }

    private static string DescribeResidentVersion(string? clientVersion, AboutReply reply)
    {
        if (reply.Connected != true)
            return "后台未连接";
        if (string.IsNullOrWhiteSpace(reply.ResidentVersion))
            return "已连接，后台版本未知";

        var version = FormatResidentVersion(reply.ResidentVersion);
        var mismatch = clientVersion is not null && clientVersion != version ? "（与客户端版本不同）" : "";
        return $"后台版本：{version}{mismatch}";
    }

    private static string FormatResidentVersion(string cargoVersion)
    {
        // Cargo uses three SemVer numbers. A numeric build suffix is the fourth product component.
        var parts = cargoVersion.Split('+', 2);
        var numericVersion = parts.Length == 1 ? $"{parts[0]}.0" : $"{parts[0]}.{parts[1]}";
        return Version.TryParse(numericVersion, out var version) && version.Revision >= 0
            ? version.ToString()
            : cargoVersion;
    }
}

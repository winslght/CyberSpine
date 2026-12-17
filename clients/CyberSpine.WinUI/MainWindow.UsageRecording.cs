using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace CyberSpine.WinUI;

public sealed partial class MainWindow
{
    private const string UsageDisclosure =
        "开启后，电脑会在本机保存前台应用名称和使用时段（起止时间、用时）。" +
        "窗口标题默认关闭。单独开启后，前台窗口标题也会保存在本机，标题里可能包含文件名或网页名称。";

    private UsageRecording? usageRecording;
    private bool usageReadInFlight;
    private bool usageChangeInFlight;
    private bool usageDialogOpen;
    private bool historyTodayEmpty;
    private long usageRevision;

    private async Task RefreshUsageRecordingAsync()
    {
        if (usageReadInFlight || usageChangeInFlight || closing.IsCancellationRequested)
            return;

        usageReadInFlight = true;
        var revision = usageRevision;
        try
        {
            var result = await Task.Run(ResidentClient.ReadUsageRecording);
            if (!closing.IsCancellationRequested && revision == usageRevision)
            {
                usageRecording = result.State;
                RenderUsageRecording();
            }
        }
        finally
        {
            usageReadInFlight = false;
        }
    }

    private void RenderUsageRecording()
    {
        var line = usageRecording switch
        {
            { Recording: true } => "使用记录 · 正在记录",
            { Enabled: true } => "使用记录 · 暂停或暂不可用",
            { Enabled: false } => "使用记录 · 未开启",
            _ => "使用记录 · 暂时读不到状态",
        };
        if (UsageRecordingLine.Text != line)
            UsageRecordingLine.Text = line;

        UsageRecordingInvitation.Visibility = Show(usageRecording is { ShowInvitation: true });
        UsageRecordingDisclosure.Text = UsageDisclosure;
        UsageRecordingEntry.Visibility = Show(usageRecording is not null && usageRecording.ShowInvitation == false);
        UsageRecordingEntry.Content = usageRecording is { Enabled: true } ? "管理记录" : "开启使用记录";
        var canEnable = usageRecording is { Enabled: false };
        OverviewUsageRecordingEntry.Visibility = Show(canEnable && overviewActivity?.Apps is not { Length: > 0 });
        HistoryUsageRecordingEntry.Visibility = Show(canEnable && historyTodayEmpty);
        AcceptUsageRecording.IsEnabled = DismissUsageRecording.IsEnabled =
            UsageRecordingEntry.IsEnabled = OverviewUsageRecordingEntry.IsEnabled =
                HistoryUsageRecordingEntry.IsEnabled = !usageChangeInFlight;
    }

    private async void AcceptUsageRecordingClicked(object sender, RoutedEventArgs args) =>
        await ApplyUsageRecordingAsync((FrameworkElement)sender, "enable");

    private async void DismissUsageRecordingClicked(object sender, RoutedEventArgs args) =>
        await ApplyUsageRecordingAsync((FrameworkElement)sender, "dismiss_invitation");

    private async void ManageUsageRecordingClicked(object sender, RoutedEventArgs args)
    {
        if (usageRecording is not { } state || usageChangeInFlight || usageDialogOpen ||
            sender is not FrameworkElement anchor)
            return;

        usageDialogOpen = true;
        try
        {
            var dialog = new ContentDialog
            {
                XamlRoot = anchor.XamlRoot,
                Title = state.Enabled ? "管理使用记录" : "开启使用记录",
                Content = new TextBlock
                {
                    Text = state.Enabled
                        ? UsageDisclosure + (state.WindowTitles
                            ? "\n\n窗口标题已开启。关闭使用记录会同时关闭标题记录。"
                            : "\n\n窗口标题当前关闭。")
                        : UsageDisclosure,
                    TextWrapping = TextWrapping.Wrap,
                },
                PrimaryButtonText = state.Enabled ? "关闭使用记录" : "开启使用记录",
                SecondaryButtonText = state.Enabled
                    ? state.WindowTitles ? "关闭窗口标题" : "开启窗口标题"
                    : "",
                CloseButtonText = "返回",
            };
            switch (await dialog.ShowAsync())
            {
                case ContentDialogResult.Primary:
                    await ApplyUsageRecordingAsync(anchor, state.Enabled ? "disable" : "enable");
                    break;
                case ContentDialogResult.Secondary:
                    await ApplyUsageRecordingAsync(anchor, state.WindowTitles ? "disable" : "enable", titles: true);
                    break;
            }
        }
        finally
        {
            usageDialogOpen = false;
        }
    }

    private async Task ApplyUsageRecordingAsync(FrameworkElement anchor, string operation, bool titles = false)
    {
        if (usageChangeInFlight || closing.IsCancellationRequested)
            return;

        usageChangeInFlight = true;
        usageRevision++;
        RenderUsageRecording();
        try
        {
            var result = await Task.Run(() => ResidentClient.ChangeUsageRecording(operation, titles));
            if (closing.IsCancellationRequested)
                return;

            usageRecording = result.State ?? usageRecording;
            RenderUsageRecording();
            if (result.Error is { } error)
            {
                await new ContentDialog
                {
                    XamlRoot = anchor.XamlRoot,
                    Title = "使用记录设置",
                    Content = error,
                    CloseButtonText = "关闭",
                }.ShowAsync();
            }
        }
        finally
        {
            usageChangeInFlight = false;
            if (!closing.IsCancellationRequested)
                RenderUsageRecording();
        }
    }
}

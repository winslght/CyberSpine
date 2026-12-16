using Microsoft.UI.Xaml;

namespace CyberSpine.WinUI;

public sealed partial class SettingsPage
{
    private SettingsResult<TrayWindowReply>? trayWindow;
    private bool renderingTray;
    private string? traySaveNotice;

    private void RenderTrayWindow(SettingsResult<TrayWindowReply>? result)
    {
        trayWindow = result;
        var reply = result?.Data;
        var canChange = reply is { Configurable: true, Open: not null };
        renderingTray = true;
        TrayOpenToggle.Visibility = canChange ? Visibility.Visible : Visibility.Collapsed;
        TrayOpenToggle.IsEnabled = canChange && !writing;
        TrayOpenToggle.IsOn = reply?.Open == true;
        renderingTray = false;

        SetText(TrayWindowStatus, reply?.Reading switch
        {
            TrayWindowReading.DefaultWinUi or TrayWindowReading.ExplicitWinUi
                or TrayWindowReading.InvalidSettingWinUi => "可以从托盘菜单或双击托盘图标打开窗口。",
            TrayWindowReading.WinUiUnavailable or TrayWindowReading.ExplicitWinUiMissing
                => "窗口程序缺失或无法读取。请把 CyberSpine 的压缩包完整解压后再打开。",
            TrayWindowReading.WinUiFailed
                => "上次打开失败或窗口意外关闭。请从托盘重试，查看具体提示。",
            TrayWindowReading.OpeningDisabled
                => "已关闭从托盘打开窗口。可以在这里重新开启。",
            TrayWindowReading.SettingsUnreadable
                => "托盘读不到设置。请重启 CyberSpine 后再试。",
            TrayWindowReading.DefaultGpui or TrayWindowReading.InvalidSettingGpui
                or TrayWindowReading.DefaultGpuiMissing or TrayWindowReading.InvalidSettingGpuiMissing
                or TrayWindowReading.ExplicitGpui or TrayWindowReading.ExplicitGpuiMissing
                or TrayWindowReading.ExplicitGpuiFailed or TrayWindowReading.WinUiMissingUseGpui
                or TrayWindowReading.WinUiFailedUseGpui
                => "托盘还在运行旧版本。请退出托盘，再从当前文件夹打开 CyberSpine。",
            _ => "暂时读不到托盘状态。",
        });
        SetNotice(TraySettingsNotice, reply switch
        {
            null => result?.Error,
            { Configurable: false } => "托盘未运行或版本较旧，暂时无法在这里修改。",
            { Open: null } => "读不到已保存的设置，请稍后再试。",
            _ => null,
        });
        SetNotice(TraySaveNotice, traySaveNotice);
    }

    private async void TrayOpenToggled(object sender, RoutedEventArgs args)
    {
        if (renderingTray || trayWindow?.Data?.Open == TrayOpenToggle.IsOn)
            return;

        await SaveTrayWindowAsync(TrayOpenToggle.IsOn
            ? TrayWindowOperation.EnableOpening : TrayWindowOperation.DisableOpening);
    }

    private async Task SaveTrayWindowAsync(TrayWindowOperation operation)
    {
        if (!active || writing || trayWindow?.Data?.Configurable != true)
        {
            if (active)
                RenderTrayWindow(trayWindow);
            return;
        }

        writing = true;
        TrayOpenToggle.IsEnabled = false;
        SetNotice(TraySaveNotice, "正在保存…");
        if (reading is { } pending)
        {
            await pending;
            reading = null;
        }

        var result = await Task.Run(() => ResidentClient.TrayWindow(operation));
        traySaveNotice = result.Data?.Notice ?? result.Error ?? (result.Data switch
        {
            { Open: null } or null => "已保存，暂时读不到保存后的设置。",
            _ when operation == TrayWindowOperation.DisableOpening => "已保存。托盘菜单和双击都不会打开窗口。",
            _ => "已保存。已允许从托盘打开窗口。",
        });
        writing = false;
        if (active)
            RenderTrayWindow(result);
    }
}

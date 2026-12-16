using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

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
        var canChange = reply is { Configurable: true, Open: not null, Choice: >= 0 and <= 2 };
        renderingTray = true;
        TrayOpenToggle.Visibility = TrayWindowChoice.Visibility =
            canChange ? Visibility.Visible : Visibility.Collapsed;
        TrayOpenToggle.IsEnabled = TrayWindowChoice.IsEnabled = canChange && !writing;
        TrayOpenToggle.IsOn = reply?.Open == true;
        TrayOldWindowChoice.IsEnabled = reply?.GpuiAvailable == true;
        TrayWindowChoice.SelectedIndex = reply?.Choice ?? -1;
        renderingTray = false;

        SetText(TrayWindowStatus, reply?.Reading switch
        {
            TrayWindowReading.DefaultGpui or TrayWindowReading.InvalidSettingGpui
                => "托盘沿用旧版界面（GPUI）。",
            TrayWindowReading.DefaultGpuiMissing or TrayWindowReading.InvalidSettingGpuiMissing
                => "托盘沿用旧版界面（GPUI），但找不到程序或无法访问。",
            TrayWindowReading.ExplicitWinUiMissing => "找不到新版界面（WinUI）或无法访问。",
            TrayWindowReading.DefaultWinUi => "托盘默认打开新版界面（WinUI）。",
            TrayWindowReading.ExplicitWinUi => "托盘按选择打开新版界面（WinUI）。",
            TrayWindowReading.InvalidSettingWinUi
                => "原设置无法识别，托盘会打开新版界面（WinUI）。",
            TrayWindowReading.ExplicitGpui => "托盘按选择打开旧版界面（GPUI）。",
            TrayWindowReading.ExplicitGpuiMissing
                => "托盘选了旧版界面（GPUI），但找不到程序或无法访问。",
            TrayWindowReading.ExplicitGpuiFailed => "上次打开旧版界面（GPUI）失败，可以从托盘重试。",
            TrayWindowReading.WinUiMissingUseGpui
                => "找不到新版界面或无法访问，托盘会打开旧版界面（GPUI）。",
            TrayWindowReading.WinUiFailedUseGpui
                => "上次新版界面启动失败或异常退出，托盘改用旧版（GPUI）。下次会再试新版。",
            TrayWindowReading.WinUiMissingNoGpui
                => "找不到新版界面或无法访问，旧版也打不开。",
            TrayWindowReading.WinUiFailedNoGpui
                => "上次新版界面启动失败或异常退出，旧版也打不开。下次会再试新版。",
            TrayWindowReading.OpeningDisabled
                => "已关闭从托盘打开窗口。要重新开启，请直接打开 CyberSpine，进入设置。",
            TrayWindowReading.SettingsUnreadable => "托盘读不到设置，暂时无法打开窗口。",
            _ => "暂时读不到托盘状态。",
        });
        SetNotice(TrayChoiceNotice, reply switch
        {
            null => result?.Error,
            { Configurable: false } => "托盘未运行或版本较旧，暂时无法在这里修改。",
            { Open: null } or { Choice: null } => "读不到已保存的设置，请稍后再试。",
            { GpuiAvailable: false } => "找不到旧版界面或无法访问，暂时不能选旧版。",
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

    private async void TrayChoiceChanged(object sender, SelectionChangedEventArgs args)
    {
        if (renderingTray || trayWindow?.Data?.Choice == TrayWindowChoice.SelectedIndex)
            return;

        var operation = TrayWindowChoice.SelectedIndex switch
        {
            0 => TrayWindowOperation.UseOriginalSetting,
            1 => TrayWindowOperation.PreferWinUi,
            2 => TrayWindowOperation.UseGpui,
            _ => TrayWindowOperation.Read,
        };
        if (operation != TrayWindowOperation.Read)
            await SaveTrayWindowAsync(operation);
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
        TrayOpenToggle.IsEnabled = TrayWindowChoice.IsEnabled = false;
        SetNotice(TraySaveNotice, "正在保存…");
        if (reading is { } pending)
        {
            await pending;
            reading = null;
        }

        var result = await Task.Run(() => ResidentClient.TrayWindow(operation));
        traySaveNotice = result.Data?.Notice ?? result.Error ?? (result.Data switch
        {
            { Open: null } or { Choice: null } or null => "已保存，暂时读不到保存后的设置。",
            _ when operation == TrayWindowOperation.DisableOpening => "已保存。托盘菜单和双击都不会打开窗口。",
            _ when operation == TrayWindowOperation.EnableOpening => "已保存。可以从托盘打开窗口。",
            _ => "已保存。关掉当前窗口后，下次从托盘打开时会采用新设置。",
        });
        writing = false;
        if (active)
            RenderTrayWindow(result);
    }
}

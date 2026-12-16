using Microsoft.UI.Xaml;

namespace CyberSpine.WinUI;

public sealed partial class SettingsPage
{
    private bool deepSeekKeyBusy;
    private string? deepSeekKeyState;
    internal event Func<Task>? DeepSeekKeyChanged;

    internal void RenderDeepSeekKeyStatus(string? state)
    {
        deepSeekKeyState = state;
        SetText(DeepSeekKeyStatus, state switch
        {
            "stored" => "已录入",
            "environment" => "来自环境变量。录入后优先使用保存的密钥。",
            "missing" => "未录入",
            "invalid_stored" => "已录入的密钥格式有误，请重新填写或清除。",
            "invalid_environment" => "环境变量里的密钥格式有误，可以在此录入新密钥。",
            "unavailable" => "暂时无法读取 DeepSeek 密钥配置。",
            _ => "暂时无法确认后台使用的密钥。",
        });
        UpdateDeepSeekKeyControls();
    }

    private void UpdateDeepSeekKeyControls()
    {
        var canEdit = active && !deepSeekKeyBusy;
        DeepSeekKeyInput.IsEnabled = canEdit;
        SaveDeepSeekKeyButton.IsEnabled = canEdit;
        ClearDeepSeekKeyButton.IsEnabled = canEdit && deepSeekKeyState is "stored" or "invalid_stored";
    }

    private async void SaveDeepSeekKeyClicked(object sender, RoutedEventArgs args) =>
        await ChangeDeepSeekKeyAsync(clear: false);

    private async void ClearDeepSeekKeyClicked(object sender, RoutedEventArgs args) =>
        await ChangeDeepSeekKeyAsync(clear: true);

    private async Task ChangeDeepSeekKeyAsync(bool clear)
    {
        if (!active || deepSeekKeyBusy)
            return;

        var password = clear ? null : DeepSeekKeyInput.Password;
        deepSeekKeyBusy = true;
        DeepSeekKeyInput.Password = "";
        UpdateDeepSeekKeyControls();
        SetNotice(DeepSeekKeyNotice, clear ? "正在清除…" : "正在保存…");
        try
        {
            var error = await Task.Run(() => ResidentClient.UpdateDeepSeekKey(password));
            password = null;
            if (error is null && DeepSeekKeyChanged is { } refresh)
                await refresh();
            if (active)
                SetNotice(DeepSeekKeyNotice, error ?? (clear ? "已清除保存的密钥。" : "密钥已保存。"));
        }
        finally
        {
            deepSeekKeyBusy = false;
            UpdateDeepSeekKeyControls();
        }
    }
}

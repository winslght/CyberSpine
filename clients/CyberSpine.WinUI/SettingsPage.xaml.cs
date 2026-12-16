using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;

namespace CyberSpine.WinUI;

public sealed partial class SettingsPage : UserControl
{
    private readonly DispatcherQueueTimer timer;
    private bool active;
    private string? startupError;
    private bool writing;
    private bool workspaceBusy;
    private Task<SettingsSnapshot>? reading;
    private RecordingCommand? recordingAction;
    private StartupOperation? startupAction;
    private string? recordingFailure;
    private string? startupFailure;
    private SuggestionStatus? suggestionStatus;
    private string? suggestionFailure;
    private bool renderingSuggestions;

    public SettingsPage()
    {
        InitializeComponent();
        timer = DispatcherQueue.CreateTimer();
        timer.Interval = TimeSpan.FromSeconds(5);
        timer.Tick += async (_, _) => await RefreshAsync();
        Unloaded += async (_, _) => await SetActiveAsync(false);
    }

    internal async Task SetActiveAsync(bool value)
    {
        if (active == value)
            return;

        active = value;
        if (!active)
        {
            timer.Stop();
            DeepSeekKeyInput.Password = "";
            SetNotice(DeepSeekKeyNotice, null);
            UpdateDeepSeekKeyControls();
            return;
        }

        UpdateDeepSeekKeyControls();
        recordingFailure = startupFailure = suggestionFailure = null;
        SettingsConnection.IsOpen = true;
        SettingsConnection.Title = "正在连接后台";
        SettingsConnection.Message = "";
        SettingsConnection.Severity = InfoBarSeverity.Informational;
        RenderRecording(null);
        RenderAutostart(null);
        RenderSuggestions(null);
        SetNotice(SuggestionsNotice, "正在读取");
        SetText(RecordingStatus, "正在读取");
        SetText(SensorStatus, "正在读取采集设置");
        SetText(AutostartStatus, "正在读取");
        SetText(TrayWindowStatus, "正在读取");
        timer.Start();
        await Task.WhenAll(RefreshAsync(), RefreshWorkspacesAsync());
    }

    internal void SetStartupError(string? error)
    {
        startupError = error;
        if (active && error is not null && SettingsConnection.IsOpen)
        {
            SettingsConnection.Title = "后台未连接";
            SettingsConnection.Message = error;
            SettingsConnection.Severity = InfoBarSeverity.Warning;
        }
    }

    private async Task RefreshAsync()
    {
        if (!active || reading is not null || writing)
            return;

        var pending = Task.Run(() => ReadSettings(null, StartupOperation.Read));
        reading = pending;
        var snapshot = await pending;
        if (reading != pending)
            return;

        reading = null;
        if (active && !writing)
            Render(snapshot);
    }

    private async Task RefreshWorkspacesAsync()
    {
        if (workspaceBusy)
            return;

        workspaceBusy = true;
        WorkspaceSaveButton.IsEnabled = false;
        SetText(WorkspaceStatus, "正在读取登记…");
        var result = await Task.Run(ResidentClient.ReadWorkspaceRegistrations);
        workspaceBusy = false;
        RenderWorkspaces(result);
    }

    private async void WorkspaceSaveClicked(object sender, RoutedEventArgs args)
    {
        if (!active || workspaceBusy)
            return;

        workspaceBusy = true;
        WorkspaceSaveButton.IsEnabled = false;
        SetText(WorkspaceStatus, "正在确认文件夹并保存…");
        var entry = new WorkspaceRegistration(WorkspaceApp.Text.Trim(), WorkspacePath.Text);
        var error = await Task.Run(() => ResidentClient.SaveWorkspaceRegistration(entry));
        if (error is null)
        {
            var result = await Task.Run(ResidentClient.ReadWorkspaceRegistrations);
            RenderWorkspaces(result, saved: true);
        }
        else
        {
            SetText(WorkspaceStatus, error);
        }

        workspaceBusy = false;
        WorkspaceSaveButton.IsEnabled = active;
    }

    private void RenderWorkspaces(SettingsResult<WorkspaceRegistrations> result, bool saved = false)
    {
        var entries = result.Data?.Entries;
        WorkspaceEntries.ItemsSource = entries?.Select(entry => $"{entry.App} · {entry.Path}").ToArray();
        var message = result.Error ?? (entries switch
        {
            null => "找不到工作区登记文件。首次保存时会自动创建。",
            { Length: 0 } => "还没有登记工作区。",
            _ => $"已登记 {entries.Length} 个应用。",
        });
        SetText(WorkspaceStatus, saved ? "已保存。重启后台后会读取最新登记。" + message : message);
        WorkspaceSaveButton.IsEnabled = active && !workspaceBusy;
    }

    private async void RecordingClicked(object sender, RoutedEventArgs args)
    {
        if (recordingAction is { } command)
            await ApplyAsync(command, StartupOperation.Read);
    }

    private async void AutostartClicked(object sender, RoutedEventArgs args)
    {
        if (startupAction is { } operation)
            await ApplyAsync(null, operation);
    }

    private async void RemoveOldStartupClicked(object sender, RoutedEventArgs args)
    {
        if (RemoveOldStartupButton.Visibility == Visibility.Visible)
            await ApplyAsync(null, StartupOperation.Disable);
    }

    private async void SuggestionsToggled(object sender, RoutedEventArgs args)
    {
        if (renderingSuggestions || suggestionStatus is not { } current)
            return;

        RenderSuggestionToggle(current.Enabled);
        await ApplySuggestionsAsync(current);
    }

    private async void SuggestionsRetryClicked(object sender, RoutedEventArgs args)
    {
        if (suggestionStatus is { CanDisable: true } current)
            await ApplySuggestionsAsync(current);
    }

    private async Task ApplySuggestionsAsync(SuggestionStatus current)
    {
        if (!active || writing || (!current.CanDisable && !current.CanEnable))
            return;

        writing = true;
        RecordingButton.IsEnabled = AutostartButton.IsEnabled = RemoveOldStartupButton.IsEnabled = false;
        SuggestionsToggle.IsEnabled = SuggestionsRetry.IsEnabled = false;
        suggestionFailure = null;
        SetNotice(SuggestionsNotice, "正在确认建议设置…");
        try
        {
            if (reading is { } pending)
            {
                await pending;
                reading = null;
            }

            SettingsResult<SuggestionReply>? result = null;
            if (current.CanDisable)
            {
                result = await Task.Run(() => ResidentClient.Suggestions("disable", current.Revision));
            }
            else
            {
                var review = await Task.Run(() => ResidentClient.Suggestions("review"));
                if (active && XamlRoot is { } root &&
                    review.Data?.Status?.Confirmation is { } token)
                {
                    var dialog = new ContentDialog
                    {
                        XamlRoot = root,
                        Title = "开启工作区建议？",
                        Content = "解锁或切回已登记的应用时，CyberSpine 可以建议打开工作文件夹。此设置沿用现有活动记录。打开文件夹仍需你确认。",
                        PrimaryButtonText = "开启建议",
                        CloseButtonText = "取消",
                        DefaultButton = ContentDialogButton.Close,
                    };
                    if (await dialog.ShowAsync() == ContentDialogResult.Primary && active)
                        result = await Task.Run(() => ResidentClient.Suggestions("enable", token));
                }
                else
                {
                    result = review;
                }
            }

            suggestionFailure = result?.Error ?? result?.Data?.Status?.Notice
                ?? (result is { Data.Status: null } ? "没有收到后台确认，请查看当前设置。" : null);
        }
        finally
        {
            writing = false;
            await RefreshAsync();
        }
    }

    private void RenderSuggestionToggle(bool enabled)
    {
        renderingSuggestions = true;
        SuggestionsToggle.IsOn = enabled;
        renderingSuggestions = false;
    }

    private void RenderSuggestions(SettingsResult<SuggestionReply>? result)
    {
        suggestionStatus = result?.Data?.Status;
        SuggestionsToggle.Visibility = suggestionStatus is null ? Visibility.Collapsed : Visibility.Visible;
        if (suggestionStatus is { } observed)
            RenderSuggestionToggle(observed.Enabled);
        SuggestionsToggle.IsEnabled = suggestionStatus is { CanEnable: true } or { Enabled: true, CanDisable: true };
        SuggestionsRetry.Visibility = suggestionStatus is { Enabled: false, CanDisable: true }
            ? Visibility.Visible : Visibility.Collapsed;
        SuggestionsRetry.IsEnabled = SuggestionsRetry.Visibility == Visibility.Visible;
        SetNotice(SuggestionsNotice, suggestionFailure ?? result?.Error ?? suggestionStatus?.Notice
            ?? (suggestionStatus is null ? "读不到建议设置，请确认后台与客户端均为新版。" : null));
    }

    private async Task ApplyAsync(RecordingCommand? command, StartupOperation operation)
    {
        if (!active || writing)
            return;

        writing = true;
        RecordingButton.IsEnabled = AutostartButton.IsEnabled = RemoveOldStartupButton.IsEnabled = false;
        SuggestionsToggle.IsEnabled = SuggestionsRetry.IsEnabled = false;
        if (command is not null)
        {
            recordingFailure = null;
            SetNotice(RecordingNotice, "正在确认记录状态…");
        }
        else
        {
            startupFailure = null;
            SetNotice(AutostartNotice, "正在确认自启设置…");
        }

        // Finish any pending read before the write. RefreshAsync leaves rendering to this operation.
        if (reading is { } pending)
        {
            await pending;
            reading = null;
        }

        var snapshot = await Task.Run(() => ReadSettings(command, operation));
        if (command is not null)
            recordingFailure = snapshot.Recording.Data?.Notice
                ?? (snapshot.Recording.Error is null ? null : "没有收到操作确认。" + snapshot.Recording.Error);
        else
            startupFailure = snapshot.Autostart?.Error
                ?? (snapshot.Autostart is null ? "后台未连接，未更改登录自启。" : null);

        writing = false;
        if (active)
            Render(snapshot);
    }

    private static SettingsSnapshot ReadSettings(RecordingCommand? command, StartupOperation operation)
    {
        // A startup registration is local to Windows. Confirm the resident is reachable
        // before offering or applying a change from this page.
        var recording = ResidentClient.Recording(command);
        return new(recording, recording.Data?.Control is null ? null : ResidentClient.Autostart(operation),
            ResidentClient.TrayWindow(), ResidentClient.Suggestions());
    }

    private void Render(SettingsSnapshot snapshot)
    {
        var control = snapshot.Recording.Data?.Control;
        var disconnected = control is null;
        SettingsConnection.IsOpen = disconnected;
        if (disconnected)
        {
            SettingsConnection.Title = "后台未连接";
            SettingsConnection.Message = startupError ?? snapshot.Recording.Error ?? "请确认后台正在运行。";
            SettingsConnection.Severity = InfoBarSeverity.Warning;
        }

        RenderRecording(control);
        var sensors = snapshot.Recording.Data?.Sensors;
        SetText(SensorStatus, disconnected ? "后台未连接" : sensors is null ? "读不到采集设置" :
            $"前台应用 {MainWindow.PluginStateText(MainWindow.PluginState(sensors.Plugins, "foreground-perception"))} · " +
            $"窗口摘要 {MainWindow.PluginStateText(MainWindow.PluginState(sensors.Plugins, "window-perception"))} · " +
            $"空闲 {SensorSetting(sensors.Idle)} · Wi-Fi {SensorSetting(sensors.Wifi)} · 电源 {SensorSetting(sensors.Power)}");
        RenderAutostart(snapshot.Autostart);
        RenderSuggestions(snapshot.Suggestions);
        SetText(TrayWindowStatus, snapshot.TrayWindow switch
        {
            TrayWindowReading.DefaultGpui => "GPUI（旧界面）。托盘启动时没有收到切换设置，沿用默认。",
            TrayWindowReading.ExplicitWinUi => "新版界面（WinUI）。你在 Windows 设置中选了新版。",
            TrayWindowReading.InvalidSettingGpui => "GPUI（旧界面）。托盘收到的切换值无效，沿用默认。",
            TrayWindowReading.DefaultGpuiMissing => "托盘默认选 GPUI。同目录的程序缺失或无法访问，无法打开。",
            TrayWindowReading.ExplicitWinUiMissing => "托盘按设置选了 WinUI。同目录的程序缺失或无法访问，无法打开。",
            TrayWindowReading.InvalidSettingGpuiMissing => "切换值无效，托盘沿用 GPUI。同目录的程序缺失或无法访问，无法打开。",
            TrayWindowReading.DefaultWinUi => "新版界面（WinUI）。托盘默认打开新版。",
            TrayWindowReading.InvalidSettingWinUi => "新版界面（WinUI）。切换设置的值无效，托盘用了默认选项。",
            TrayWindowReading.ExplicitGpui => "旧界面（GPUI）。你在 Windows 设置中选了旧版。",
            TrayWindowReading.ExplicitGpuiMissing => "你选了旧界面（GPUI），但同目录的程序缺失或无法访问。",
            TrayWindowReading.WinUiMissingUseGpui => "旧界面（GPUI）。新版程序缺失或无法访问，托盘改用旧界面。",
            TrayWindowReading.WinUiFailedUseGpui => "上次改用旧界面（GPUI），因为新版启动失败或进程异常退出。下次打开会再试新版。",
            TrayWindowReading.WinUiMissingNoGpui => "新版程序缺失或无法访问，旧界面也打不开。请查看托盘日志。",
            TrayWindowReading.WinUiFailedNoGpui => "新版启动失败或进程异常退出，旧界面也打不开。请查看托盘日志。",
            TrayWindowReading.ExplicitGpuiFailed => "你选了旧界面（GPUI），但打开失败。请查看托盘日志。",
            _ => "读不到托盘的选择。请确认新版托盘正在运行。",
        });
    }

    private static string SensorSetting(bool? enabled) => enabled switch
    {
        true => "已开启",
        false => "已关闭",
        null => "状态待确认",
    };

    private void RenderRecording(ControlReading? control)
    {
        var (status, action, target) = control?.State switch
        {
            "running" => ("记录未暂停", "暂停记录", "pause_full"),
            "pausing" => ("正在暂停", null, null),
            "paused" => ("已暂停", "恢复记录", "resume"),
            _ => ("记录状态不可用", null, null),
        };
        recordingAction = target is not null &&
            control?.Revision is { Instance.Length: 16 } revision &&
            revision.Instance.All(value => value is >= 0 and <= byte.MaxValue)
            ? new(target, revision)
            : null;

        var invalidRevision = target is not null && recordingAction is null;
        SetText(RecordingStatus, invalidRevision ? "记录状态不可用" : status);
        SetNotice(RecordingNotice, recordingFailure ?? (invalidRevision ? "无法确认记录状态，请稍后再试。" : null));
        SetAction(RecordingButton, recordingAction is null ? null : action);
    }

    private void RenderAutostart(SettingsResult<AutostartReply>? result)
    {
        var reply = result?.Data;
        var (status, operation) = reply?.State switch
        {
            "enabled" => ("已登记", (StartupOperation?)StartupOperation.Disable),
            "disabled" => ("未登记", StartupOperation.Enable),
            "mismatch" => ("启动项指向其他位置或内容有误", StartupOperation.Repair),
            _ => ("自启状态不可用", null),
        };
        var retry = reply?.Retry;
        startupAction = retry is StartupOperation.Enable or StartupOperation.Disable or StartupOperation.Repair
            ? retry
            : operation;

        SetText(AutostartStatus, status);
        SetNotice(AutostartNotice, reply?.RetryNotice ?? reply?.Notice ?? result?.Error ?? startupFailure);
        SetAction(AutostartButton, startupAction switch
        {
            StartupOperation.Enable => retry is null ? "开启自启" : "重试开启自启",
            StartupOperation.Disable => retry is null ? "关闭自启" : "重试关闭自启",
            StartupOperation.Repair => retry is null ? "修复启动项" : "重试修复启动项",
            _ => null,
        });
        SetAction(RemoveOldStartupButton,
            reply?.State == "mismatch" && startupAction != StartupOperation.Disable ? "关闭自启" : null);
    }

    private static void SetAction(Button button, string? label)
    {
        if (label is not null && !Equals(button.Content, label))
            button.Content = label;
        button.IsEnabled = label is not null;
        button.Visibility = label is null ? Visibility.Collapsed : Visibility.Visible;
    }

    private static void SetText(TextBlock block, string text)
    {
        if (block.Text != text)
            block.Text = text;
    }

    private static void SetNotice(TextBlock block, string? text)
    {
        SetText(block, text ?? "");
        block.Visibility = string.IsNullOrEmpty(text) ? Visibility.Collapsed : Visibility.Visible;
    }

    private sealed record SettingsSnapshot(SettingsResult<RecordingReply> Recording,
        SettingsResult<AutostartReply>? Autostart, TrayWindowReading TrayWindow,
        SettingsResult<SuggestionReply> Suggestions);
}

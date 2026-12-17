using System.Diagnostics;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;

namespace CyberSpine.WinUI;

public sealed partial class MainWindow
{
    private readonly StartupTiming startup;
    private string? startupDialogueError;
    private bool startupConnectionStarted;
    private readonly Stopwatch startupWait = new();

    private void OnFirstFrame(object? sender, RenderedEventArgs args)
    {
        if (closing.IsCancellationRequested || !AppWindow.IsVisible)
            return;
        CompositionTarget.Rendered -= OnFirstFrame;
        startup.Mark(StartupStage.WindowShown);
        QueueInputReady();
    }

    private void QueueInputReady()
    {
        DispatcherQueue.TryEnqueue(DispatcherQueuePriority.Low, () =>
        {
            if (closing.IsCancellationRequested)
                return;
            if (DialoguePage.Visibility == Visibility.Visible &&
                DialogueInput.IsLoaded && DialogueInput.IsEnabled && !DialogueInput.IsReadOnly)
                startup.Mark(StartupStage.InputReady);

            if (!startupConnectionStarted)
            {
                startupConnectionStarted = true;
                _ = ConnectAsync();
            }
        });
    }

    private void ObserveStartupDialogue(DialogueReadResult result, long observed)
    {
        if (startup.Has(StartupStage.DialogueChecked))
        {
            if (startupDialogueError is not null && result.Data is { Connected: true, State.ActiveBackend: not null })
            {
                startupDialogueError = null;
                RenderStartupProgress();
            }
            return;
        }

        if (result.Data is { Connected: true, State: { } state })
        {
            startupDialogueError = null;
            if (!state.CodexChecking && state.CodexInstalledProbe != "checking" &&
                state.CodexBundledProbe != "checking")
            {
                startup.Mark(StartupStage.DialogueChecked, state.ActiveBackend is not null, observed);
                if (state.ActiveBackend is null)
                    startupDialogueError = "当前无可发送消息的服务。请到对话页查看各服务状态。";
            }
        }
        else if (connection.Connected)
        {
            startupDialogueError = result.Error ?? result.Data?.Notice ??
                (result.Data is { Connected: true } ? "后台没有返回对话检测状态。" : null);
            if (startupDialogueError is not null)
                startup.Mark(StartupStage.DialogueReadError, observed: observed);
        }

        RenderStartupProgress();
    }

    private void RenderStartupProgress()
    {
        var finished = startup.Has(StartupStage.DialogueChecked);
        var checkingDialogue = connection.Connected && !finished;
        var showError = connection.Connected && startupDialogueError is not null;
        StartupProgress.IsOpen = startingResident || checkingDialogue || showError;
        if ((startingResident || checkingDialogue) && !startupClock.IsRunning)
            startupClock.Start();
        else if (!startingResident && !checkingDialogue)
            startupClock.Stop();
        if (!StartupProgress.IsOpen)
            return;

        if (startingResident)
        {
            var wait = ResidentStartup.DescribeWait(startupWait.Elapsed, startupAttempt?.IsCancellationRequested == true);
            StartupProgress.Title = wait.Title;
            StartupProgress.Severity = wait.Slow ? InfoBarSeverity.Warning : InfoBarSeverity.Informational;
            StartupProgress.Message = wait.Message;
            return;
        }

        StartupProgress.Title = (finished, showError) switch
        {
            (true, _) => "对话服务检测完成",
            (_, true) => "暂时无法读取对话检测状态",
            _ => "正在检测对话服务",
        };
        StartupProgress.Severity = showError ? InfoBarSeverity.Warning : InfoBarSeverity.Informational;
        var waiting = $"仍在等待，启动已用 {Math.Floor(startup.Elapsed.TotalSeconds):0} 秒。";
        StartupProgress.Message = showError ? startupDialogueError! : waiting +
            (DialoguePage.Visibility == Visibility.Visible && startup.Has(StartupStage.InputReady)
                ? " 可以先输入消息。" : "");
    }

    private void UpdateConnectionVisibility()
    {
        var showRefresh = Navigation.SelectedItem is NavigationViewItem
        {
            Tag: not ("settings" or "daily-summary" or "logs" or "about" or "plugins"),
        };
        RefreshButton.Visibility = Show(startingResident || showRefresh);
        Connection.Visibility = Show(!startingResident && (showRefresh || connection.StartupError is not null));
    }
}

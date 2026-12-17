using Microsoft.UI.Dispatching;
using Microsoft.UI.Input;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using System.Diagnostics;
using System.Globalization;
using System.Text.Json;
using Windows.ApplicationModel.DataTransfer;
using Windows.UI.Core;

namespace CyberSpine.WinUI;

public sealed partial class MainWindow : Window
{
    private readonly DispatcherQueueTimer timer;
    private readonly DispatcherQueueTimer dialogueTimer;
    private readonly DispatcherQueueTimer startupClock;
    private readonly CancellationTokenSource lifetime = new();
    private bool startingResident = true;
    private CancellationTokenSource? startupAttempt;
    private readonly ResidentConnection connection = new();
    private bool backendConnected => connection.Connected;
    private bool haveSnapshot;
    private bool snapshotPartial;
    private string? snapshotError;
    private readonly CancellationToken closing;
    private int failures;
    private bool refreshing;
    private bool dialogueRefreshing;
    private string? dialoguePreference;
    private bool dialogueBusy;
    private bool dialogueCommandInFlight;
    private bool dialogueSending;
    private bool dialogueConnected;
    private readonly DialogueSendFeedback dialogueSend = new();
    private bool dialogueCheckingCodex;
    private int dialogueRevision;
    private long dialogueReadSequence;
    private long lastRenderedDialogueRead;
    private int previewRevision;
    private string? localDialogueError;
    private DialogueMessageRow[] dialogueRows = [];

    internal MainWindow(StartupTiming startup)
    {
        this.startup = startup;
        InitializeComponent();
        AppWindow.Resize(new(1120, 790));
        closing = lifetime.Token;
        startupClock = DispatcherQueue.CreateTimer();
        startupClock.Interval = TimeSpan.FromSeconds(1);
        startupClock.IsRepeating = true;
        startupClock.Tick += (_, _) => RenderStartupProgress();
        timer = DispatcherQueue.CreateTimer();
        timer.IsRepeating = false;
        timer.Tick += Poll;
        livePollTimer = DispatcherQueue.CreateTimer();
        livePollTimer.IsRepeating = false;
        livePollTimer.Tick += async (_, _) => await RefreshLiveAsync();
        liveLeaseTimer = DispatcherQueue.CreateTimer();
        liveLeaseTimer.IsRepeating = false;
        liveLeaseTimer.Tick += (_, _) => RenderLive();
        dialogueTimer = DispatcherQueue.CreateTimer();
        dialogueTimer.IsRepeating = false;
        dialogueTimer.Interval = TimeSpan.FromMilliseconds(350);
        dialogueTimer.Tick += PollDialogue;
        Settings.DeepSeekKeyChanged += RefreshAfterDeepSeekKeyChangeAsync;
        Settings.ProactivitySaved += OnProactivitySaved;
        Closed += (_, _) =>
        {
            startupClock.Stop();
            Microsoft.UI.Xaml.Media.CompositionTarget.Rendered -= OnFirstFrame;
            timer.Stop();
            livePollTimer.Stop();
            liveLeaseTimer.Stop();
            dialogueTimer.Stop();
            PluginStore.SetActive(false);
            lifetime.Cancel();
            lifetime.Dispose();
        };
        Root.Loaded += OnLoaded;
        Navigation.SelectedItem = Navigation.MenuItems[0];
        UpdateDialogueControls();
    }

    private void OnLoaded(object sender, RoutedEventArgs args)
    {
        Root.Loaded -= OnLoaded;
        if (closing.IsCancellationRequested)
            return;

        Microsoft.UI.Xaml.Media.CompositionTarget.Rendered += OnFirstFrame;
    }

    private async Task ConnectAsync()
    {
        startingResident = true;
        timer.Stop();
        livePollTimer.Stop();
        connection.FinishStartup(null);
        UpdateConnectionVisibility();
        RefreshLabel.Text = "重试连接";
        Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(RefreshButton, RefreshLabel.Text);
        string? error;
        long observed;
        while (true)
        {
            using var attempt = CancellationTokenSource.CreateLinkedTokenSource(closing);
            startupAttempt = attempt;
            startupWait.Restart();
            RefreshButton.IsEnabled = true;
            RenderStartupProgress();
            (error, observed) = await Task.Run(async () =>
            {
                var failure = await ResidentStartup.EnsureAvailableAsync(ResidentClient.StartupStatus, attempt.Token)
                    .ConfigureAwait(false);
                return (failure, Stopwatch.GetTimestamp());
            });
            startupAttempt = null;
            if (closing.IsCancellationRequested)
                return;
            if (!attempt.IsCancellationRequested)
                break;
        }

        startupWait.Stop();
        snapshotError = null;
        connection.FinishStartup(error);
        Settings.SetStartupError(error);
        startingResident = false;
        if (error is not null)
            startup.Mark(StartupStage.ResidentError, observed: observed);
        ObserveConnection(connection.BeginRead(), error is null, observed);
        RenderConnection();
        RenderStartupProgress();

        await Task.WhenAll(RefreshAsync(), RefreshLiveAsync());
    }

    private async void Poll(DispatcherQueueTimer sender, object args) => await RefreshAsync();
    private async void PollDialogue(DispatcherQueueTimer sender, object args) => await RefreshDialogueAsync();
    private async void RefreshClicked(object sender, RoutedEventArgs args)
    {
        if (refreshing || closing.IsCancellationRequested)
            return;
        if (startingResident)
        {
            if (startupAttempt is { IsCancellationRequested: false } attempt)
            {
                RefreshButton.IsEnabled = false;
                attempt.Cancel();
                RenderStartupProgress();
            }
            return;
        }

        if (connection.Connected)
            await Task.WhenAll(RefreshAsync(), RefreshLiveAsync());
        else
            await ConnectAsync();

        if (!closing.IsCancellationRequested && HistoryPage.Visibility == Visibility.Visible)
            await ReadTodayAsync();
    }

    private async void ApproveClicked(object sender, RoutedEventArgs args) => await SubmitAsync(sender, ReviewDecision.Approve);
    private async void IgnoreClicked(object sender, RoutedEventArgs args) => await SubmitAsync(sender, ReviewDecision.Ignore);
    private async void RejectClicked(object sender, RoutedEventArgs args) => await SubmitAsync(sender, ReviewDecision.Reject);

    private async void StartTrialClicked(object sender, RoutedEventArgs args) => await RefreshAsync(startTrial: true);

    private Task SubmitAsync(object sender, ReviewDecision decision)
    {
        if (refreshing ||
            sender is not FrameworkElement { DataContext: ReviewRow row } ||
            !row.CanDecide ||
            (decision == ReviewDecision.Approve && !row.CanApprove) ||
            (decision == ReviewDecision.Prepare && !row.IsHint) ||
            (decision == ReviewDecision.Reject && row.Review.Trial is not null))
            return Task.CompletedTask;
        var review = row.Review;
        if (ReviewRow.HasExpired(review, DateTimeOffset.UtcNow.ToUnixTimeMilliseconds()))
        {
            ShowReviewFeedback(ReviewRow.ExpiredMessage);
            return RefreshAsync();
        }
        return RefreshAsync(review, decision);
    }

    private async Task RefreshAsync(PendingReview? review = null, ReviewDecision decision = default,
        bool startTrial = false)
    {
        if (startingResident || refreshing || closing.IsCancellationRequested)
            return;

        // One worker at a time. A closed window discards its last response.
        timer.Stop();
        refreshing = true;
        RefreshButton.IsEnabled = StartTrialButton.IsEnabled = false;
        ReviewCards.IsEnabled = QuietWorkspaceSuggestions.IsEnabled = WorkspacePrompt.IsEnabled = false;
        try
        {
            if (startTrial)
            {
                TrialStatus.Visibility = Visibility.Visible;
                TrialStatus.Text = "正在请求试用卡片…";
                var message = await Task.Run(ResidentClient.StartConfirmationTrial);
                if (closing.IsCancellationRequested)
                    return;
                TrialStatus.Text = message;
            }
            else if (review is not null)
            {
                if (decision == ReviewDecision.Prepare)
                    Navigation.SelectedItem = ReviewNavItem;
                ShowReviewFeedback("正在提交决定…");
                var window = decision == ReviewDecision.Approve
                    ? unchecked((ulong)WinRT.Interop.WindowNative.GetWindowHandle(this).ToInt64())
                    : 0;
                var reply = await Task.Run(() => ResidentClient.Decide(review.ProposalId, decision, window));
                if (closing.IsCancellationRequested)
                    return;
                ShowReviewFeedback(reply.Message, reply.Basis);
            }
            var recordingRead = RefreshUsageRecordingAsync();
            var snapshotDay = BeijingDay();
            var proactivityRevision = suggestionRevision;
            var read = connection.BeginRead();
            var snapshotTask = Task.Run(ResidentClient.Read);
            var revision = dialogueRevision;
            var sequence = ++dialogueReadSequence;
            var dialogueTask = ReadDialogueAsync(revision, sequence);
            var result = await snapshotTask;
            if (closing.IsCancellationRequested)
                return;
            ObserveConnection(read, result.Data is { Connected: true });
            Render(result, read, snapshotDay, proactivityRevision, review?.ProposalId);
            await dialogueTask;
            await recordingRead;
            failures = connection.Connected ? 0 : Math.Min(failures + 1, 3);
        }
        finally
        {
            refreshing = false;
            if (!closing.IsCancellationRequested)
            {
                RefreshButton.IsEnabled = true;
                StartTrialButton.IsEnabled = connection.Connected;
                ReviewCards.IsEnabled = QuietWorkspaceSuggestions.IsEnabled = WorkspacePrompt.IsEnabled = true;
                timer.Interval = TimeSpan.FromSeconds(failures switch { 0 => 5, 1 => 8, 2 => 16, _ => 30 });
                timer.Start();
            }
        }
    }

    private async Task RefreshDialogueAsync()
    {
        if (startingResident || dialogueRefreshing || closing.IsCancellationRequested)
            return;

        dialogueTimer.Stop();
        dialogueRefreshing = true;
        try
        {
            var revision = dialogueRevision;
            var sequence = ++dialogueReadSequence;
            await ReadDialogueAsync(revision, sequence);
        }
        finally
        {
            dialogueRefreshing = false;
            ScheduleDialogueRead();
        }
    }

    private void ObserveConnection(long read, bool? connected, long? observed = null)
    {
        var startupError = connection.StartupError;
        var wasConnected = connection.Connected;
        connection.Observe(read, connected);
        if (wasConnected && !connection.Connected)
        {
            liveSnapshot = null;
            dialogueRevision++;
            RenderDialogue(new(null, null));
            RenderStartupProgress();
            RenderLive();
        }
        if (!wasConnected && connection.Connected)
        {
            startup.Mark(StartupStage.ResidentConnected, observed: observed);
            RenderStartupProgress();
            snapshotError = null;
            if (HistoryPage.Visibility == Visibility.Visible)
                _ = ReadTodayAsync();
        }
        if (startupError is not null && connection.StartupError is null)
            Settings.SetStartupError(null);
    }

    private void RenderConnection()
    {
        var connected = connection.Connected;
        var partial = connected && (!haveSnapshot || snapshotPartial);
        Connection.Title = connected
            ? partial ? "后台已连接，部分数据暂不可用" : "后台已连接"
            : "后台未连接";
        Connection.Message = connection.Message(snapshotError);
        Connection.Severity = connection.StartupError is not null ? InfoBarSeverity.Error
            : connected && !partial ? InfoBarSeverity.Success : InfoBarSeverity.Warning;
        UpdateConnectionVisibility();
        var action = connected ? "刷新" : "重试连接";
        RefreshLabel.Text = action;
        Microsoft.UI.Xaml.Automation.AutomationProperties.SetName(RefreshButton, action);
        StartTrialButton.IsEnabled = connected && !refreshing;
    }

    private void Render(ReadResult result, long read, DateTime snapshotDay, int proactivityRevision, string? submittedReviewId)
    {
        var data = connection.CanShowSnapshot(read, result.Data is { Connected: true }) ? result.Data : null;
        haveSnapshot = data is not null;
        snapshotPartial = data is { Live: null } or { ActivityPreview: null } or { Judgements: null }
            or { Reviews: null } or { Receipts: null };
        snapshotError = result.Error;
        RenderConnection();

        RenderOverviewCards(data, snapshotDay);

        RenderJudgements(data?.Judgements, data?.Rules ?? []);
        _ = RefreshJudgementHistoryAsync();
        RenderReviews(FilterStaleSuggestions(data?.Reviews, proactivityRevision), data?.Receipts, submittedReviewId);
        UpdateDialogueControls();
    }

    private async void OpenDialogueConfirmationClicked(object sender, RoutedEventArgs args)
    {
        Navigation.SelectedItem = ReviewNavItem;
        await RefreshAsync();
    }

    private async void OpenDialogueReceiptsClicked(object sender, RoutedEventArgs args)
    {
        Navigation.SelectedItem = ReviewNavItem;
        await RefreshAsync();
        if (!closing.IsCancellationRequested && ReferenceEquals(Navigation.SelectedItem, ReviewNavItem))
            ReviewReceipts.StartBringIntoView();
    }

    private void OpenKeySettingsClicked(object sender, RoutedEventArgs args) =>
        Navigation.SelectedItem = SettingsNavItem;

    private async Task RefreshAfterDeepSeekKeyChangeAsync()
    {
        // Discard dialogue reads started before the credential write completed.
        var revision = ++dialogueRevision;
        localDialogueError = null;
        var sequence = ++dialogueReadSequence;
        await ReadDialogueAsync(revision, sequence);
    }

    private async Task ReadDialogueAsync(int revision, long sequence)
    {
        var (result, observed) = await Task.Run(() => (ResidentClient.ReadDialogue(), Stopwatch.GetTimestamp()));
        ApplyDialogueRead(result, revision, sequence, observed);
    }

    private void ApplyDialogueRead(DialogueReadResult result, int revision, long sequence, long observed)
    {
        if (closing.IsCancellationRequested || revision != dialogueRevision || dialogueCommandInFlight ||
            sequence <= lastRenderedDialogueRead)
            return;
        lastRenderedDialogueRead = sequence;
        ObserveStartupDialogue(result, observed);
        RenderDialogue(result);
    }

    private void RenderDialogue(DialogueReadResult result)
    {
        var reply = result.Data;
        var state = reply is { Connected: true } ? reply.State : null;
        dialogueConnected = state is not null;
        if (state is not null)
            dialoguePreference = state.Preference;
        dialogueCheckingCodex = state?.CodexChecking == true;
        if (dialogueSend.Observe(state?.Preference, state?.Busy == true,
            state?.TurnOutcome?.MessageId, state?.TurnOutcome?.Failure))
            DialogueInput.Text = "";
        InstalledCodexChoice.IsChecked = dialoguePreference == "installed_codex";
        BundledCodexChoice.IsChecked = dialoguePreference == "bundled_codex";
        DeepSeekChoice.IsChecked = dialoguePreference == "deep_seek";
        ToolTipService.SetToolTip(InstalledCodexChoice, state?.CodexInstalledNotice);
        ToolTipService.SetToolTip(BundledCodexChoice, state?.CodexBundledNotice);
        var deepSeekNotice = state?.DeepseekKeyStatus switch
        {
            "missing" => "还没填 DeepSeek 密钥。请到设置填写并保存。",
            "invalid_stored" => "DeepSeek 密钥格式有误。请到设置重新填写。",
            "invalid_environment" => "环境变量里的 DeepSeek 密钥有误。请修改 DEEPSEEK_API_KEY，或到设置填写密钥。",
            "unavailable" => "暂时读不到 DeepSeek 密钥。请到设置查看。",
            _ => null,
        };
        ToolTipService.SetToolTip(DeepSeekChoice, deepSeekNotice);
        Settings.RenderDeepSeekKeyStatus(state?.DeepseekKeyStatus);
        DialogueKeySettingsButton.Visibility = Show(state is { Preference: "deep_seek", DeepseekReady: false });
        DialogueInitialSelection.Text = state?.InitialSelectionNotice ?? "";
        DialogueInitialSelection.Visibility = Show(state?.InitialSelectionNotice is not null);
        if (reply?.SendReply is not null || reply?.Notice is not null)
            localDialogueError = dialogueSend.Failure is null ? reply?.Notice : null;
        if (state is null)
        {
            dialogueBusy = false;
            ScheduleDialogueRead();
            SetDialogueProgress(null);
            DialogueBackendInfo.Text = "发往哪里：暂时无法确认";
            DialoguePreview.IsExpanded = false;
            DialogueEmptyState.Visibility = Visibility.Collapsed;
            var unavailable = connection.Connected
                ? "暂时无法读取对话状态。请刷新后重试。"
                : connection.Message();
            ShowDialogueNotice(dialogueSend.Failure is null
                ? connection.StartupError ?? result.Error ?? reply?.Notice ?? unavailable
                : connection.StartupError);
            RenderCodexStatus(null);
            UpdateDialogueControls();
            return;
        }

        var destination = (state.ActiveBackend, state.DeepseekKeyStatus) switch
        {
            ("codex", _) => $"当前使用 {state.CodexSourceText}",
            ("deep_seek", "stored") => "发往 DeepSeek 云端（密钥来自 Windows 凭据管理器）",
            ("deep_seek", "environment") => "发往 DeepSeek 云端（密钥来自环境变量）",
            (null, _) when state.CodexChecking && state.Preference is "auto" or "codex" =>
                "首次打开，正在检查本机有哪些可用的对话服务…",
            (null, _) when state.CodexSource == "checking" && state.Preference != "deep_seek" => "正在检查 Codex…",
            (null, _) when state.SelectedCodexProbeText is string probe => probe,
            _ => Destination(state.ActiveBackend),
        };
        if (state.ActiveBackend == "deep_seek")
            destination += "。DeepSeek 不会查本机记录。";
        if (DialogueBackendInfo.Text != destination)
            DialoguePreview.IsExpanded = false;
        DialogueBackendInfo.Text = destination;

        var previousLastRow = dialogueRows.LastOrDefault();
        var rows = DialogueTranscript.Rows(state, out var waitingForConfirmation);
        if (!dialogueRows.SequenceEqual(rows))
        {
            dialogueRows = rows;
            DialogueMessages.ItemsSource = rows;
        }
        DialogueEmptyState.Visibility = Show(rows.Length == 0);
        var progressChanged = SetDialogueProgress(DialogueTranscript.Progress(state, waitingForConfirmation));
        if ((rows.Length > 0 && rows[^1] != previousLastRow) || (state.Busy && progressChanged))
        {
            DispatcherQueue.TryEnqueue(() =>
            {
                if (!closing.IsCancellationRequested)
                {
                    DialogueScroll.UpdateLayout();
                    DialogueScroll.ChangeView(null, DialogueScroll.ScrollableHeight, null, true);
                }
            });
        }

        dialogueBusy = state.Busy;
        ScheduleDialogueRead();

        var notice = localDialogueError ?? reply?.Notice ?? state.StatusNotice;
        RenderCodexStatus(state);
        ShowDialogueNotice(notice == dialogueSend.Failure ? null : notice);

        UpdateDialogueControls();
    }

    private void ScheduleDialogueRead()
    {
        dialogueTimer.Stop();
        if (closing.IsCancellationRequested || (DialoguePage.Visibility != Visibility.Visible &&
            (!connection.Connected || startup.Has(StartupStage.DialogueChecked))))
            return;
        if (startup.Has(StartupStage.DialogueChecked) && !dialogueBusy && dialogueConnected &&
            !dialogueCheckingCodex && dialoguePreference == "deep_seek")
            return;
        dialogueTimer.Interval = TimeSpan.FromMilliseconds(dialogueBusy ? 350 : 1500);
        dialogueTimer.Start();
    }

    private bool SetDialogueProgress(string? text)
    {
        var changed = DialogueProgress.Text != (text ?? "");
        if (changed)
            DialogueProgress.Text = text ?? "";
        DialogueProgress.Visibility = Show(text is not null);
        return changed;
    }

    private void RenderCodexStatus(DialogueState? state)
    {
        var windows = new[] { state?.CodexQuota?.Primary, state?.CodexQuota?.Secondary };
        var quotaText = string.Join("；", windows.Select((window, index) =>
            window is null ? null : FormatCodexQuota(window, index)).OfType<string>());
        if (DialogueCodexQuotaText.Text != quotaText)
            DialogueCodexQuotaText.Text = quotaText;
        DialogueCodexQuotaText.Visibility = Show(quotaText.Length != 0);
        RecheckCodexButton.Visibility = Show(state?.Preference is "installed_codex" or "bundled_codex");
        RecheckCodexButton.Content = dialogueCheckingCodex ? "正在检查 Codex…" : "重新检查 Codex";

        var showLogin = state is { Preference: "bundled_codex" };
        BundledCodexLogin.Visibility = Show(showLogin);
        if (!showLogin)
        {
            BundledCodexLogin.IsExpanded = false;
            BundledCodexLoginCommand.Visibility = Visibility.Collapsed;
            BundledCodexLoginFeedback.Text = "";
        }
    }

    private static string FormatCodexQuota(CodexQuotaWindow window, int index)
    {
        var label = window.DurationMinutes switch
        {
            long minutes when minutes > 0 && minutes % 1440 == 0 => $"{minutes / 1440} 天额度",
            long minutes when minutes > 0 && minutes % 60 == 0 => $"{minutes / 60} 小时额度",
            long minutes when minutes > 0 => $"{minutes} 分钟额度",
            _ => index == 0 ? "主要额度" : "另一档额度",
        };
        var reset = window.ResetsAtUnixSeconds is long seconds && seconds is >= 0 and <= 253402271999
            ? $"（{Time(seconds * 1000, includeDate: true)} 重置）" : "";
        return $"{label}剩 {window.RemainingPercent}%{reset}";
    }

    private void CopyBundledLoginClicked(object sender, RoutedEventArgs args)
    {
        var directory = Path.Combine(AppContext.BaseDirectory, "codex");
        var executable = Path.Combine(directory, "cyberspine-codex-app-server.exe");
        if (!File.Exists(executable) || !File.Exists(Path.Combine(directory, "home", "config.toml")))
        {
            BundledCodexLoginFeedback.Text = "缺少集成 Codex 文件。请完整解压 CyberSpine 最新版。";
            return;
        }

        static string Literal(string value) => "'" + value.Replace("'", "''") + "'";
        var command = "& { $previousCodexHome = $env:CODEX_HOME; " +
            $"Push-Location -LiteralPath {Literal(directory)} -ErrorAction Stop; " +
            $"try {{ $env:CODEX_HOME = {Literal(Path.Combine(directory, "home"))}; " +
            $"& {Literal(executable)} --disable plugins --disable hooks login }} " +
            "finally { $env:CODEX_HOME = $previousCodexHome; Pop-Location } }";
        var content = new DataPackage();
        content.SetText(command);
        try
        {
            Clipboard.SetContent(content);
            BundledCodexLoginFeedback.Text = "已复制。在 Windows PowerShell 粘贴并回车。";
            BundledCodexLoginCommand.Visibility = Visibility.Collapsed;
        }
        catch (System.Runtime.InteropServices.COMException)
        {
            BundledCodexLoginFeedback.Text = "暂时无法复制，请选中下面的命令手动复制。";
            BundledCodexLoginCommand.Text = command;
            BundledCodexLoginCommand.Visibility = Visibility.Visible;
        }
    }

    private void ShowDialogueNotice(string? notice, string? progress = null)
    {
        DialogueNotice.Title = progress ?? notice ?? "";
        DialogueNotice.Message = progress is null ? "" : notice ?? "";
        DialogueNotice.Severity = progress is null ? InfoBarSeverity.Warning : InfoBarSeverity.Informational;
        DialogueNotice.IsOpen = progress is not null || !string.IsNullOrEmpty(notice);
    }

    private static string Destination(string? backend) => backend switch
    {
        "deep_seek" => "发往 DeepSeek 云端（api.deepseek.com）",
        "codex" => "发往 Codex（由本机转交）",
        _ => "消息暂时发不出去",
    };

    private async void DialogueDetailsExpanding(Expander sender, ExpanderExpandingEventArgs args) =>
        await LoadDialogueDetailsAsync(sender, usageLookup: false);

    private async void UsageLookupExpanding(Expander sender, ExpanderExpandingEventArgs args) =>
        await LoadDialogueDetailsAsync(sender, usageLookup: true);

    private async Task LoadDialogueDetailsAsync(Expander sender, bool usageLookup)
    {
        var tag = sender.Tag;
        var messageId = tag is ulong id ? id : (ulong?)null;
        if (usageLookup && messageId is null)
            return;
        var preview = messageId is null;
        var text = preview ? DialoguePreviewText : (TextBlock)sender.Content;
        var revision = preview ? ++previewRevision : 0;
        text.Text = "正在读取…";
        var result = await Task.Run(() => ResidentClient.ReadDialogueDetails(messageId));
        if (closing.IsCancellationRequested || !sender.IsExpanded || !Equals(sender.Tag, tag) ||
            (preview && revision != previewRevision))
            return;

        if (usageLookup)
        {
            text.Text = result.Data?.Details?.SourceNotice ?? result.Error ?? result.Data?.Notice ??
                "暂时看不到本机查询详情。请确认桌面已解锁且记录正在运行。";
            return;
        }

        text.Text = result.Data?.Details is { } details
            ? DescribeDialogueDetails(details, preview)
            : result.Error ?? result.Data?.Notice ?? "暂时看不到发送详情。";
    }

    private static string DescribeDialogueDetails(DialogueDetails details, bool preview)
    {
        var status = details.Delivery switch
        {
            "preview" when details.Backend == "codex" =>
                "先发送本句。模型需要查记录时，后台才按请求读取、检查并发送相应内容。",
            "preview" when details.Backend == "deep_seek" && details.Activity is null =>
                "DeepSeek 查不了本机记录。目前预览里只有对话内容。",
            "preview" when details.Backend == "deep_seek" =>
                "DeepSeek 查不了本机记录。发送时，CyberSpine 会重新读取并检查，有可附带的内容才会发送。",
            "pending" => "这轮还在处理，稍后重新展开查看。",
            "not_configured" => "所选服务还没配置，消息和记录都不会发出。",
            "unavailable" => preview
                ? "当前无法读取发送预览，请确认桌面已解锁且记录正在运行。"
                : "当前无法查看这轮的发送详情，请确认桌面已解锁且记录正在运行。",
            "denied" => "这些记录未通过隐私检查，详情已扣留。",
            "not_sent" => "这轮的消息和记录没有交给对话服务。",
            "unconfirmed" => "已尝试交给对话服务，未确认对方收到。",
            "answered" => "对话服务已回复。",
            "withheld" => "这轮的记录详情和回复已扣留。",
            _ => "暂时无法确认发送状态。",
        };
        var lines = new List<string>();
        if (details.Backend is not null)
            lines.Add(Destination(details.Backend));
        lines.Add(status);
        if (details.UsageSharePayload is { } payload)
        {
            lines.Add("统计分享附带的问题与统计");
            lines.Add(FormatUsagePayload(payload));
            if (details.SourceNotice is { } localEvidence)
                lines.Add($"本机查询依据\n{localEvidence}");
            return string.Join("\n", lines);
        }
        if (details.Backend == "codex" && (details.Delivery is "preview" or "answered" or "unconfirmed"))
            lines.Add("同一段对话可能会沿用之前已发送的内容。");
        if (details.SourceNotice is { } sourceNotice)
            lines.Add(sourceNotice);
        if (details.Activity is null)
        {
            if (details.Backend == "codex" && details.Delivery == "answered")
                lines.Add("本轮没有交给模型的本机记录。");
            return string.Join("\n", lines);
        }

        lines.Add(details.Backend == "codex"
            ? "下面是这轮按需要查询并交给本机对话服务的内容。"
            : preview
                ? $"发送时会附带本句和最多 {details.HistoryMessages} 条最近的对话消息。太长时会从最早的消息开始省略。"
                : $"这轮请求附带本句和最近 {details.HistoryMessages} 条对话消息。");
        if (details.OmittedHistoryMessages > 0)
            lines.Add($"有 {details.OmittedHistoryMessages} 条更早的对话消息因长度限制没附带。");
        if (details.FilteredLines > 0)
            lines.Add($"因隐私检查省略了 {details.FilteredLines} 行。");
        if (details.Limited)
            lines.Add("有些记录超出这轮的附带范围。");
        lines.Add("记录里不附带窗口标题、键盘记录、剪贴板内容或截图。");
        lines.Add(details.Activity);
        return string.Join("\n", lines);
    }

    private string? usageShareToken;

    private void HideUsageShare()
    {
        usageShareToken = null;
        UsageSharePanel.Visibility = Visibility.Collapsed;
        UsageShareRecipient.Text = "";
        UsageShareContents.Text = "";
        RememberUsageShare.IsChecked = false;
    }

    private async void PrepareUsageShareClicked(object sender, RoutedEventArgs args)
    {
        if (sender is not HyperlinkButton { Tag: ulong id } || dialogueBusy || dialogueCommandInFlight)
            return;
        HideUsageShare();
        await SendUsageShareAsync(new("prepare", MessageId: id));
    }

    private async void ConfirmUsageShareClicked(object sender, RoutedEventArgs args)
    {
        if (usageShareToken is not { } token || dialogueBusy || dialogueCommandInFlight)
            return;
        var remember = RememberUsageShare.IsChecked == true;
        HideUsageShare();
        await SendUsageShareAsync(new("confirm", Token: token, Remember: remember));
    }

    private async void CancelUsageShareClicked(object sender, RoutedEventArgs args)
    {
        if (usageShareToken is not { } token || dialogueCommandInFlight)
            return;
        HideUsageShare();
        await SendUsageShareAsync(new("cancel", Token: token));
    }

    private async Task SendUsageShareAsync(UsageShareRequest request)
    {
        BeginDialogueCommand();
        var result = await Task.Run(() => ResidentClient.ShareUsage(request));
        if (closing.IsCancellationRequested)
            return;
        switch (result.Data?.UsageShare)
        {
            case { Status: "confirmation", Token: { } token, Payload: { } payload } preview:
                usageShareToken = token;
                UsageShareRecipient.Text =
                    $"收件方 DeepSeek（{preview.Recipient}）\n{preview.Account}\n将发送下面的问题和单日统计，以及答复说明和 API 请求参数。请求使用此密钥认证。";
                UsageShareContents.Text = FormatUsagePayload(payload);
                RememberUsageShare.IsChecked = false;
                UsageSharePanel.Visibility = Visibility.Visible;
                ShowDialogueNotice(null);
                break;
            case { Status: "accepted" }:
                if (UsageGrantPanel.IsExpanded)
                    await ReadUsageGrantAsync(new("grant"));
                EndDialogueCommand(await Task.Run(ResidentClient.ReadDialogue));
                return;
            case { Status: "closed" }:
                ShowDialogueNotice(null);
                break;
            default:
                localDialogueError = result.Data?.UsageShare?.Notice ?? result.Error ?? "暂时无法连接本机统计发送服务。";
                ShowDialogueNotice(localDialogueError);
                break;
        }
        dialogueRevision++;
        dialogueCommandInFlight = false;
        UpdateDialogueControls();
    }

    private static string FormatUsagePayload(string payload)
    {
        using var document = JsonDocument.Parse(payload);
        var item = document.RootElement;
        var stats = item.GetProperty("statistics");
        var duration = stats.GetProperty("duration_ms");
        return string.Join("\n", new[]
        {
            $"问题 {item.GetProperty("question").GetString()}",
            $"对象 {stats.GetProperty("object").GetString()}",
            $"日期（北京） {stats.GetProperty("beijing_date").GetString()}",
            $"时长 {(duration.ValueKind == JsonValueKind.Null ? "无可报告时长" : $"{duration.GetUInt64()} 毫秒")}",
            $"记录覆盖 {stats.GetProperty("coverage").GetString() ?? "无可用范围"}",
            $"完整性 {stats.GetProperty("completeness").GetString()}",
        });
    }

    private async void UsageGrantsExpanding(Expander sender, ExpanderExpandingEventArgs args) =>
        await ReadUsageGrantAsync(new("grant"));

    private async void RevokeUsageGrantClicked(object sender, RoutedEventArgs args)
    {
        if (dialogueCommandInFlight)
            return;
        HideUsageShare();
        BeginDialogueCommand();
        await ReadUsageGrantAsync(new("revoke"));
        dialogueRevision++;
        dialogueCommandInFlight = false;
        UpdateDialogueControls();
    }

    private int usageGrantRevision;

    private async Task ReadUsageGrantAsync(UsageShareRequest request)
    {
        var revision = ++usageGrantRevision;
        RevokeUsageGrantButton.IsEnabled = false;
        UsageGrantText.Text = "正在读取…";
        var result = await Task.Run(() => ResidentClient.ShareUsage(request));
        if (closing.IsCancellationRequested || revision != usageGrantRevision)
            return;
        var grant = result.Data?.UsageShare;
        UsageGrantText.Text = grant?.Status == "grant"
            ? grant.Description ?? (request.Action == "revoke" ? "授权已撤销。下次分享时会重新确认。" : "没有记住的统计发送授权。")
            : grant?.Notice ?? result.Error ?? "暂时无法读取统计发送授权。";
        RevokeUsageGrantButton.Visibility = Show(grant?.Description is not null || request.Action == "revoke" && grant?.Status != "grant");
        UpdateDialogueControls();
    }

    private void UpdateDialogueControls()
    {
        var input = DialogueInput.Text;
        var blocked = usageShareToken is not null || dialogueCommandInFlight || dialogueBusy;
        DialogueInput.IsReadOnly = dialogueSending || dialogueSend.WaitingForReply;
        SendDialogueButton.IsEnabled = dialogueSend.CanSend(input, blocked);
        QuickAskActions.Visibility = Show(string.IsNullOrWhiteSpace(input));
        RetryDialogueButton.IsEnabled = dialogueSend.CanRetry(input, blocked);
        DialogueSendFailureNotice.Message = dialogueSend.Failure ?? "";
        DialogueSendFailureNotice.IsOpen = dialogueSend.Failure is not null;
        ConfirmUsageShareButton.IsEnabled = usageShareToken is not null && dialogueConnected && !dialogueCommandInFlight && !dialogueBusy;
        RevokeUsageGrantButton.IsEnabled = !dialogueCommandInFlight;
        NewDialogueButton.IsEnabled = dialogueConnected && !dialogueCommandInFlight;
        InstalledCodexChoice.IsEnabled = dialogueConnected && !dialogueCommandInFlight;
        BundledCodexChoice.IsEnabled = dialogueConnected && !dialogueCommandInFlight;
        DeepSeekChoice.IsEnabled = dialogueConnected && !dialogueCommandInFlight;
        RecheckCodexButton.IsEnabled = dialogueConnected && !dialogueCommandInFlight && !dialogueBusy && !dialogueCheckingCodex;
        DialoguePreview.IsEnabled = dialogueConnected && !dialogueCommandInFlight;
    }

    private void BeginDialogueCommand()
    {
        dialogueCommandInFlight = true;
        dialogueRevision++;
        previewRevision++;
        DialoguePreview.IsExpanded = false;
        localDialogueError = null;
        UpdateDialogueControls();
    }

    private void EndDialogueCommand(DialogueReadResult result)
    {
        dialogueRevision++;
        dialogueCommandInFlight = false;
        RenderDialogue(result);
    }

    private async void SendDialogueClicked(object sender, RoutedEventArgs args) =>
        await SendQueryAsync(retry: false);

    private async void RetryDialogueClicked(object sender, RoutedEventArgs args) =>
        await SendQueryAsync(retry: true);

    private async void QuickAskClicked(object sender, RoutedEventArgs args)
    {
        if (sender is Button { Tag: string query } && string.IsNullOrWhiteSpace(DialogueInput.Text) &&
            !DialogueInput.IsReadOnly)
        {
            DialogueInput.Text = query;
            await SendQueryAsync(retry: false);
        }
    }

    private async Task SendQueryAsync(bool retry)
    {
        var draft = DialogueInput.Text;
        var blocked = closing.IsCancellationRequested || usageShareToken is not null ||
            dialogueCommandInFlight || dialogueBusy;
        if (!(retry ? dialogueSend.CanRetry(draft, blocked) : dialogueSend.CanSend(draft, blocked)))
            return;

        var expectedBackend = retry && dialogueSend.Backend is { } original ? original : dialoguePreference;
        if (expectedBackend is not ("installed_codex" or "bundled_codex" or "deep_seek"))
        {
            dialogueSend.Begin(null);
            dialogueSend.Reject(dialogueConnected
                ? "对话服务还没准备好。请查看服务检测结果，再点「重试发送」。"
                : "CyberSpine 后台还没连上，消息还没交给它。连上后可以重试。");
            UpdateDialogueControls();
            return;
        }

        dialogueSend.Begin(expectedBackend);
        dialogueSending = true;
        BeginDialogueCommand();
        ShowDialogueNotice(null, "正在把消息交给后台…");

        var result = await Task.Run(() => ResidentClient.SendDialogue(draft.Trim(), expectedBackend));
        if (closing.IsCancellationRequested)
            return;

        dialogueSending = false;
        dialogueSend.Accept(result.Data?.SendReply,
            result.Error ?? result.Data?.Notice ?? result.Data?.State?.StatusNotice);
        EndDialogueCommand(result);
    }

    private async void NewDialogueClicked(object sender, RoutedEventArgs args)
    {
        if (dialogueCommandInFlight || closing.IsCancellationRequested)
            return;

        HideUsageShare();
        BeginDialogueCommand();
        var result = await Task.Run(ResidentClient.ResetDialogue);
        if (!closing.IsCancellationRequested)
            EndDialogueCommand(result);
    }

    private async void BackendClicked(object sender, RoutedEventArgs args)
    {
        if (sender is not RadioButton { Tag: string backend })
            return;

        // The background confirms the active choice after it is saved.
        InstalledCodexChoice.IsChecked = dialoguePreference == "installed_codex";
        BundledCodexChoice.IsChecked = dialoguePreference == "bundled_codex";
        DeepSeekChoice.IsChecked = dialoguePreference == "deep_seek";
        if (!dialogueConnected)
        {
            ShowDialogueNotice("暂时连不上对话后台。请确认 CyberSpine 后台正在运行。");
            return;
        }
        if (backend != dialoguePreference || backend == "deep_seek")
            await SetDialogueBackendAsync(backend);
    }

    private async void RecheckCodexClicked(object sender, RoutedEventArgs args)
    {
        if (dialoguePreference is "installed_codex" or "bundled_codex")
            await SetDialogueBackendAsync(dialoguePreference);
    }

    private async Task SetDialogueBackendAsync(string backend)
    {
        if (!dialogueConnected || dialogueCommandInFlight || closing.IsCancellationRequested)
            return;

        HideUsageShare();
        BeginDialogueCommand();
        DialogueBackendInfo.Text = backend == dialoguePreference ? "正在检查对话服务…" : "正在切换对话服务…";
        var result = await Task.Run(() => ResidentClient.SetDialogueBackend(backend));
        if (!closing.IsCancellationRequested)
        {
            EndDialogueCommand(result);
            if (UsageGrantPanel.IsExpanded)
                await ReadUsageGrantAsync(new("grant"));
        }
    }

    private async void DialogueInputPreviewKeyDown(object sender, KeyRoutedEventArgs args)
    {
        if (args.Key != Windows.System.VirtualKey.Enter)
            return;
        var shift = InputKeyboardSource.GetKeyStateForCurrentThread(Windows.System.VirtualKey.Shift);
        if (shift.HasFlag(CoreVirtualKeyStates.Down))
            return;

        args.Handled = true;
        await SendQueryAsync(retry: false);
    }

    private void DialogueInputTextChanged(object sender, TextChangedEventArgs args) =>
        UpdateDialogueControls();

    private async void OpenJudgementReviewClicked(object sender, RoutedEventArgs args)
    {
        Navigation.SelectedItem = ReviewNavItem;
        await RefreshAsync();
    }

    private void RenderReviews(PendingReview[]? reviews, WorkspaceReceipt[]? receipts, string? submittedReviewId = null)
    {
        var nowMs = DateTimeOffset.UtcNow.ToUnixTimeMilliseconds();
        var rowsForReview = reviews?.Select(review => ReviewRow.Create(review, nowMs)).ToArray() ?? [];
        RenderWorkspaceSuggestions(rowsForReview);
        var cards = rowsForReview.Where(row => !row.IsHint).ToArray();
        var previousCards = ReviewCards.ItemsSource as ReviewRow[];
        if (reviews is not null && ReviewPage.Visibility == Visibility.Visible && previousCards is not null)
        {
            // The feed drops expired items. Leave the explanation visible for one refresh.
            var expired = previousCards.Where(card => !card.Expired
                && card.Review.ProposalId != submittedReviewId
                && ReviewRow.HasExpired(card.Review, nowMs)
                && !reviews.Any(review => review.ProposalId == card.Review.ProposalId));
            cards = [.. cards, .. expired.Select(card => ReviewRow.Create(card.Review, nowMs))];
        }
        if (previousCards is null || !previousCards.SequenceEqual(cards))
            ReviewCards.ItemsSource = cards;
        ReviewNotice.Visibility = Show(cards.Length == 0);
        ReviewNotice.Text = reviews is null ? "暂时无法读取待确认建议" : "没有待确认的建议";

        var rows = receipts?.Select(item => $"{Time(item.AtMs, true)}（北京时间） · {item.Text}").ToArray() ?? [];
        if (Receipts.ItemsSource is not string[] previous || !previous.SequenceEqual(rows))
            Receipts.ItemsSource = rows;
        ReceiptNotice.Visibility = Show(rows.Length == 0);
        ReceiptNotice.Text = receipts is null ? "暂时无法读取打开回执" : "还没有打开回执";
    }

    private void ShowReviewFeedback(string message, string? basis = null)
    {
        ReviewFeedback.Title = message;
        ReviewFeedback.Message = string.Empty;
        ReviewFeedback.ActionButton = null;
        if (basis is not null)
        {
            var details = new Button { Content = "查看原因" };
            details.Click += (_, _) =>
            {
                var show = ReviewFeedback.Message.Length == 0;
                ReviewFeedback.Message = show ? basis : string.Empty;
                details.Content = show ? "收起原因" : "查看原因";
            };
            ReviewFeedback.ActionButton = details;
        }
        ReviewFeedback.IsOpen = true;
    }

    private async void Navigate(NavigationView sender, NavigationViewSelectionChangedEventArgs args)
    {
        if (args.SelectedItem is not NavigationViewItem item)
            return;

        var overviewJudgement = pendingOverviewJudgement;
        Heading.Text = (string)item.Content;
        var isDialogue = item.Tag is "dialogue";
        DialoguePage.Visibility = Show(isDialogue);
        if (isDialogue && startup.Has(StartupStage.WindowShown) && !startup.Has(StartupStage.InputReady))
            QueueInputReady();
        ScheduleDialogueRead();
        Scroll.Visibility = Show(!isDialogue);
        HomePage.Visibility = Show(item.Tag is "home");
        HistoryPage.Visibility = Show(item.Tag is "history");
        if (item.Tag is not "history")
            pendingActivityDrill = null;
        JudgementPage.Visibility = Show(item.Tag is "judgements");
        if (item.Tag is not "judgements")
            pendingOverviewJudgement = null;
        ReviewPage.Visibility = Show(item.Tag is "reviews");
        var showPlugins = item.Tag is "plugins";
        PluginStore.Visibility = Show(showPlugins);
        PluginStore.SetActive(showPlugins);
        var showSettings = item.Tag is "settings";
        var showSummary = item.Tag is "daily-summary";
        Settings.Visibility = Show(showSettings);
        var showLogs = item.Tag is "logs";
        var showAbout = item.Tag is "about";
        LogPage.Visibility = Show(showLogs);
        AboutPage.Visibility = Show(showAbout);
        DailySummary.Visibility = Show(showSummary);
        UpdateConnectionVisibility();
        DailySummary.SetActive(showSummary);
        if (showLogs || showAbout)
        {
            Scroll.ChangeView(null, 0, null, true);
            await Task.WhenAll(Settings.SetActiveAsync(false), showLogs ? RefreshLogAsync() : RefreshAboutAsync());
            return;
        }
        if (!isDialogue)
            Scroll.ChangeView(null, 0, null, true);
        await Settings.SetActiveAsync(showSettings);
        if (isDialogue || item.Tag is "home" or "history")
            await RefreshUsageRecordingAsync();
        if (isDialogue)
            await RefreshDialogueAsync();
        if (item.Tag is "history" && HistoryPage.Visibility == Visibility.Visible)
            await ReadTodayAsync();
        if (item.Tag is "judgements")
        {
            await RefreshJudgementHistoryAsync();
            if (overviewJudgement is not null && ReferenceEquals(pendingOverviewJudgement, overviewJudgement))
            {
                pendingOverviewJudgement = null;
                if (!closing.IsCancellationRequested && selectedJudgementDay is null)
                    BringOverviewJudgementIntoView(overviewJudgement);
            }
        }
    }

    internal static string Time(long milliseconds, bool includeDate = false)
    {
        // The resident uses Beijing time for day boundaries.
        if (milliseconds is < -62135596800000 or > 253402271999999)
            return "时间不可用";
        return DateTimeOffset.FromUnixTimeMilliseconds(milliseconds).ToOffset(TimeSpan.FromHours(8))
            .ToString(includeDate ? "MM-dd HH:mm:ss" : "HH:mm:ss", CultureInfo.InvariantCulture);
    }

    internal static string Duration(ulong milliseconds)
    {
        var seconds = milliseconds / 1000;
        return seconds switch
        {
            0 when milliseconds != 0 => "不足 1 秒",
            < 60 => $"{seconds} 秒",
            < 3600 => $"{seconds / 60} 分 {seconds % 60} 秒",
            _ => $"{seconds / 3600} 小时 {seconds / 60 % 60} 分 {seconds % 60} 秒",
        };
    }

    private static Visibility Show(bool value) => value ? Visibility.Visible : Visibility.Collapsed;
}

internal sealed record ReviewRow(PendingReview Review, string Observed, string Reason, string Action,
    string Target, string Deadline, string Blocked, bool Expired)
{
    internal const string ExpiredMessage = "这条建议已失效，因为确认时间已到。";

    public bool CanDecide => Review.ActionKind == "open_workspace" && !Expired;
    public bool IsHint => Review.Details?.Proactivity is "quiet" or "active";
    public string SuggestionTitle => Review.TargetLabel is { Length: > 0 } label
        ? $"可以接着用「{label}」" : "可以接着用已登记的工作区";
    public bool CanApprove => CanDecide && !IsHint && Blocked.Length == 0;
    public Visibility ActionsVisibility => CanDecide ? Visibility.Visible : Visibility.Collapsed;
    public Visibility RejectVisibility => Review.Trial is null ? Visibility.Visible : Visibility.Collapsed;
    public Visibility BlockedVisibility => Blocked.Length == 0 ? Visibility.Collapsed : Visibility.Visible;

    internal static bool HasExpired(PendingReview review, long nowMs) =>
        review.Details is { } details && details.ExpiresAtMs <= nowMs;

    internal static ReviewRow Create(PendingReview review, long nowMs)
    {
        var target = review.Trial?.Path ?? review.TargetLabel;
        var isOpen = review.ActionKind == "open_workspace";
        var action = isOpen ? "准备用资源管理器打开文件夹" : "暂时无法说明这条建议会做什么";
        var targetText = string.IsNullOrEmpty(target) ? "暂时无法核对目标文件夹。" : $"目标是「{target}」。";
        var (observed, reason) = review.Details?.Reason switch
        {
            "unlock" => ("你刚解锁电脑。锁屏前，你在这个工作区关联的应用里连续停留了至少一分钟。",
                "帮你打开之前的工作区，方便接着做。"),
            "app_return" => ("你刚切回之前用过一段时间的应用。", "帮你打开对应的工作区，方便接着做。"),
            "foreground_activity" => ("你刚切换了应用。", "帮你打开已登记的工作区，方便找到文件。"),
            "model_advice" => ("你刚切换了应用。", "AI 建议帮你打开已登记的工作区，方便找到文件。"),
            "trial" => ("你点了「试一次打开文件夹」。", "这次是为了看看资源管理器能否打开这个文件夹。"),
            "dialogue_request" => ("你在对话里请我打开工作区。", "按你的请求打开已登记的工作区。"),
            _ => ("暂时无法说明是什么触发了这条建议。", "暂时无法读取建议理由。"),
        };
        var deadline = review.Details is { } details
            ? $"确认时间截至 {MainWindow.Time(details.ExpiresAtMs, true)}（北京时间）。"
            : "暂时无法读取确认截止时间。";
        var expired = HasExpired(review, nowMs);
        var blocked = review.ActionKind switch
        {
            _ when expired => ExpiredMessage,
            "open_workspace" when string.IsNullOrEmpty(target) => "核对目标文件夹后才能批准。",
            "open_workspace" when !review.ApproveEnabled || review.Details is null => "这条建议暂时不能批准。",
            "open_workspace" => string.Empty,
            _ => "这个版本暂时处理不了这条建议。",
        };
        return new(review, observed, reason, action, targetText, deadline, blocked, expired);
    }
}

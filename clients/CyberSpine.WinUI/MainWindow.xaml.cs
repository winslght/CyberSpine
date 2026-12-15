using Microsoft.UI.Dispatching;
using Microsoft.UI.Input;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using System.Globalization;
using Windows.UI.Core;

namespace CyberSpine.WinUI;

public sealed partial class MainWindow : Window
{
    private static readonly DialogueBackendOption[] BackendOptions =
    [
        new("自动（使用 DeepSeek）", "auto"),
        new("DeepSeek", "deepseek"),
        new("按需要查记录（试用）", "codex"),
    ];

    private readonly DispatcherQueueTimer timer;
    private readonly DispatcherQueueTimer dialogueTimer;
    private readonly CancellationTokenSource lifetime = new();
    private bool startingResident = true;
    private string? startupError;
    private readonly CancellationToken closing;
    private int failures;
    private bool refreshing;
    private bool dialogueRefreshing;
    private bool updatingFilter;
    private bool updatingBackend;
    private bool backendConnected;
    private bool dialogueBusy;
    private bool dialogueCommandInFlight;
    private bool dialogueConnected;
    private int dialogueRevision;
    private int previewRevision;
    private string? localDialogueError;
    private AppRow[] appRows = [];
    private string? staleSituation;
    private string? staleDraft;
    private string? staleWeekly;
    private PeriodRow[] periodRows = [];
    private DecisionRow[] decisionRows = [];
    private PendingReview? pendingReview;
    private DialogueMessageRow[] dialogueRows = [];

    public MainWindow()
    {
        InitializeComponent();
        AppWindow.Resize(new(1120, 790));
        closing = lifetime.Token;
        timer = DispatcherQueue.CreateTimer();
        timer.IsRepeating = false;
        timer.Tick += Poll;
        dialogueTimer = DispatcherQueue.CreateTimer();
        dialogueTimer.IsRepeating = false;
        dialogueTimer.Interval = TimeSpan.FromMilliseconds(350);
        dialogueTimer.Tick += PollDialogue;
        Closed += (_, _) =>
        {
            timer.Stop();
            dialogueTimer.Stop();
            lifetime.Cancel();
            lifetime.Dispose();
        };
        updatingBackend = true;
        BackendSelector.ItemsSource = BackendOptions;
        BackendSelector.SelectedIndex = 0;
        updatingBackend = false;
        Root.Loaded += OnLoaded;
        Navigation.SelectedItem = Navigation.MenuItems[0];
    }

    private async void OnLoaded(object sender, RoutedEventArgs args)
    {
        Root.Loaded -= OnLoaded;
        if (closing.IsCancellationRequested)
            return;

        Connection.Title = "正在连接或启动后台";
        RefreshButton.IsEnabled = false;
        startupError = await Task.Run(() => ResidentStartup.EnsureAvailableAsync(closing));
        if (closing.IsCancellationRequested)
            return;

        startingResident = false;
        if (startupError is not null)
        {
            Connection.Title = "后台未连接";
            Connection.Message = startupError;
            Connection.Severity = InfoBarSeverity.Warning;
            Settings.SetStartupError(startupError);
        }
        await RefreshAsync();
    }

    private async void Poll(DispatcherQueueTimer sender, object args) => await RefreshAsync();
    private async void PollDialogue(DispatcherQueueTimer sender, object args) => await RefreshDialogueAsync();
    private async void RefreshClicked(object sender, RoutedEventArgs args) => await RefreshAsync();

    private async void ApproveClicked(object sender, RoutedEventArgs args) => await SubmitAsync(ReviewDecision.Approve);
    private async void IgnoreClicked(object sender, RoutedEventArgs args) => await SubmitAsync(ReviewDecision.Ignore);
    private async void RejectClicked(object sender, RoutedEventArgs args) => await SubmitAsync(ReviewDecision.Reject);

    private Task SubmitAsync(ReviewDecision decision)
    {
        if (pendingReview is not { } review ||
            (decision == ReviewDecision.Approve && !CanApprove(review)) ||
            (decision == ReviewDecision.Reject && review.Trial is not null))
            return Task.CompletedTask;
        if (review.Details is { } details && details.ExpiresAtMs <= DateTimeOffset.UtcNow.ToUnixTimeMilliseconds())
        {
            ShowReviewFeedback("这条建议已过期。");
            return RefreshAsync();
        }
        return RefreshAsync(review, decision);
    }

    private async Task RefreshAsync(PendingReview? review = null, ReviewDecision decision = default)
    {
        if (startingResident || refreshing || closing.IsCancellationRequested)
            return;

        // One worker at a time. A closed window discards its last response.
        timer.Stop();
        refreshing = true;
        RefreshButton.IsEnabled = false;
        SetReviewButtons(false);
        try
        {
            if (review is not null)
            {
                ShowReviewFeedback("正在提交决定…");
                var window = decision == ReviewDecision.Approve
                    ? unchecked((ulong)WinRT.Interop.WindowNative.GetWindowHandle(this).ToInt64())
                    : 0;
                var reply = await Task.Run(() => ResidentClient.Decide(review.ProposalId, decision, window));
                if (closing.IsCancellationRequested)
                    return;
                ShowReviewFeedback(reply.Message, reply.Basis);
            }
            var snapshotTask = Task.Run(ResidentClient.Read);
            var revision = dialogueRevision;
            var dialogueTask = Task.Run(ResidentClient.ReadDialogue);
            await Task.WhenAll(snapshotTask, dialogueTask);
            if (closing.IsCancellationRequested)
                return;

            var result = await snapshotTask;
            if (result.Data is { Connected: true } && startupError is not null)
            {
                startupError = null;
                Settings.SetStartupError(null);
            }
            Render(startupError is null ? result : result with { Error = startupError });
            if (revision == dialogueRevision && !dialogueCommandInFlight)
                RenderDialogue(await dialogueTask);
            failures = result.Data is { Connected: true } ? 0 : Math.Min(failures + 1, 3);
        }
        finally
        {
            refreshing = false;
            if (!closing.IsCancellationRequested)
            {
                RefreshButton.IsEnabled = true;
                SetReviewButtons(true);
                timer.Interval = TimeSpan.FromSeconds(failures switch { 0 => 5, 1 => 8, 2 => 16, _ => 30 });
                timer.Start();
            }
        }
    }

    private async Task RefreshDialogueAsync()
    {
        if (dialogueRefreshing || closing.IsCancellationRequested)
            return;

        dialogueTimer.Stop();
        dialogueRefreshing = true;
        try
        {
            var revision = dialogueRevision;
            var result = await Task.Run(ResidentClient.ReadDialogue);
            if (!closing.IsCancellationRequested && revision == dialogueRevision && !dialogueCommandInFlight)
                RenderDialogue(result);
        }
        finally
        {
            dialogueRefreshing = false;
            if (!closing.IsCancellationRequested && dialogueBusy)
                dialogueTimer.Start();
        }
    }

    private void Render(ReadResult result)
    {
        var data = result.Data;
        var connected = data is { Connected: true };
        backendConnected = connected;
        var partial = connected && (data!.Live is null || data.History is null || data.Judgements is null);
        var title = connected ? partial ? "后台已连接，部分数据暂不可用" : "后台已连接" : "后台未连接";
        var message = result.Error ?? (connected ? "" : "请确认后台正在运行。客户端会自动重连。");
        if (Connection.Title != title)
            Connection.Title = title;
        if (Connection.Message != message)
            Connection.Message = message;
        Connection.Severity = connected && !partial ? InfoBarSeverity.Success : InfoBarSeverity.Warning;

        var live = data?.Live;
        var foreground = live is { Recording: "running", Enabled: true } ? live.Foreground : null;
        CurrentApp.Text = foreground?.App ?? (live switch
        {
            { Recording: "pausing" } => "正在暂停",
            { Recording: "paused" } => "记录已暂停",
            { Recording: "running", Enabled: false } => "前台记录未开启",
            { Recording: "running" } => "暂未读到前台应用",
            _ => "前台状态不可用",
        });
        CurrentDetail.Text = foreground is null ? "" :
            $"已记录 {Duration(foreground.DurationMs)} · 自 {Time(foreground.StartedMs)} 起 · 更新于 {Time(foreground.ObservedMs)}（北京时间）";
        RenderOverviewCards(data?.OverviewCards, data?.Rules is { Length: > 0 });

        RenderHistory(data?.History);
        RenderJudgements(data?.Judgements, data?.Rules ?? []);
        RenderReviews(data?.Reviews, data?.Receipts);
        UpdateDialogueControls();
    }

    private void RenderDialogue(DialogueReadResult result)
    {
        var reply = result.Data;
        var state = reply?.State;
        dialogueConnected = reply is { Connected: true } && state is not null;
        if (reply?.SendReply is not null || (state is null && reply?.Notice is not null))
            localDialogueError = reply?.Notice;
        if (reply is not { Connected: true } || state is null)
        {
            dialogueBusy = false;
            dialogueTimer.Stop();
            DialogueBackendInfo.Text = "发往哪里：暂时无法确认";
            DialoguePreview.IsExpanded = false;
            var offlineNotice = result.Error ?? reply?.Notice ?? "暂时无法连接后台对话服务。";
            DialogueNotice.Title = offlineNotice;
            DialogueNotice.Severity = InfoBarSeverity.Warning;
            DialogueNotice.IsOpen = true;
            UpdateDialogueControls();
            return;
        }

        var matchedOption = BackendOptions.FirstOrDefault(o => o.Value == state.Preference) ?? BackendOptions[0];
        if (!Equals(BackendSelector.SelectedItem, matchedOption))
        {
            updatingBackend = true;
            BackendSelector.SelectedItem = matchedOption;
            updatingBackend = false;
        }

        var destination = Destination(state.ActiveBackend);
        if (DialogueBackendInfo.Text != destination)
            DialoguePreview.IsExpanded = false;
        DialogueBackendInfo.Text = destination;

        var previousLastId = dialogueRows.LastOrDefault()?.Id ?? 0;
        var rows = state.Messages
            .Select(m => new DialogueMessageRow(m.Id, m.AtMs, m.Role, m.Text, m.Backend))
            .ToArray();
        if (!dialogueRows.SequenceEqual(rows))
        {
            dialogueRows = rows;
            DialogueMessages.ItemsSource = rows;
            DialogueEmptyState.Visibility = Show(rows.Length == 0);
            var newLastId = rows.LastOrDefault()?.Id ?? 0;
            if (newLastId != previousLastId && rows.Length > 0)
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
        }
        else
        {
            DialogueEmptyState.Visibility = Show(rows.Length == 0);
        }

        dialogueBusy = state.Busy;
        if (dialogueBusy)
        {
            if (!dialogueTimer.IsRunning)
                dialogueTimer.Start();
        }
        else
        {
            dialogueTimer.Stop();
        }

        var notice = localDialogueError ?? reply.Notice ?? state.StatusNotice;
        if (dialogueBusy)
        {
            DialogueNotice.Title = notice ?? "正在处理这次对话…";
            DialogueNotice.Severity = InfoBarSeverity.Informational;
            DialogueNotice.IsOpen = true;
        }
        else if (!string.IsNullOrEmpty(notice))
        {
            DialogueNotice.Title = notice;
            DialogueNotice.Severity = InfoBarSeverity.Warning;
            DialogueNotice.IsOpen = true;
        }
        else
        {
            DialogueNotice.IsOpen = false;
        }

        UpdateDialogueControls();
    }

    private static string Destination(string? backend) => backend switch
    {
        "deepseek" => "发往 DeepSeek 云端（api.deepseek.com）",
        "codex" => "发往查记录模式配置的模型服务（由本机转交）",
        _ => "当前没有可用的对话服务",
    };

    private async void DialogueDetailsExpanding(Expander sender, ExpanderExpandingEventArgs args)
    {
        var messageId = sender.Tag is ulong id ? id : (ulong?)null;
        var preview = messageId is null;
        var text = preview ? DialoguePreviewText : (TextBlock)sender.Content;
        var revision = preview ? ++previewRevision : 0;
        text.Text = "正在读取…";
        var result = await Task.Run(() => ResidentClient.ReadDialogueDetails(messageId));
        if (closing.IsCancellationRequested || !sender.IsExpanded || (preview && revision != previewRevision))
            return;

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
            "preview" => "发送时会重新读取记录并检查内容。",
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
        if (details.Backend == "codex" && (details.Delivery is "preview" or "answered" or "unconfirmed"))
            lines.Add("同一段对话可能会沿用之前已发送的内容。");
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

    private void UpdateDialogueControls()
    {
        var hasText = !string.IsNullOrWhiteSpace(DialogueInput.Text);
        SendDialogueButton.IsEnabled = dialogueConnected && !dialogueCommandInFlight && !dialogueBusy && hasText;
        NewDialogueButton.IsEnabled = dialogueConnected && !dialogueCommandInFlight;
        BackendSelector.IsEnabled = dialogueConnected && !dialogueCommandInFlight;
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
        await SendQueryAsync(DialogueInput.Text, clearInput: true);

    private async void QuickAskClicked(object sender, RoutedEventArgs args)
    {
        if (sender is Button { Tag: string query })
            await SendQueryAsync(query, clearInput: false);
    }

    private async Task SendQueryAsync(string rawQuery, bool clearInput)
    {
        var query = rawQuery.Trim();
        if (string.IsNullOrEmpty(query) || dialogueBusy || dialogueCommandInFlight ||
            !dialogueConnected || closing.IsCancellationRequested)
            return;

        BeginDialogueCommand();
        if (clearInput)
            DialogueInput.Text = "";

        var result = await Task.Run(() => ResidentClient.SendDialogue(query));
        if (closing.IsCancellationRequested)
            return;

        if (result.Error is not null && clearInput && string.IsNullOrEmpty(DialogueInput.Text))
            DialogueInput.Text = query;
        EndDialogueCommand(result);
    }

    private async void NewDialogueClicked(object sender, RoutedEventArgs args)
    {
        if (dialogueCommandInFlight || closing.IsCancellationRequested)
            return;

        BeginDialogueCommand();
        var result = await Task.Run(ResidentClient.ResetDialogue);
        if (!closing.IsCancellationRequested)
            EndDialogueCommand(result);
    }

    private async void BackendChanged(object sender, SelectionChangedEventArgs args)
    {
        if (updatingBackend || dialogueCommandInFlight || closing.IsCancellationRequested)
            return;
        if (BackendSelector.SelectedItem is not DialogueBackendOption option)
            return;

        BeginDialogueCommand();
        DialogueBackendInfo.Text = "正在切换对话服务…";
        var result = await Task.Run(() => ResidentClient.SetDialogueBackend(option.Value));
        if (!closing.IsCancellationRequested)
            EndDialogueCommand(result);
    }

    private async void DialogueInputPreviewKeyDown(object sender, KeyRoutedEventArgs args)
    {
        if (args.Key != Windows.System.VirtualKey.Enter)
            return;
        var shift = InputKeyboardSource.GetKeyStateForCurrentThread(Windows.System.VirtualKey.Shift);
        if (shift.HasFlag(CoreVirtualKeyStates.Down))
            return;

        args.Handled = true;
        await SendQueryAsync(DialogueInput.Text, clearInput: true);
    }

    private void DialogueInputTextChanged(object sender, TextChangedEventArgs args) =>
        UpdateDialogueControls();

    private void RenderOverviewCards(OverviewCards? cards, bool hasRules)
    {
        const string unavailable = "暂时读不到后台记录。";
        staleSituation = cards?.Situation.StaleText ?? staleSituation;
        staleDraft = cards?.Draft.StaleText ?? staleDraft;
        staleWeekly = cards?.Weekly.StaleText ?? staleWeekly;

        SituationLine.Text = cards?.Situation.Text ?? staleSituation ?? unavailable;
        DraftLine.Text = cards?.Draft.Text ?? staleDraft ?? unavailable;
        WeeklyLine.Text = cards?.Weekly.Text ?? staleWeekly ?? unavailable;
        SituationRecords.Visibility = Show(hasRules);

        var days = cards?.Days ?? [];
        WeeklyDays.Text = string.Join("\n", days);
        WeeklyBreakdown.Visibility = Show(days.Length > 0);
    }

    private void SituationRecordsClicked(object sender, RoutedEventArgs args) =>
        Navigation.SelectedItem = JudgementNavItem;

    private void RenderHistory(History? history)
    {
        TodayTotal.Text = history switch
        {
            null => "今日活动暂不可用",
            { TotalMs: null, Apps.Length: 0 } => "今天还没有可统计的前台应用时段",
            { TotalMs: null } => "应用累计时长暂不可用",
            _ => $"已记录 {Duration(history.TotalMs!.Value)} · 条形表示占已记录前台应用用时的比例",
        };
        if (history is { MoreApps: true } or { Apps.Length: > 6 })
            TodayTotal.Text += " · 仅显示用时较长的应用";

        var rows = history?.Apps.Select(app =>
        {
            var percent = history.TotalMs is > 0 ? Math.Min(100, 100.0 * app.DurationMs / history.TotalMs.Value) : 0;
            return new AppRow(app.App, Duration(app.DurationMs), percent, $"占比 {percent:0.#}%");
        }).ToArray() ?? [];
        if (!appRows.SequenceEqual(rows))
        {
            appRows = rows;
            Apps.ItemsSource = rows.Take(6).ToArray();
        }

        HistoryNotice.Text = history is null ? "活动记录暂不可用" :
            $"今日累计 · 前台应用 {DurationOrUnavailable(history.TotalMs)} · 锁屏 {DurationOrUnavailable(history.LockedMs)} · 未归类 {DurationOrUnavailable(history.UnassignedMs)}";
        var periods = history is null ? [] : history.Recent
            .Select(segment => ToPeriod(segment, segment.App is null ? PeriodKind.Locked : PeriodKind.App))
            .Concat(history.RecentUnassigned.Select(segment => ToPeriod(segment, PeriodKind.Unknown)))
            .OrderByDescending(row => row.StartMs).ToArray();

        var options = new[] { new FilterOption("全部时段", null) }
            .Concat(rows.Select(row => new FilterOption(row.Name, row.Name)))
            .Concat(periods.Where(row => row.Kind == PeriodKind.App)
                .Select(row => new FilterOption(row.Name, row.Name))).Distinct().ToArray();
        if (Filter.ItemsSource is not FilterOption[] oldOptions || !oldOptions.SequenceEqual(options))
        {
            var selected = Filter.SelectedItem as FilterOption;
            updatingFilter = true;
            Filter.ItemsSource = options;
            Filter.SelectedItem = options.Contains(selected) ? selected : options[0];
            updatingFilter = false;
        }

        periodRows = periods;
        RenderPeriods();
    }

    private void RenderPeriods()
    {
        var app = (Filter.SelectedItem as FilterOption)?.App;
        var visible = app is null ? periodRows :
            periodRows.Where(row => row.Kind == PeriodKind.App && row.Name == app).ToArray();
        if (Periods.ItemsSource is not PeriodRow[] current || !current.SequenceEqual(visible))
            Periods.ItemsSource = visible;
        PeriodEmpty.Text = visible.Length == 0 ? "没有可显示的最近时段" : "";
        PeriodEmpty.Visibility = visible.Length == 0 ? Visibility.Visible : Visibility.Collapsed;
    }

    private void RenderJudgements(Judgement[]? judgements, Rule[] rules)
    {
        var rows = (judgements ?? []).Select(item => new DecisionRow(item.AtMs, "应用切换判断",
                item.Observed, item.Assessment, item.Suggestion))
            .Concat(rules.Select(item => new DecisionRow(item.AtMs, "本机规则",
                "", item.Assessment, null)))
            .OrderByDescending(item => item.AtMs).ToArray();
        if (!decisionRows.SequenceEqual(rows))
        {
            decisionRows = rows;
            Decisions.ItemsSource = rows;
            LatestDecision.Content = rows.FirstOrDefault();
        }
        JudgementNotice.Text = judgements is null ? "应用切换判断暂不可用" :
            rows.Length == 0 ? "后台还没有提供判断记录" : "最近的判断 · 北京时间";
        LatestEmpty.Text = rows.Length == 0 ? JudgementNotice.Text : "";
        LatestEmpty.Visibility = rows.Length == 0 ? Visibility.Visible : Visibility.Collapsed;
        LatestDecision.Visibility = rows.Length > 0 ? Visibility.Visible : Visibility.Collapsed;
    }

    private void RenderReviews(PendingReview[]? reviews, WorkspaceReceipt[]? receipts)
    {
        // The resident keeps one current workspace suggestion.
        pendingReview = reviews is [{ ActionKind: "open_workspace" } item] ? item : null;
        ReviewCard.Visibility = Show(pendingReview is not null);
        ReviewNotice.Visibility = Show(pendingReview is null);
        ReviewNotice.Text = reviews is [] ? "没有待确认的建议" : "暂时无法读取待确认建议";
        if (pendingReview is { } review)
        {
            var target = review.Trial?.Path ?? review.TargetLabel;
            ReviewTitle.Text = target is null ? "打开工作区" : $"打开工作区「{target}」";
            ReviewReason.Text = review.Details?.Reason switch
            {
                "unlock" => "锁屏前，你在这个工作区关联的应用里连续停留了至少一分钟。",
                "app_return" => "你刚切回之前用过一段时间的应用，可以接着用这个工作区。",
                "foreground_activity" => "你刚切换了应用，后台建议打开已登记的工作区。",
                "model_advice" => "AI 根据刚才的应用切换，建议打开已登记的工作区。",
                "trial" => "你发起了试用，可以确认资源管理器能否打开这个文件夹。",
                _ => "暂时无法读取建议原因。",
            };
            ReviewDeadline.Text = review.Details is { } details
                ? $"{Time(details.ExpiresAtMs, true)} 到期（北京时间）" : "暂时无法读取到期时间";
            ReviewBlocked.Text = target is null ? "无法核对要打开的文件夹。" : "后台暂时不允许打开这个工作区。";
            ReviewBlocked.Visibility = Show(!CanApprove(review));
            RejectButton.Visibility = Show(review.Trial is null);
        }

        var rows = receipts?.Select(item => $"{Time(item.AtMs, true)}（北京时间） · {item.Text}").ToArray() ?? [];
        if (Receipts.ItemsSource is not string[] previous || !previous.SequenceEqual(rows))
            Receipts.ItemsSource = rows;
        ReceiptNotice.Visibility = Show(rows.Length == 0);
        ReceiptNotice.Text = receipts is null ? "暂时无法读取打开记录" : "还没有打开记录";
    }

    private static bool CanApprove(PendingReview review) =>
        review.ApproveEnabled && (review.Trial?.Path ?? review.TargetLabel) is { Length: > 0 }
        && review.Details is not null;

    private void SetReviewButtons(bool ready)
    {
        ApproveButton.IsEnabled = ready && pendingReview is { } review && CanApprove(review);
        IgnoreButton.IsEnabled = RejectButton.IsEnabled = ready && pendingReview is not null;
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

        Heading.Text = (string)item.Content;
        var isDialogue = item.Tag is "dialogue";
        DialoguePage.Visibility = Show(isDialogue);
        Scroll.Visibility = Show(!isDialogue);
        HomePage.Visibility = Show(item.Tag is "home");
        HistoryPage.Visibility = Show(item.Tag is "history");
        JudgementPage.Visibility = Show(item.Tag is "judgements");
        ReviewPage.Visibility = Show(item.Tag is "reviews");
        var showSettings = item.Tag is "settings";
        Settings.Visibility = Show(showSettings);
        var showLogs = item.Tag is "logs";
        var showAbout = item.Tag is "about";
        LogPage.Visibility = Show(showLogs);
        AboutPage.Visibility = Show(showAbout);
        Connection.Visibility = RefreshButton.Visibility = Show(!showSettings && !showLogs && !showAbout);
        if (showLogs || showAbout)
        {
            Scroll.ChangeView(null, 0, null, true);
            await Task.WhenAll(Settings.SetActiveAsync(false), showLogs ? RefreshLogAsync() : RefreshAboutAsync());
            return;
        }
        if (!isDialogue)
            Scroll.ChangeView(null, 0, null, true);
        await Settings.SetActiveAsync(showSettings);
    }

    private void AppClicked(object sender, ItemClickEventArgs args)
    {
        if (args.ClickedItem is AppRow row && Filter.ItemsSource is FilterOption[] options)
        {
            Filter.SelectedItem = options.FirstOrDefault(option => option.App == row.Name);
            Navigation.SelectedItem = HistoryNavItem;
        }
    }

    private void FilterChanged(object sender, SelectionChangedEventArgs args)
    {
        if (!updatingFilter)
            RenderPeriods();
    }

    private static PeriodRow ToPeriod(Segment item, PeriodKind kind)
    {
        var end = (long)Int128.Min(long.MaxValue, (Int128)item.StartMs + item.DurationMs);
        return new(item.StartMs, kind, kind switch
        {
            PeriodKind.Locked => "锁屏",
            PeriodKind.Unknown => "未归类",
            _ => item.App!,
        }, $"{Time(item.StartMs)} – {Time(end)}", Duration(item.DurationMs));
    }

    internal static string Time(long milliseconds, bool includeDate = false)
    {
        // Backend day boundaries and GPUI both use Beijing time.
        if (milliseconds is < -62135596800000 or > 253402271999999)
            return "时间不可用";
        return DateTimeOffset.FromUnixTimeMilliseconds(milliseconds).ToOffset(TimeSpan.FromHours(8))
            .ToString(includeDate ? "MM-dd HH:mm:ss" : "HH:mm:ss", CultureInfo.InvariantCulture);
    }

    private static string DurationOrUnavailable(ulong? milliseconds) =>
        milliseconds is ulong value ? Duration(value) : "暂无统计";

    private static string Duration(ulong milliseconds)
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

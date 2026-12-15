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
        new("自动（优先 DeepSeek）", "auto"),
        new("DeepSeek", "deepseek"),
        new("本地 Codex", "codex"),
    ];

    private readonly DispatcherQueueTimer timer;
    private readonly DispatcherQueueTimer dialogueTimer;
    private readonly CancellationTokenSource lifetime = new();
    private readonly CancellationToken closing;
    private int failures;
    private bool refreshing;
    private bool dialogueRefreshing;
    private bool updatingFilter;
    private bool updatingBackend;
    private bool backendConnected;
    private bool dialogueBusy;
    private string? localDialogueError;
    private AppRow[] appRows = [];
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
        if (refreshing || closing.IsCancellationRequested)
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
            var dialogueTask = Task.Run(ResidentClient.ReadDialogue);
            await Task.WhenAll(snapshotTask, dialogueTask);
            if (closing.IsCancellationRequested)
                return;

            var result = await snapshotTask;
            Render(result);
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
            var result = await Task.Run(ResidentClient.ReadDialogue);
            if (!closing.IsCancellationRequested)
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

        RenderHistory(data?.History);
        RenderJudgements(data?.Judgements, data?.Rules ?? []);
        RenderReviews(data?.Reviews, data?.Receipts);
        UpdateDialogueControls();
    }

    private void RenderDialogue(DialogueReadResult result)
    {
        var reply = result.Data;
        var state = reply?.State;
        if (reply is not { Connected: true } || state is null)
        {
            dialogueBusy = false;
            dialogueTimer.Stop();
            DialogueBackendInfo.Text = "后台未连接";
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

        DialogueBackendInfo.Text = state.ActiveBackend switch
        {
            "deepseek" => "当前使用：DeepSeek",
            "codex" => "当前使用：本地 Codex",
            _ => "当前没有可用的对话模型",
        };

        var previousLastId = dialogueRows.LastOrDefault()?.Id ?? 0;
        var rows = state.Messages
            .Select(m => new DialogueMessageRow(m.Id, m.AtMs, m.Role, m.Text, m.Backend, m.ContextUsed))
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
            localDialogueError = null;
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
            DialogueNotice.Title = "CyberSpine 正在结合你的今天记录思考…";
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

    private void UpdateDialogueControls()
    {
        var hasText = !string.IsNullOrWhiteSpace(DialogueInput.Text);
        SendDialogueButton.IsEnabled = backendConnected && !dialogueBusy && hasText;
        NewDialogueButton.IsEnabled = backendConnected;
        BackendSelector.IsEnabled = backendConnected;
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
        if (string.IsNullOrEmpty(query) || dialogueBusy || closing.IsCancellationRequested)
            return;

        localDialogueError = null;
        dialogueBusy = true;
        UpdateDialogueControls();
        if (clearInput)
            DialogueInput.Text = "";

        var result = await Task.Run(() => ResidentClient.SendDialogue(query));
        if (closing.IsCancellationRequested)
            return;

        if (result.Error is not null)
        {
            localDialogueError = result.Error;
            dialogueBusy = false;
            if (clearInput && string.IsNullOrEmpty(DialogueInput.Text))
                DialogueInput.Text = query;
            DialogueNotice.Title = result.Error;
            DialogueNotice.Severity = InfoBarSeverity.Warning;
            DialogueNotice.IsOpen = true;
            UpdateDialogueControls();
            return;
        }

        RenderDialogue(result);
    }

    private async void NewDialogueClicked(object sender, RoutedEventArgs args)
    {
        if (closing.IsCancellationRequested)
            return;

        localDialogueError = null;
        NewDialogueButton.IsEnabled = false;
        try
        {
            var result = await Task.Run(ResidentClient.ResetDialogue);
            if (!closing.IsCancellationRequested)
                RenderDialogue(result);
        }
        finally
        {
            if (!closing.IsCancellationRequested)
                UpdateDialogueControls();
        }
    }

    private async void BackendChanged(object sender, SelectionChangedEventArgs args)
    {
        if (updatingBackend || closing.IsCancellationRequested)
            return;
        if (BackendSelector.SelectedItem is not DialogueBackendOption option)
            return;

        localDialogueError = null;
        var result = await Task.Run(() => ResidentClient.SetDialogueBackend(option.Value));
        if (!closing.IsCancellationRequested)
            RenderDialogue(result);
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
        Connection.Visibility = RefreshButton.Visibility = Show(!showSettings);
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

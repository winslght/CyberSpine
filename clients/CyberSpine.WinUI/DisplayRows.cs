using Microsoft.UI.Xaml;
using System.ComponentModel;

namespace CyberSpine.WinUI;

internal sealed record DecisionRow(long AtMs, string Source, string Observed, string Assessment, string? Suggestion)
{
    public string Title => $"{MainWindow.Time(AtMs, includeDate: true)} · {Source}";
    public string Facts => $"观察 · {Observed}";
    public Visibility FactsVisibility => Observed.Length == 0 ? Visibility.Collapsed : Visibility.Visible;
    public Visibility SuggestionVisibility => Suggestion is null ? Visibility.Collapsed : Visibility.Visible;
}

internal sealed record JudgementCard(DecisionRow Row, Judgement? Judgement)
{
    private const string ResultsOnly = "后台只保存了结果，没有保存判断过程。";

    public string Title => Row.Title;
    public string SourceLine => $"来源：{Source}";
    public string HeaderResult => Judgement?.Result ?? Row.Assessment;
    public string SeenLine => $"当时看到：{Seen}";
    public string ResultLine => $"怎么处理：{HeaderResult}";
    public string ReasonLine => $"为什么：{Reason}";

    private string Source => Judgement switch
    {
        null => "本机规则",
        _ when GateReason is not null => "本机规则",
        { Evidence.Local: "quiet" or "escalate" } => "模型建议",
        { Evidence.Local: "not_run" or "pending" or "failed" } => "只记录未建议",
        _ => "未记录",
    };

    private string Seen => Judgement switch
    {
        null => "后台没有保存当时的读数。",
        { Evidence.ObservationCoverage: "none" } => "只记下了应用切换，后台没有保存当时的具体读数。",
        { Evidence.ObservationCoverage: "partial" } when !string.IsNullOrWhiteSpace(Row.Observed) =>
            $"{Row.Observed}。其余读数未保存。",
        _ => string.IsNullOrWhiteSpace(Row.Observed) ? "后台没有提供当时的观察信息。" : Row.Observed,
    };

    private string? GateReason => Judgement?.Block switch
    {
        "quiet_hours" => "当时是免打扰时段。",
        "session" => "当时无法确认桌面已解锁。",
        "approval" => "本轮缺少有效授权，或授权时的情况已变化。",
        "cooldown" => "上次拒绝后还在暂停询问的时间内。",
        "context" => "当时的情况不满足继续判断的条件，后台没有保存具体是哪项条件。",
        _ when Judgement is { Evidence.Local: "not_run", Outcome: "offline" } => "当时没有可用网络。",
        _ => null,
    };

    private string Reason => Judgement switch
    {
        null => ResultsOnly,
        _ when GateReason is { } reason => reason,
        { Evidence: null } => "当前版本没有提供这条记录的判断过程。",
        { Evidence.Local: "not_run" } => "后台没有保存这轮未开始判断的具体原因。",
        { Evidence.Local: "pending" } => "后台没有保存后续判断过程。",
        { Evidence.Local: "failed" } => "第一轮模型判断未完成。后台没有保存进一步的原因。",
        { Evidence.Local: "quiet" } => "后台只保存了结果，没有保存模型为什么建议暂不打扰。",
        { Evidence: { Local: "escalate" } evidence } => $"第一轮模型建议再核对一次。{FollowUp(evidence.TopCalled)}",
        _ => "后台没有提供这条记录的判断过程。",
    };

    private static string FollowUp(bool? called) => called switch
    {
        true => "后台发出了第二轮模型请求，但没有保存模型的理由。",
        false => "后台没有发出第二轮模型请求，也没有保存第一轮模型的理由。",
        null => "后台没有保存是否发出第二轮模型请求，也没有保存第一轮模型的理由。",
    };

    public Visibility ReviewLinkVisibility => Judgement?.SentToReview == true ? Visibility.Visible : Visibility.Collapsed;
    public bool IsExpanded { get; set; }

    internal bool SameJudgement(JudgementCard other) =>
        Judgement?.Id is { } id
            ? id == other.Judgement?.Id
            : other.Judgement?.Id is null && Row.AtMs == other.Row.AtMs && Row.Source == other.Row.Source;
}

internal sealed class DialogueBackendOption(string label, string value) : INotifyPropertyChanged
{
    public string Label { get; } = label;
    public string Value { get; } = value;
    public string? Notice { get; private set; }
    public Visibility NoticeVisibility => Notice is null ? Visibility.Collapsed : Visibility.Visible;
    public event PropertyChangedEventHandler? PropertyChanged;

    internal void SetNotice(string? notice)
    {
        if (Notice == notice)
            return;
        Notice = notice;
        PropertyChanged?.Invoke(this, new(nameof(Notice)));
        PropertyChanged?.Invoke(this, new(nameof(NoticeVisibility)));
    }
}

internal sealed record DialogueMessageRow(ulong Id, long AtMs, string Role, string Text,
    string? Backend, bool IsProcess = false, ulong? RecordMessageId = null, bool OpenConfirmation = false,
    bool OpenReceipts = false)
{
    public string Header => Role switch
    {
        "user" => $"你 · {MainWindow.Time(AtMs)}",
        "assistant" => $"{BackendLabel(Backend)} · {MainWindow.Time(AtMs)}",
        _ => $"提示 · {MainWindow.Time(AtMs)}",
    };

    public FrameworkElement? Body => IsProcess ? null : DialogueMessageBody.Create(Text, Role == "assistant");

    public Visibility BubbleVisibility => IsProcess ? Visibility.Collapsed : Visibility.Visible;
    public Visibility ProcessVisibility => IsProcess ? Visibility.Visible : Visibility.Collapsed;
    public Visibility ConfirmationVisibility => OpenConfirmation ? Visibility.Visible : Visibility.Collapsed;
    public Visibility ReceiptsVisibility => OpenReceipts ? Visibility.Visible : Visibility.Collapsed;
    public Visibility RecordVisibility => RecordMessageId.HasValue ? Visibility.Visible : Visibility.Collapsed;

    public Visibility DetailsVisibility => Role == "user" ? Visibility.Visible : Visibility.Collapsed;

    public HorizontalAlignment BubbleAlignment => Role switch
    {
        "user" => HorizontalAlignment.Right,
        "assistant" => HorizontalAlignment.Left,
        _ => HorizontalAlignment.Stretch,
    };

    public Thickness BubbleMargin => Role switch
    {
        "user" => new(96, 0, 0, 10),
        "assistant" => new(0, 0, 96, 10),
        _ => new(0, 0, 0, 10),
    };

    private static string BackendLabel(string? backend) => backend switch
    {
        "deep_seek" => "CyberSpine（DeepSeek）",
        "codex" => "CyberSpine",
        _ => "CyberSpine",
    };
}

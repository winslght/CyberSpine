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
    public string Title => Row.Title;
    public string HeaderResult => Judgement?.Result ?? Row.Assessment;
    public string SeenLine => $"当时看到：{(Row.Observed.Length == 0 ? "这条记录没有保存当时看到的信息。" : Row.Observed)}";
    public string ResultLine => $"怎么处理：{HeaderResult}";
    public string ReasonLine => $"为什么：{Reason}";
    private string Reason => Judgement switch
    {
        { Outcome: "card_pending" or "review_advised" or "card_unavailable" } =>
            "你刚切换了应用，本机判断需要再核对，云端建议先问你再打开已登记的工作区。",
        { Suggestion: { } suggestion } => $"{Row.Assessment} {suggestion}。",
        not null => Row.Assessment,
        _ => "这条规则记录只保存了判断结果。",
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

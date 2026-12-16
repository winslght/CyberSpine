using Microsoft.UI.Xaml;

namespace CyberSpine.WinUI;

internal sealed record DecisionRow(long AtMs, string Source, string Observed, string Assessment, string? Suggestion)
{
    public string Title => $"{MainWindow.Time(AtMs, includeDate: true)} · {Source}";
    public string Facts => $"观察 · {Observed}";
    public Visibility FactsVisibility => Observed.Length == 0 ? Visibility.Collapsed : Visibility.Visible;
    public Visibility SuggestionVisibility => Suggestion is null ? Visibility.Collapsed : Visibility.Visible;
}

internal sealed record DialogueBackendOption(string Label, string Value);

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
        "deepseek" => "CyberSpine（DeepSeek）",
        "codex" => "CyberSpine",
        _ => "CyberSpine",
    };
}

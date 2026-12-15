using Microsoft.UI.Xaml;

namespace CyberSpine.WinUI;

internal enum PeriodKind { App, Locked, Unknown }
internal sealed record FilterOption(string Label, string? App);
internal sealed record AppRow(string Name, string Duration, double Percent, string Share);
internal sealed record PeriodRow(long StartMs, PeriodKind Kind, string Name, string Range, string Duration);

internal sealed record DecisionRow(long AtMs, string Source, string Observed, string Assessment, string? Suggestion)
{
    public string Title => $"{MainWindow.Time(AtMs, includeDate: true)} · {Source}";
    public string Facts => $"观察 · {Observed}";
    public Visibility FactsVisibility => Observed.Length == 0 ? Visibility.Collapsed : Visibility.Visible;
    public Visibility SuggestionVisibility => Suggestion is null ? Visibility.Collapsed : Visibility.Visible;
}

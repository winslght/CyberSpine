using Microsoft.UI.Xaml;

namespace CyberSpine.WinUI;

public sealed partial class MainWindow
{
    private int suggestionRevision;
    private string? viewedPreparedSuggestion;

    private async void OnProactivitySaved()
    {
        suggestionRevision++;
        RenderWorkspaceSuggestions([]);
        if (ReviewCards.ItemsSource is ReviewRow[] cards)
            ReviewCards.ItemsSource = cards.Where(row => row.Review.Details?.Proactivity is null).ToArray();
        await RefreshAsync();
    }

    private PendingReview[]? FilterStaleSuggestions(PendingReview[]? reviews, int revision) =>
        revision == suggestionRevision ? reviews
            : reviews?.Where(review => review.Details?.Proactivity is null).ToArray();

    private void RenderWorkspaceSuggestions(ReviewRow[] rows)
    {
        var now = DateTimeOffset.UtcNow.ToUnixTimeMilliseconds();
        var current = rows.Where(row => row.Review.Details?.ExpiresAtMs > now).ToArray();
        var quiet = current.Where(row => row.Review.Details?.Proactivity == "quiet").ToArray();
        if (QuietWorkspaceSuggestions.ItemsSource is not ReviewRow[] previous || !previous.SequenceEqual(quiet))
            QuietWorkspaceSuggestions.ItemsSource = quiet;
        QuietWorkspaceSuggestions.Visibility = Show(quiet.Length > 0);

        var prompt = current.FirstOrDefault(row =>
            row.Review.Details?.Proactivity is "active" or "delegate" &&
            row.Review.ProposalId != viewedPreparedSuggestion);
        if (prompt is null)
        {
            WorkspacePrompt.IsOpen = false;
            WorkspacePromptActions.DataContext = null;
            return;
        }

        WorkspacePromptActions.DataContext = prompt;
        WorkspacePrompt.Title = prompt.IsHint ? prompt.SuggestionTitle
            : prompt.Review.TargetLabel is { Length: > 0 } label ? $"已准备打开「{label}」" : "已准备打开工作区";
        WorkspacePrompt.Message = prompt.Reason;
        PreparePromptButton.Visibility = Show(prompt.IsHint);
        ReviewPromptButton.Visibility = Show(!prompt.IsHint);
        WorkspacePrompt.IsOpen = true;
    }

    private async void PrepareSuggestionClicked(object sender, RoutedEventArgs args) =>
        await SubmitAsync(sender, ReviewDecision.Prepare);

    private async void ViewPreparedSuggestionClicked(object sender, RoutedEventArgs args)
    {
        if (refreshing)
            return;

        if (WorkspacePromptActions.DataContext is ReviewRow row)
            viewedPreparedSuggestion = row.Review.ProposalId;
        WorkspacePrompt.IsOpen = false;
        Navigation.SelectedItem = ReviewNavItem;
        await RefreshAsync();
    }
}

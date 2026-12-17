using Microsoft.UI.Xaml.Controls;

namespace CyberSpine.WinUI;

public sealed partial class SettingsPage
{
    internal event Action? ProactivitySaved;

    private bool readingProactivity;
    private bool renderingProactivity;

    private void ProactivityChanged(object sender, SelectionChangedEventArgs args)
    {
        if (!active || readingProactivity || renderingProactivity)
            return;

        var tag = (ProactivityPicker.SelectedItem as ComboBoxItem)?.Tag as string;
        ProactivityLevel? level = tag switch
        {
            "quiet" => ProactivityLevel.Quiet,
            "active" => ProactivityLevel.Active,
            "delegate" => ProactivityLevel.Delegate,
            _ => null,
        };

        // Finish the bounded local write before the UI can process a window close.
        if (level is { } choice)
        {
            var result = ResidentClient.Proactivity(choice);
            RenderProactivity(result);
            if (result.Error is null && result.Data?.Level == choice)
                ProactivitySaved?.Invoke();
        }
    }

    private async Task ReadProactivityAsync()
    {
        if (readingProactivity)
            return;

        readingProactivity = true;
        ProactivityPicker.IsEnabled = false;
        ProactivityPicker.SelectedItem = null;
        SetNotice(ProactivityNotice, "正在读取本机设置…");

        try
        {
            RenderProactivity(await Task.Run(() => ResidentClient.Proactivity(null)));
        }
        finally
        {
            readingProactivity = false;
        }
    }

    private void RenderProactivity(SettingsResult<ProactivityReply> result)
    {
        var item = result.Data?.Level switch
        {
            ProactivityLevel.Quiet => QuietProactivity,
            ProactivityLevel.Active => ActiveProactivity,
            ProactivityLevel.Delegate => DelegateProactivity,
            _ => null,
        };
        renderingProactivity = true;
        ProactivityPicker.SelectedItem = item;
        renderingProactivity = false;
        SetNotice(ProactivityNotice, result.Error ?? result.Data?.Notice
            ?? (item is null ? "读不到本机档位，请重新打开设置页后重试。" : null));
        ProactivityPicker.IsEnabled = item is not null;
    }
}

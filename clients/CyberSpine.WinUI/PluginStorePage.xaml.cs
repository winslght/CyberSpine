using Microsoft.UI.Dispatching;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;

namespace CyberSpine.WinUI;

public sealed partial class PluginStorePage : UserControl
{
    private readonly DispatcherQueueTimer poll;
    private readonly List<Button> cardButtons = [];
    private PluginInventory? inventory;
    private Task? refresh;
    private bool active;
    private bool changing;
    private int columns = 1;

    public PluginStorePage()
    {
        InitializeComponent();
        poll = DispatcherQueue.CreateTimer();
        poll.Interval = TimeSpan.FromSeconds(4);
        poll.Tick += (_, _) => _ = RefreshAsync();
    }

    internal void SetActive(bool show)
    {
        if (active == show)
            return;

        active = show;
        if (show)
        {
            Catalog.Visibility = Visibility.Collapsed;
            SetStatus("正在读取插件…", InfoBarSeverity.Informational);
            poll.Start();
            _ = RefreshAsync();
        }
        else
        {
            poll.Stop();
        }
    }

    private async void RefreshClicked(object sender, RoutedEventArgs args) => await RefreshAsync();

    private Task RefreshAsync() => !active || changing
        ? Task.CompletedTask
        : refresh ??= ReadInventoryAsync();

    private async Task ReadInventoryAsync()
    {
        PluginRefreshButton.IsEnabled = false;
        try
        {
            // Yield before reading so refresh is assigned even if the bridge finishes immediately.
            await Task.Yield();
            var result = await Task.Run(ResidentClient.ReadPlugins);
            if (active)
                Render(result);
        }
        finally
        {
            refresh = null;
            PluginRefreshButton.IsEnabled = !changing;
        }
    }

    private async Task ChangeAsync(PluginCard plugin, string operation, string label)
    {
        if (!active || changing || inventory?.CanManage != true)
            return;

        changing = true;
        UpdateButtons();
        try
        {
            if (refresh is { } pending)
                await pending;

            if (!active)
                return;

            var turningGroupOff = plugin.Id == PluginCard.AppWindow && operation == "disable";
            if (inventory is not { CanManage: true } current || current.Items is not { } items ||
                (turningGroupOff ? !items.Any(item => item.Id == plugin.Id) : !items.Contains(plugin)) ||
                (current.ConfirmingSwitches && !turningGroupOff) ||
                (plugin.Id != PluginCard.AppWindow && plugin.State == "upgrade_available" &&
                 (operation is "enable" or "disable") &&
                 (current.Enabled is not { } enabled || enabled.Contains(plugin.Id) != (operation == "disable"))))
            {
                ShowFailure(label, plugin, "插件状态变了，请按现在显示的状态操作。");
                return;
            }

            OperationFeedback.IsOpen = false;
            var result = await Task.Run(() =>
            {
                var error = ResidentClient.ChangePlugin(new(plugin.Id, operation));
                return (Error: error, Inventory: ResidentClient.ReadPlugins());
            });

            if (active)
                Render(result.Inventory);
            if (result.Error is { } error)
                ShowFailure(label, plugin, error);
        }
        finally
        {
            changing = false;
            UpdateButtons();
            if (active && Catalog.Visibility == Visibility.Collapsed)
                _ = RefreshAsync();
        }
    }

    private void ShowFailure(string label, PluginCard plugin, string reason)
    {
        OperationFeedback.Title = $"{label}「{NameOf(plugin)}」时遇到问题";
        OperationFeedback.Message = reason;
        OperationFeedback.IsOpen = true;
    }

    private void Render(PluginInventory current)
    {
        var previous = inventory;
        inventory = current;
        SetStatus(current.Notice, InfoBarSeverity.Warning);
        Catalog.Visibility = Show(current.Items is not null);

        if (current.Items is { } items && (previous?.Items is null || !previous.Items.SequenceEqual(items)
            || previous.CanManage != current.CanManage
            || previous.ConfirmingSwitches != current.ConfirmingSwitches
            || !(previous.Enabled ?? []).SequenceEqual(current.Enabled ?? [])
            || (previous.Enabled is null) != (current.Enabled is null)))
        {
            InstalledCards.Children.Clear();
            BrowseCards.Children.Clear();
            UnknownCards.Children.Clear();
            cardButtons.Clear();

            foreach (var plugin in items)
            {
                var target = plugin.State switch
                {
                    "installed_enabled" or "installed_disabled" or "upgrade_available" => InstalledCards,
                    "not_installed" => BrowseCards,
                    _ => UnknownCards,
                };
                target.Children.Add(CreateCard(plugin, current));
            }

            ArrangeCards();
            NoInstalled.Visibility = Show(InstalledCards.Children.Count == 0);
            NoAvailable.Visibility = Show(BrowseCards.Children.Count == 0);
            UnknownSection.Visibility = Show(UnknownCards.Children.Count > 0);
        }

        UpdateButtons();
    }

    private void SetStatus(string? message, InfoBarSeverity severity)
    {
        PluginStatus.Severity = severity;
        PluginStatus.Title = message ?? "";
        PluginStatus.IsOpen = message is not null;
    }

    private void UpdateButtons()
    {
        var actionsAvailable = !changing && inventory?.CanManage == true;
        foreach (var button in cardButtons)
            button.IsEnabled = actionsAvailable;

        PluginRefreshButton.IsEnabled = !changing && refresh is null;
        PluginProgress.IsActive = changing;
        PluginProgress.Visibility = Show(changing);
    }

    private Border CreateCard(PluginCard plugin, PluginInventory current)
    {
        var (state, operation, label) = plugin.State switch
        {
            "installed_enabled" => ("已开启", "disable", "关闭"),
            "installed_disabled" => ("已关闭", "enable", "开启"),
            "not_installed" => ("未安装", "install", "安装"),
            "upgrade_available" => ("可升级", "upgrade", "升级"),
            _ => ("状态未知", null, null),
        };

        var appWindow = plugin.Id == PluginCard.AppWindow;
        if (appWindow && current.ConfirmingSwitches)
        {
            (state, operation, label) = ("采集状态未确认", "disable", "全部关闭");
        }
        else if (appWindow && plugin.State is ("installed_enabled" or "installed_disabled" or "upgrade_available"))
        {
            var foreground = current.Enabled?.Contains(PluginCard.Foreground) == true;
            var window = current.Enabled?.Contains(PluginCard.Window) == true;
            (state, operation, label) = current.Enabled is null
                ? ("状态未知", null, null)
                : (foreground, window) switch
                {
                    (true, true) => ("已开启", "disable", "关闭"),
                    (false, false) => ("已关闭", "enable", "开启"),
                    _ => ("部分已开启", "disable", "全部关闭"),
                };
        }

        var name = NameOf(plugin);
        var icon = plugin.Icon switch
        {
            "window" => Symbol.OpenPane,
            "apps" => Symbol.AllApps,
            _ => Symbol.Library,
        };
        var category = plugin.Category == "perception" ? "感知" : plugin.Category;
        var metadata = appWindow
            ? (plugin.State == "upgrade_available" ? "有新版" : "")
            : string.Join(" · ", new[] { plugin.Version, category }.Where(text => !string.IsNullOrWhiteSpace(text)));

        var content = new Grid { RowSpacing = 6 };
        content.RowDefinitions.Add(new());
        content.RowDefinitions.Add(new() { Height = GridLength.Auto });

        var details = new StackPanel { Spacing = 5 };
        details.Children.Add(new SymbolIcon { Symbol = icon, HorizontalAlignment = HorizontalAlignment.Left });
        details.Children.Add(new TextBlock { Text = name, FontSize = 17, FontWeight = FontWeights.SemiBold,
            TextWrapping = TextWrapping.Wrap });
        if (!string.IsNullOrWhiteSpace(plugin.Description))
            details.Children.Add(new TextBlock { Text = plugin.Description, TextWrapping = TextWrapping.Wrap });
        if (metadata.Length > 0)
            details.Children.Add(new TextBlock { Text = metadata, Style = (Style)Resources["PluginSecondary"] });
        if (plugin.Details?.Process is { } process)
            details.Children.Add(ProcessDetails(process));
        if (plugin.Details?.UpgradeProcess is { } upgrade)
            details.Children.Add(ProcessDetails(upgrade, "升级后 "));
        if (plugin.Details?.Notice is { } notice)
            details.Children.Add(new TextBlock { Text = notice, TextWrapping = TextWrapping.Wrap });
        content.Children.Add(details);

        var footer = new Grid { ColumnSpacing = 8, Margin = new(0, 4, 0, 0) };
        footer.ColumnDefinitions.Add(new());
        footer.ColumnDefinitions.Add(new() { Width = GridLength.Auto });
        Grid.SetRow(footer, 1);

        if (current.CanManage && !current.ConfirmingSwitches &&
            plugin.State is ("installed_enabled" or "installed_disabled" or "upgrade_available"))
        {
            var menu = new MenuFlyout();
            if (plugin.State == "upgrade_available")
            {
                if (appWindow)
                    menu.Items.Add(CreateMenuItem(plugin, "upgrade", "升级"));
                else if (current.Enabled is { } enabled)
                {
                    var on = enabled.Contains(plugin.Id);
                    menu.Items.Add(CreateMenuItem(plugin, on ? "disable" : "enable", on ? "关闭" : "开启"));
                }
            }

            menu.Items.Add(CreateMenuItem(plugin, "uninstall", "卸载"));
            var badge = new DropDownButton { Content = state, Flyout = menu,
                HorizontalAlignment = HorizontalAlignment.Left, VerticalAlignment = VerticalAlignment.Center };
            AutomationProperties.SetName(badge, $"{name}，{state}，更多操作");
            footer.Children.Add(badge);
            cardButtons.Add(badge);
        }
        else
        {
            footer.Children.Add(new Border { Child = new TextBlock { Text = state },
                Style = (Style)Resources["PluginBadge"],
                HorizontalAlignment = HorizontalAlignment.Left, VerticalAlignment = VerticalAlignment.Center });
        }

        if (current.CanManage && operation is not null && label is not null)
        {
            var action = new Button { Content = label, HorizontalAlignment = HorizontalAlignment.Right };
            AutomationProperties.SetName(action, $"{label}{name}");
            action.Click += async (_, _) => await ChangeAsync(plugin, operation, label);
            Grid.SetColumn(action, 1);
            footer.Children.Add(action);
            cardButtons.Add(action);
        }

        content.Children.Add(footer);
        return new Border { Child = content, Style = (Style)Resources["PluginCard"] };
    }

    private static TextBlock ProcessDetails(PluginProcess process, string prefix = "")
    {
        var permissions = process.Permissions;
        var disclosure = permissions.ForegroundApp ? "读取前台应用" : "不读取前台应用";
        disclosure += permissions.WindowTitle ? "，读取窗口标题" : "，不读取窗口标题";
        disclosure += permissions.Network ? "，使用网络" : "，声明不使用网络";
        return new TextBlock
        {
            Text = $"{prefix}{process.Entry} · {disclosure}。本地程序会以你的账户运行。",
            TextWrapping = TextWrapping.Wrap,
        };
    }

    private MenuFlyoutItem CreateMenuItem(PluginCard plugin, string operation, string label)
    {
        var item = new MenuFlyoutItem { Text = label };
        AutomationProperties.SetName(item, $"{label}{NameOf(plugin)}");
        item.Click += async (_, _) => await ChangeAsync(plugin, operation, label);
        return item;
    }

    private void StoreSizeChanged(object sender, SizeChangedEventArgs args)
    {
        var count = args.NewSize.Width switch { >= 744 => 3, >= 492 => 2, _ => 1 };
        if (columns == count)
            return;

        columns = count;
        ArrangeCards();
    }

    private void ArrangeCards()
    {
        foreach (var grid in new[] { InstalledCards, BrowseCards, UnknownCards })
        {
            grid.ColumnDefinitions.Clear();
            grid.RowDefinitions.Clear();
            for (var i = 0; i < columns; i++)
                grid.ColumnDefinitions.Add(new());
            for (var i = 0; i < grid.Children.Count; i++)
            {
                if (i % columns == 0)
                    grid.RowDefinitions.Add(new() { Height = GridLength.Auto });
                var card = (Border)grid.Children[i];
                Grid.SetRow(card, i / columns);
                Grid.SetColumn(card, i % columns);
            }
        }
    }

    private static string NameOf(PluginCard plugin) =>
        string.IsNullOrWhiteSpace(plugin.Name) ? plugin.Id : plugin.Name;

    private static Visibility Show(bool value) => value ? Visibility.Visible : Visibility.Collapsed;
}

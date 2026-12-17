using Microsoft.UI.Dispatching;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Automation.Peers;
using Microsoft.UI.Xaml.Controls;

namespace CyberSpine.WinUI;

public sealed partial class PluginStorePage : UserControl
{
    private readonly DispatcherQueueTimer poll;
    private readonly List<Control> pluginActions = [];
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

    private void PluginSearchChanged(object sender, TextChangedEventArgs args) => RenderFilteredCards();

    private void PluginStatusFilterChanged(object sender, SelectionChangedEventArgs args) => RenderFilteredCards();

    private void ClearPluginFiltersClicked(object sender, RoutedEventArgs args)
    {
        PluginSearch.Focus(FocusState.Programmatic);
        PluginSearch.Text = "";
        PluginStatusFilter.SelectedIndex = 0;
    }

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
        UpdateControls();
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
                var change = ResidentClient.ChangePlugin(new(plugin.Id, operation));
                return (Change: change, Inventory: ResidentClient.ReadPlugins());
            });

            if (active)
                Render(result.Inventory);
            if (result.Change.Error is { } error)
            {
                ShowFailure(label, plugin, error);
            }
            else if (result.Change.ConfirmingSwitches)
            {
                ShowFeedback("后台已接收操作", "正在确认采集状态，请看卡片上的开关。", InfoBarSeverity.Informational);
            }
            else
            {
                var message = operation switch
                {
                    "install" or "upgrade" => "插件已关闭，打开卡片的开关即可使用。",
                    "uninstall" => "已删除安装文件，已有活动记录保留。",
                    _ => "",
                };
                ShowFeedback($"已{label}「{NameOf(plugin)}」", message, InfoBarSeverity.Success);
            }
        }
        finally
        {
            changing = false;
            UpdateControls();
            if (active && Catalog.Visibility == Visibility.Collapsed)
                _ = RefreshAsync();
        }
    }

    private void ShowFailure(string label, PluginCard plugin, string reason) =>
        ShowFeedback($"{label}「{NameOf(plugin)}」时遇到问题", reason, InfoBarSeverity.Warning);

    private void ShowFeedback(string title, string message, InfoBarSeverity severity)
    {
        OperationFeedback.Severity = severity;
        OperationFeedback.Title = title;
        OperationFeedback.Message = message;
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
            RenderFilteredCards();
        }
        else
        {
            UpdateControls();
        }
    }

    private void RenderFilteredCards()
    {
        if (inventory is not { Items: { } items } current)
            return;

        var keywords = PluginSearch.Text.Split((char[]?)null, StringSplitOptions.RemoveEmptyEntries);
        var status = (PluginStatusFilter.SelectedItem as ComboBoxItem)?.Tag as string ?? "all";

        Cards.Children.Clear();
        pluginActions.Clear();
        foreach (var plugin in items)
        {
            if (MatchesSearch(plugin, keywords) && MatchesStatus(plugin, current, status))
                Cards.Children.Add(CreateCard(plugin, current));
        }

        ArrangeCards();
        var noMatches = Cards.Children.Count == 0;
        if (noMatches)
        {
            EmptyCatalogMessage.Text = (items.Length, keywords.Length, status) switch
            {
                (0, _, _) => "商店里还没有插件。",
                (_, 0, _) => "没有插件符合所选状态。",
                (_, _, "all") => "没找到包含这些关键词的插件。",
                _ => "所选状态下没有包含这些关键词的插件。",
            };
            ClearPluginFilters.Visibility = Show(keywords.Length > 0 || status != "all");
        }
        EmptyCatalog.Visibility = Show(noMatches);
        UpdateControls();
    }

    private static bool MatchesSearch(PluginCard plugin, string[] keywords)
    {
        var name = NameOf(plugin);
        var description = DescriptionOf(plugin);
        return keywords.All(keyword =>
            name.Contains(keyword, StringComparison.OrdinalIgnoreCase) ||
            description?.Contains(keyword, StringComparison.OrdinalIgnoreCase) == true);
    }

    private static bool MatchesStatus(PluginCard plugin, PluginInventory current, string status) => status switch
    {
        "installed" => IsInstalled(plugin),
        "installable" => PackageOptions(plugin, current).Install,
        "enabled" => SwitchState(plugin, current).IsOn == true,
        "disabled" => SwitchState(plugin, current).IsOn == false,
        _ => true,
    };

    private void SetStatus(string? message, InfoBarSeverity severity)
    {
        PluginStatus.Severity = severity;
        PluginStatus.Title = message ?? "";
        PluginStatus.IsOpen = message is not null;
    }

    private void UpdateControls()
    {
        var actionsAvailable = !changing && inventory?.CanManage == true;
        foreach (var action in pluginActions)
            action.IsEnabled = actionsAvailable;

        PluginRefreshButton.IsEnabled = !changing && refresh is null;
        PluginProgress.IsActive = changing;
        PluginProgress.Visibility = Show(changing);
    }

    private Border CreateCard(PluginCard plugin, PluginInventory current)
    {
        var name = NameOf(plugin);
        var (state, isOn, canTurnOff) = SwitchState(plugin, current);
        var symbol = plugin.Icon switch
        {
            "window" => Symbol.OpenPane,
            "apps" => Symbol.AllApps,
            _ => Symbol.Library,
        };
        var icon = new FontIcon
        {
            Glyph = char.ConvertFromUtf32((int)symbol),
            FontSize = 28,
            Style = (Style)Resources["PluginAccentIcon"],
        };
        var preview = new StackPanel { Spacing = 8 };
        preview.Children.Add(new Border { Child = icon, Style = (Style)Resources["PluginIconTile"] });
        preview.Children.Add(new TextBlock
        {
            Text = name, FontSize = 20, FontWeight = FontWeights.SemiBold, TextWrapping = TextWrapping.Wrap,
        });
        var description = DescriptionOf(plugin);
        if (!string.IsNullOrWhiteSpace(description))
            preview.Children.Add(new TextBlock { Text = description, Style = (Style)Resources["PluginSecondary"] });
        var installation = InstallationText(plugin);
        preview.Children.Add(new TextBlock { Text = installation, Style = (Style)Resources["PluginSecondary"] });
        var options = PackageOptions(plugin, current);
        var detailsLabel = (options.Install, options.Upgrade) switch
        {
            (true, _) => "查看详情和安装选项",
            (_, true) => "查看详情 · 有新版",
            _ when plugin.Details?.PackageError is not null => "查看详情 · 本地插件包有问题",
            _ => "查看详情",
        };
        preview.Children.Add(new TextBlock
        {
            Text = detailsLabel, Margin = new(0, 4, 0, 0), TextWrapping = TextWrapping.Wrap,
        });

        var details = new Button
        {
            Content = preview,
            Style = (Style)Resources["PluginDetailsButton"],
            Flyout = CreateDetails(plugin, current),
        };
        AutomationProperties.SetName(details, $"{name}，{installation}，{detailsLabel}");
        AutomationProperties.SetHelpText(details, description);

        var footer = new StackPanel { Spacing = 6, VerticalAlignment = VerticalAlignment.Center };
        if (isOn is bool enabled && current.CanManage)
        {
            footer.Children.Add(CreateSwitch(plugin, enabled));
        }
        else if (state != "未安装")
        {
            var status = new TextBlock { Text = state, Style = (Style)Resources["PluginSecondary"] };
            AutomationProperties.SetLiveSetting(status, AutomationLiveSetting.Polite);
            footer.Children.Add(status);
            if (canTurnOff && current.CanManage)
                footer.Children.Add(CreateAction(plugin, "disable", "全部关闭"));
        }

        var content = new Grid();
        content.RowDefinitions.Add(new() { Height = new GridLength(1, GridUnitType.Star) });
        content.RowDefinitions.Add(new() { Height = GridLength.Auto });
        content.Children.Add(details);
        if (footer.Children.Count > 0)
        {
            var footerBorder = new Border { Child = footer, Style = (Style)Resources["PluginFooter"] };
            Grid.SetRow(footerBorder, 1);
            content.Children.Add(footerBorder);
        }
        return new Border { Child = content, Style = (Style)Resources["PluginCard"] };
    }

    private static (string Label, bool? IsOn, bool CanTurnOff) SwitchState(PluginCard plugin, PluginInventory current)
    {
        if (plugin.Id == PluginCard.AppWindow && current.ConfirmingSwitches)
            return ("采集状态未确认", null, true);

        if (plugin.State == "not_installed")
            return ("未安装", null, false);
        if (!IsInstalled(plugin))
            return ("状态未知", null, false);

        if (plugin.Id == PluginCard.AppWindow)
        {
            if (plugin.Details?.MissingMember == true)
                return ("插件文件不全，请安装", null, current.Enabled?.Length > 0);
            if (current.Enabled is not { } enabled)
                return ("状态未知", null, false);
            return (enabled.Contains(PluginCard.Foreground), enabled.Contains(PluginCard.Window)) switch
            {
                (true, true) => ("已开启", true, false),
                (false, false) => ("已关闭", false, false),
                _ => ("部分已开启", null, true),
            };
        }

        return plugin.State switch
        {
            "installed_enabled" => ("已开启", true, false),
            "installed_disabled" => ("已关闭", false, false),
            "upgrade_available" when current.Enabled is { } enabled && enabled.Contains(plugin.Id)
                => ("已开启", true, false),
            "upgrade_available" when current.Enabled is not null => ("已关闭", false, false),
            _ => ("状态未知", null, false),
        };
    }

    private static string InstallationText(PluginCard plugin)
    {
        var hasVersion = !string.IsNullOrWhiteSpace(plugin.Version);
        if (IsInstalled(plugin))
        {
            var installed = hasVersion ? $"已安装 · 版本 {plugin.Version}" : "已安装 · 版本未知";
            return plugin.Details?.AvailableVersion is { } version
                ? $"{installed} · 可升级到 {version}"
                : installed;
        }
        if (plugin.State == "not_installed")
            return hasVersion && plugin.Details?.PackageError is null
                ? $"未安装 · 可安装版本 {plugin.Version}"
                : "未安装";
        return "安装状态未知";
    }

    private static (bool Install, bool Upgrade, bool Uninstall, string? Notice) PackageOptions(
        PluginCard plugin, PluginInventory current)
    {
        if (!current.CanManage)
            return (false, false, false, current.Notice);
        if (current.ConfirmingSwitches)
            return (false, false, false, "后台正在确认开关状态，确认后才能安装、升级或卸载。");
        var installed = IsInstalled(plugin);
        var packageError = plugin.Details?.PackageError;
        return (packageError is null && (plugin.State == "not_installed" || plugin.Details?.MissingMember == true),
            packageError is null && plugin.State == "upgrade_available", installed,
            packageError ?? (installed && plugin.State != "upgrade_available" ? "本地没有更新的版本。" : null));
    }

    private ToggleSwitch CreateSwitch(PluginCard plugin, bool enabled)
    {
        var toggle = new ToggleSwitch { IsOn = enabled, OnContent = "已开启", OffContent = "已关闭" };
        AutomationProperties.SetName(toggle, $"{NameOf(plugin)}开关");
        toggle.Toggled += async (_, _) =>
        {
            if (toggle.IsOn == enabled)
                return;

            // Keep showing the last confirmed state until the resident replies.
            toggle.IsOn = enabled;
            await ChangeAsync(plugin, enabled ? "disable" : "enable", enabled ? "关闭" : "开启");
        };
        pluginActions.Add(toggle);
        return toggle;
    }

    private Flyout CreateDetails(PluginCard plugin, PluginInventory current)
    {
        var body = new StackPanel { Spacing = 12 };
        var title = new TextBlock
        {
            Text = NameOf(plugin), FontSize = 18, FontWeight = FontWeights.SemiBold, TextWrapping = TextWrapping.Wrap,
        };
        AutomationProperties.SetHeadingLevel(title, AutomationHeadingLevel.Level2);
        body.Children.Add(title);

        if (plugin.Id == PluginCard.AppWindow)
        {
            body.Children.Add(DetailSection("安装和升级",
                """
                可用程序自带版本，或把本地插件包放进 %LOCALAPPDATA%\CyberSpine\plugin-catalog，再刷新。
                商店还不能下载插件。
                """));
            body.Children.Add(DetailSection("记录什么",
                "记录你正在用哪个应用、开始和结束的时间。窗口摘要可能包含窗口标题、按钮等控件的类型和少量可见文字。"));
            body.Children.Add(DetailSection("数据存在哪",
                """
                存在这台电脑的个人资料目录。
                应用使用记录
                %LOCALAPPDATA%\CyberSpine\daily-counts\activity.db
                窗口摘要
                %LOCALAPPDATA%\CyberSpine\screen-uia.db
                """));
            body.Children.Add(DetailSection("关掉会停什么",
                "停止识别正在使用的应用和读取窗口摘要，也会停止这个插件启动的应用采集程序。已有记录按原来的规则保留。"));
        }
        else if (!string.IsNullOrWhiteSpace(plugin.Description))
        {
            body.Children.Add(DetailSection("用途", plugin.Description));
        }

        if (plugin.Details?.Process is { } process)
            body.Children.Add(DetailSection("本地采集程序", DescribeProcess(process)));
        if (plugin.Details?.UpgradeProcess is { } upgrade)
            body.Children.Add(DetailSection("升级后的本地采集程序", DescribeProcess(upgrade)));
        if (plugin.Details?.Notice is { } notice)
            body.Children.Add(new TextBlock { Text = notice, TextWrapping = TextWrapping.Wrap });

        var flyout = new Flyout
        {
            Content = new ScrollViewer
            {
                Content = body,
                MaxWidth = 340,
                MaxHeight = 420,
                VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
            },
        };
        var options = PackageOptions(plugin, current);
        if (options.Notice is { } packageNotice)
            body.Children.Insert(1, new TextBlock { Text = packageNotice, TextWrapping = TextWrapping.Wrap });
        var actions = new StackPanel { Orientation = Orientation.Horizontal, Spacing = 8 };
        if (options.Install)
            actions.Children.Add(CreateAction(plugin, "install", "安装", flyout));
        if (options.Upgrade)
            actions.Children.Add(CreateAction(plugin, "upgrade", "升级", flyout));
        if (options.Uninstall)
            actions.Children.Add(CreateAction(plugin, "uninstall", "卸载", flyout));
        if (actions.Children.Count > 0)
        {
            body.Children.Add(actions);
        }

        return flyout;
    }

    private static StackPanel DetailSection(string heading, string text)
    {
        var section = new StackPanel { Spacing = 4 };
        section.Children.Add(new TextBlock { Text = heading, FontWeight = FontWeights.SemiBold });
        section.Children.Add(new TextBlock { Text = text, TextWrapping = TextWrapping.Wrap });
        return section;
    }

    private static string DescribeProcess(PluginProcess process)
    {
        var permissions = process.Permissions;
        var foreground = permissions.ForegroundApp ? "读取前台应用" : "不读取前台应用";
        var window = permissions.WindowTitle ? "读取窗口标题" : "不读取窗口标题";
        var network = permissions.Network ? "使用网络" : "声明不使用网络";
        return $"{process.Entry}：{foreground}，{window}，{network}。本地程序会以你的账户运行。";
    }

    private Button CreateAction(PluginCard plugin, string operation, string label, Flyout? flyout = null)
    {
        var button = new Button { Content = label };
        AutomationProperties.SetName(button, $"{label}{NameOf(plugin)}");
        button.Click += async (_, _) =>
        {
            flyout?.Hide();
            await ChangeAsync(plugin, operation, label);
        };
        pluginActions.Add(button);
        return button;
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
        Cards.ColumnDefinitions.Clear();
        Cards.RowDefinitions.Clear();
        for (var i = 0; i < columns; i++)
            Cards.ColumnDefinitions.Add(new() { MaxWidth = 340 });
        for (var i = 0; i < Cards.Children.Count; i++)
        {
            if (i % columns == 0)
                Cards.RowDefinitions.Add(new() { Height = GridLength.Auto });
            var card = (Border)Cards.Children[i];
            Grid.SetRow(card, i / columns);
            Grid.SetColumn(card, i % columns);
        }
    }

    private static bool IsInstalled(PluginCard plugin) =>
        plugin.State is "installed_enabled" or "installed_disabled" or "upgrade_available";

    private static string NameOf(PluginCard plugin) =>
        string.IsNullOrWhiteSpace(plugin.Name) ? plugin.Id : plugin.Name;

    private static string DescriptionOf(PluginCard plugin) => plugin.Id == PluginCard.AppWindow
        ? "记录你用了哪些应用、用了多久，并读取当前窗口的简要内容。"
        : plugin.Description;

    private static Visibility Show(bool value) => value ? Visibility.Visible : Visibility.Collapsed;
}

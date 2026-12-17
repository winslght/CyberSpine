using Microsoft.UI.Dispatching;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.Windows.AppLifecycle;
using System.Diagnostics;
using System.Runtime.InteropServices;

namespace CyberSpine.WinUI;

public partial class App : Application
{
    private const string InstanceKey = "CyberSpine.WinUI.MainWindow";
    private const int ActivationFailureShown = 2;
    private readonly DispatcherQueue uiQueue = DispatcherQueue.GetForCurrentThread();
    private readonly StartupTiming startup;
    private readonly AppInstance? initialInstance;
    private MainWindow? window;
    private Window? launchNotice;
    private AppInstance? owner;
    private WindowActivation? activation;
    private int exitCode;

    [STAThread]
    private static int Main()
    {
        var entered = Stopwatch.GetTimestamp();
        var enteredAt = DateTimeOffset.UtcNow;
        var inherited = Environment.GetEnvironmentVariable(StartupTiming.LaunchCounterVariable);
        // Do not pass this launch's measurement to the tray or any later child.
        Environment.SetEnvironmentVariable(StartupTiming.LaunchCounterVariable, null);
        WinRT.ComWrappersSupport.InitializeComWrappers();

        var instance = TryClaim();
        App? app = null;
        Start(_ =>
        {
            SynchronizationContext.SetSynchronizationContext(
                new DispatcherQueueSynchronizationContext(DispatcherQueue.GetForCurrentThread()));
            app = new App(new StartupTiming(entered, enteredAt, inherited), instance);
        });
        // The window and its key are gone. Pending log writes can finish while
        // the next frontend starts, without sharing a startup log filename.
        app?.startup.Saved.GetAwaiter().GetResult();
        return app?.exitCode ?? 1;
    }

    private static AppInstance? TryClaim()
    {
        try
        {
            return AppInstance.FindOrRegisterForKey(InstanceKey);
        }
        catch (Exception error) when (error is COMException or ArgumentException or UnauthorizedAccessException)
        {
            // The SDK can lose access to the owner between finding its PID and opening it.
            return null;
        }
    }

    private App(StartupTiming startup, AppInstance? instance)
    {
        this.startup = startup;
        initialInstance = instance;
        InitializeComponent();
    }

    protected override async void OnLaunched(LaunchActivatedEventArgs args)
    {
        if (initialInstance is { IsCurrent: true } current)
        {
            OpenMainWindow(current);
            return;
        }

        using var stop = new CancellationTokenSource();
        var opening = OpenOrActivateAsync(initialInstance, stop.Token);
        Window? waitWindow = null;
        void CancelWaiting(object sender, WindowEventArgs args) => stop.Cancel();
        if (await Task.WhenAny(opening, Task.Delay(350)) != opening && !opening.IsCompleted)
        {
            waitWindow = ShowLaunchNotice("正在打开",
                "正在等上一个窗口准备好或退出。CyberSpine 会自动接着打开。");
            waitWindow.Closed += CancelWaiting;
        }

        var opened = await opening;
        if (waitWindow is not null)
            waitWindow.Closed -= CancelWaiting;
        if (opened || stop.IsCancellationRequested)
        {
            // If we took over, the main window was activated before dismissing this one.
            if (!stop.IsCancellationRequested)
                waitWindow?.Close();
            if (window is null)
                Exit();
            return;
        }

        exitCode = ActivationFailureShown;
        const string failure = "上一个窗口没有回应，暂时打不开。如果旧窗口还开着，请先关闭它，再试一次。";
        if (waitWindow is null)
        {
            ShowLaunchNotice("打开失败", failure);
        }
        else
        {
            waitWindow.Title = "CyberSpine · 打开失败";
            ((TextBlock)waitWindow.Content).Text = failure;
        }
    }

    private Window ShowLaunchNotice(string title, string text)
    {
        var message = new TextBlock
        {
            Text = text,
            Margin = new Thickness(24),
            TextWrapping = TextWrapping.Wrap,
        };
        var notice = new Window { Title = $"CyberSpine · {title}", Content = message };
        launchNotice = notice;
        notice.Closed += (_, _) => launchNotice = null;
        launchNotice.AppWindow.Resize(new(480, 180));
        launchNotice.Activate();
        return notice;
    }

    private async Task<bool> OpenOrActivateAsync(AppInstance? instance, CancellationToken canceled)
    {
        using var deadline = CancellationTokenSource.CreateLinkedTokenSource(canceled);
        deadline.CancelAfter(TimeSpan.FromSeconds(12));
        try
        {
            while (true)
            {
                deadline.Token.ThrowIfCancellationRequested();
                if (instance is { IsCurrent: true })
                {
                    OpenMainWindow(instance);
                    return true;
                }
                if (instance is not null && await WindowActivation.TryActivateAsync(instance.ProcessId, deadline.Token))
                    return true;

                await Task.Delay(75, deadline.Token);
                instance = TryClaim();
            }
        }
        catch (OperationCanceledException) when (deadline.IsCancellationRequested)
        {
            return false;
        }
    }

    private void OpenMainWindow(AppInstance instance)
    {
        owner = instance;
        var main = new MainWindow(startup);
        window = main;
        main.AppWindow.Closing += (_, _) => StopAcceptingActivations();
        main.Closed += OnWindowClosed;
        main.Activate();
        activation = new WindowActivation(uiQueue, ActivateExistingWindow);
    }

    private bool ActivateExistingWindow()
    {
        if (window is not { } existing)
            return false;

        if (existing.AppWindow.Presenter is OverlappedPresenter presenter
            && presenter.State == OverlappedPresenterState.Minimized)
            presenter.Restore(activateWindow: false);

        existing.Activate();
        SetForegroundWindow(WinRT.Interop.WindowNative.GetWindowHandle(existing));
        return existing.AppWindow.IsVisible
            && existing.AppWindow.Presenter is not OverlappedPresenter { State: OverlappedPresenterState.Minimized };
    }

    [LibraryImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool SetForegroundWindow(nint hwnd);

    private void StopAcceptingActivations()
    {
        window = null;
        if (activation is { } listener)
        {
            activation = null;
            _ = listener.StopAsync();
        }
    }

    private void OnWindowClosed(object sender, WindowEventArgs args)
    {
        StopAcceptingActivations();
        owner?.UnregisterKey();
        owner = null;
        Exit();
    }
}

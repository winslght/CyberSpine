using Microsoft.UI.Dispatching;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Microsoft.Windows.AppLifecycle;
using System.Runtime.InteropServices;

namespace CyberSpine.WinUI;

public partial class App : Application
{
    private const string InstanceKey = "CyberSpine.WinUI.MainWindow";
    private readonly DispatcherQueue uiQueue = DispatcherQueue.GetForCurrentThread();
    private MainWindow? window;

    [STAThread]
    private static int Main()
    {
        WinRT.ComWrappersSupport.InitializeComWrappers();

        // The owner can exit between the SDK's key claim and its instance lookup.
        var instance = AppInstance.FindOrRegisterForKey(InstanceKey)
            ?? AppInstance.FindOrRegisterForKey(InstanceKey);
        if (instance is null)
            return 1;

        if (!instance.IsCurrent)
            return RedirectLaunch(instance);

        Start(initialization =>
        {
            SynchronizationContext.SetSynchronizationContext(
                new DispatcherQueueSynchronizationContext(DispatcherQueue.GetForCurrentThread()));
            _ = new App();
        });
        return 0;
    }

    private static int RedirectLaunch(AppInstance instance)
    {
        var args = AppInstance.GetCurrent().GetActivatedEventArgs();
        try
        {
            // The owner can close before acknowledging the redirected launch.
            Task.Run(async () => await instance.RedirectActivationToAsync(args))
                .WaitAsync(TimeSpan.FromSeconds(5)).GetAwaiter().GetResult();
            return 0;
        }
        catch (Exception error) when (error is TimeoutException or COMException)
        {
            return 1;
        }
    }

    public App()
    {
        InitializeComponent();
        AppInstance.GetCurrent().Activated += OnRedirectedLaunch;
    }

    protected override void OnLaunched(LaunchActivatedEventArgs args)
    {
        window = new MainWindow();
        window.Closed += OnWindowClosed;
        window.Activate();
    }

    private void OnRedirectedLaunch(object? sender, AppActivationArguments args)
    {
        uiQueue.TryEnqueue(() =>
        {
            if (window is not { } existing)
                return;

            if (existing.AppWindow.Presenter is OverlappedPresenter presenter
                && presenter.State == OverlappedPresenterState.Minimized)
                presenter.Restore(activateWindow: false);

            SetForegroundWindow(WinRT.Interop.WindowNative.GetWindowHandle(existing));
        });
    }

    [LibraryImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool SetForegroundWindow(nint hwnd);

    private void OnWindowClosed(object sender, WindowEventArgs args)
    {
        window = null;
        AppInstance.GetCurrent().Activated -= OnRedirectedLaunch;
        Exit();
    }
}

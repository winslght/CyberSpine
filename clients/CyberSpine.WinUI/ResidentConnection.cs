namespace CyberSpine.WinUI;

internal sealed class ResidentConnection
{
    internal const string RetryGuidance =
        "客户端会自动重连。也可以点「重试连接」，或在任务栏右下角的 CyberSpine 托盘菜单检查后台。";

    private long nextRead;
    private long lastObservation;
    private long lastDisconnect;

    internal bool Connected { get; private set; }
    internal string? StartupError { get; private set; }

    internal void FinishStartup(string? error) =>
        StartupError = error;

    internal long BeginRead() => ++nextRead;

    internal void Observe(long read, bool? connected)
    {
        if (connected is null || read <= lastObservation)
            return;

        lastObservation = read;
        // Reject snapshots issued before the transition, even if another read
        // has since re-established the connection.
        if (Connected && connected == false)
            lastDisconnect = read;

        Connected = connected.Value;
        if (Connected)
            StartupError = null;
    }

    internal bool CanShowSnapshot(long read, bool connected) =>
        Connected && connected && read > lastDisconnect;

    internal string Message(string? readError = null) =>
        Connected ? readError ?? "" : StartupError
            ?? (readError is null ? RetryGuidance : $"{readError} {RetryGuidance}");
}

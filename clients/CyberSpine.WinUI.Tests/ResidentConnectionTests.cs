namespace CyberSpine.WinUI;

internal static class ResidentConnectionTests
{
    public static async Task Run()
    {
        StartupErrorSurvivesFailedPollsAndClearsOnRecovery();
        ReadsFromBeforeDisconnectCannotRestoreOldCards();
        await StartupProbeDistinguishesReadyOccupiedAndAbsent();
    }

    private static void StartupErrorSurvivesFailedPollsAndClearsOnRecovery()
    {
        var connection = new ResidentConnection();
        const string missingFiles = "同目录找不到 CyberSpineResident.exe。";
        connection.FinishStartup(missingFiles);
        connection.Observe(connection.BeginRead(), false);
        connection.Observe(connection.BeginRead(), null);
        Check(!connection.Connected && connection.Message("暂时无法读取后台数据。") == missingFiles,
            "An unsuccessful read must preserve the actionable startup error.");

        var oldLiveRead = connection.BeginRead();
        var snapshot = connection.BeginRead();
        connection.Observe(snapshot, true);
        connection.Observe(oldLiveRead, false);
        Check(connection.CanShowSnapshot(snapshot, connected: true) && connection.StartupError is null,
            "An older live failure must not hide the recovered snapshot or keep the startup error.");
        connection.Observe(connection.BeginRead(), false);
        Check(connection.Message("暂时无法读取后台数据。").Contains("重试连接"),
            "Later disconnects must show a way to retry.");
    }

    private static void ReadsFromBeforeDisconnectCannotRestoreOldCards()
    {
        var connection = new ResidentConnection();
        connection.Observe(connection.BeginRead(), true);
        var oldSnapshot = connection.BeginRead();
        connection.Observe(connection.BeginRead(), false);
        var reconnected = connection.BeginRead();
        connection.Observe(reconnected, true);
        connection.Observe(oldSnapshot, true);
        Check(!connection.CanShowSnapshot(oldSnapshot, connected: true),
            "A late pre-disconnect snapshot must not restore old approvals.");
        var fresh = connection.BeginRead();
        connection.Observe(fresh, true);
        Check(!connection.CanShowSnapshot(fresh, connected: false) && connection.CanShowSnapshot(fresh, connected: true),
            "Recovery may show approvals only from a connected snapshot.");
    }

    private static async Task StartupProbeDistinguishesReadyOccupiedAndAbsent()
    {
        var directory = Directory.CreateTempSubdirectory("cyberspine-startup-");
        using var closing = new CancellationTokenSource();
        try
        {
            Task<string?> Ensure(Func<bool, ResidentStartupStatus> probe, TimeSpan wait) =>
                ResidentStartup.EnsureAvailableAsync(probe, closing.Token, directory.FullName, wait);

            var ready = await Ensure(checkOwner => checkOwner
                ? ResidentStartupStatus.Ready : throw new InvalidOperationException(), TimeSpan.Zero);
            Check(ready is null, "An already connected window needs no local launcher.");

            var polls = 0;
            var recovered = await Ensure(checkOwner => checkOwner ? ResidentStartupStatus.Occupied
                : ++polls == 1 ? ResidentStartupStatus.Absent : ResidentStartupStatus.Ready, TimeSpan.FromSeconds(5));
            Check(recovered is null && polls == 2, "An occupied backend can become ready without launching a second backend.");

            var occupied = await Ensure(_ => ResidentStartupStatus.Occupied, TimeSpan.Zero);
            Check(occupied is not null && occupied.Contains("原托盘") && occupied.Contains("重试连接"),
                "An occupied backend that never replies must give a recovery action.");

            var absent = await Ensure(_ => ResidentStartupStatus.Absent, TimeSpan.Zero);
            Check(absent is not null && absent.Contains("CyberSpineResident.exe") && absent.Contains("补齐"),
                "An absent backend with missing paired files must say which file to restore.");

            var bridge = await Ensure(_ => ResidentStartupStatus.BridgeUnavailable, TimeSpan.Zero);
            Check(bridge is not null && bridge.Contains("重新构建"),
                "An unusable bridge must explain how to restore the client.");

            var cancelled = await Ensure(checkOwner =>
            {
                if (checkOwner)
                    return ResidentStartupStatus.Occupied;
                closing.Cancel();
                return ResidentStartupStatus.Absent;
            }, TimeSpan.FromSeconds(5));
            Check(cancelled is null, "Closing the window must cancel the startup wait.");
        }
        finally
        {
            directory.Delete();
        }
    }

    private static void Check(bool condition, string message)
    {
        if (!condition)
            throw new InvalidOperationException(message);
        Console.WriteLine("PASS " + message);
    }
}

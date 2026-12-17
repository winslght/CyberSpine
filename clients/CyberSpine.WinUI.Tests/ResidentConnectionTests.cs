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
            Task<string?> Ensure(Func<bool, ResidentStartupStatus> probe) =>
                ResidentStartup.EnsureAvailableAsync(probe, closing.Token, directory.FullName,
                    _ => Task.CompletedTask);

            var ready = await Ensure(checkOwner => checkOwner
                ? ResidentStartupStatus.Ready : throw new InvalidOperationException());
            Check(ready is null, "An already connected window needs no local launcher.");

            var polls = 0;
            var recovered = await Ensure(checkOwner => checkOwner ? ResidentStartupStatus.Occupied
                : ++polls < 100 ? ResidentStartupStatus.Absent : ResidentStartupStatus.Ready);
            Check(recovered is null && polls == 100,
                "An occupied backend can remain pending across many probes and eventually connect.");

            polls = 0;
            var failed = await Ensure(checkOwner => checkOwner ? ResidentStartupStatus.Occupied
                : ++polls == 1 ? ResidentStartupStatus.ResidentLaunchFailed : throw new InvalidOperationException());
            Check(failed is not null && failed.Contains("后台启动失败") && failed.Contains("托盘") && polls == 1,
                "A tray-reported failure ends the wait at the first observation.");

            var absent = await Ensure(_ => ResidentStartupStatus.Absent);
            Check(absent is not null && absent.Contains("CyberSpineResident.exe") && absent.Contains("补齐"),
                "An absent backend with missing paired files must say which file to restore.");

            var bridge = await Ensure(_ => ResidentStartupStatus.BridgeUnavailable);
            Check(bridge is not null && bridge.Contains("重新构建"),
                "An unusable bridge must explain how to restore the client.");

            var cancelled = await Ensure(checkOwner =>
            {
                if (checkOwner)
                    return ResidentStartupStatus.Occupied;
                closing.Cancel();
                return ResidentStartupStatus.Absent;
            });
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

namespace CyberSpine.WinUI;

internal static class ResidentConnectionTests
{
    public static async Task Run()
    {
        StartupErrorSurvivesFailedPollsAndClearsOnRecovery();
        ReadsFromBeforeDisconnectCannotRestoreOldCards();
        await StartupProbeDistinguishesReadyOccupiedAndAbsent();
        await SlowStartupCanRecoverOrBeRetried();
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

    private static async Task SlowStartupCanRecoverOrBeRetried()
    {
        var early = ResidentStartup.DescribeWait(TimeSpan.FromMilliseconds(14_999), retryRequested: false);
        var slow = ResidentStartup.DescribeWait(TimeSpan.FromSeconds(15), retryRequested: false);
        var retrying = ResidentStartup.DescribeWait(TimeSpan.FromSeconds(28), retryRequested: true);
        var restarted = ResidentStartup.DescribeWait(TimeSpan.Zero, retryRequested: false);
        Check(!early.Slow && early.Message.Contains("已等 14 秒") &&
            slow.Slow && slow.Title == "后台还没有回应" && slow.Message.Contains("已等 15 秒") &&
            slow.Message.Contains("回应连接请求") && slow.Message.Contains("重试连接") &&
            slow.Message.Contains("编辑消息") && retrying.Message.Contains("正在准备重试") &&
            retrying.Message.Contains("已等 28 秒") && !retrying.Message.Contains("重试连接") &&
            !restarted.Slow && restarted.Message.Contains("已等 0 秒"),
            "Startup gives actionable guidance at 15 seconds and shows elapsed time for the current attempt.");

        var connection = new ResidentConnection();
        foreach (var retry in new[] { false, true })
        {
            using var attempt = new CancellationTokenSource();
            var releaseProbe = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
            var ready = false;
            var wait = ResidentStartup.EnsureAvailableAsync(checkOwner => checkOwner ? ResidentStartupStatus.Occupied
                : ready ? ResidentStartupStatus.Ready : ResidentStartupStatus.Absent,
                attempt.Token, AppContext.BaseDirectory, token => releaseProbe.Task.WaitAsync(token));
            Check(!wait.IsCompleted && !connection.Connected,
                "A backend that has not answered stays pending and disconnected.");

            if (retry)
            {
                attempt.Cancel();
                Check(await wait is null && attempt.IsCancellationRequested && !connection.Connected,
                    "Cancelling a probe to retry allows a fresh attempt without establishing a connection.");
                wait = ResidentStartup.EnsureAvailableAsync(_ => ResidentStartupStatus.Ready, CancellationToken.None);
            }
            else
            {
                ready = true;
                releaseProbe.SetResult();
            }

            var error = await wait;
            connection.Observe(connection.BeginRead(), error is null);
            Check(connection.Connected, retry ? "A fresh probe can connect after retry."
                : "A late ready reply connects without requiring a click.");
            connection.Observe(connection.BeginRead(), false);
        }
    }

    private static void Check(bool condition, string message)
    {
        if (!condition)
            throw new InvalidOperationException(message);
        Console.WriteLine("PASS " + message);
    }
}

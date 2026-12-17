using System.Diagnostics;
using System.Globalization;

namespace CyberSpine.WinUI;

internal static class StartupTimingTests
{
    public static async Task Run()
    {
        var root = Directory.CreateTempSubdirectory("cyberspine-startup-timing-");
        try
        {
            await VerifyMilestonesAndLookup(root.FullName);
            await VerifyRetentionAndWriteFailure(root.FullName);
        }
        finally
        {
            root.Delete(recursive: true);
        }
    }

    private static async Task VerifyMilestonesAndLookup(string directory)
    {
        var at = new DateTimeOffset(2026, 12, 17, 4, 30, 0, TimeSpan.Zero);
        long Tick(int seconds) => Stopwatch.Frequency * seconds;
        var launch = new StartupTiming(Tick(102), at.AddSeconds(2),
            Tick(100).ToString(CultureInfo.InvariantCulture), directory);
        Check(StartupTiming.ReadHistory(directory, "") is [], "An unrendered window has no startup entry.");
        launch.Mark(StartupStage.WindowShown, observed: Tick(103));
        launch.Mark(StartupStage.InputReady, observed: Tick(104));
        launch.Mark(StartupStage.ResidentError, observed: Tick(105));
        launch.Mark(StartupStage.ResidentConnected, observed: Tick(106));
        Check(!launch.Mark(StartupStage.ResidentConnected, observed: Tick(107)),
            "Reconnections do not overwrite the first successful connection.");
        await launch.Saved;
        var partial = StartupTiming.ReadHistory(directory, "2026-12-17 12:30");
        Check(partial is [var entry] && entry.Contains("后台启动或连接出错") && !entry.Contains("检测完成"),
            "A startup remains visible while dialogue detection is pending.");
        launch.Mark(StartupStage.DialogueChecked, hasActiveService: false, observed: Tick(125));
        await launch.Saved;

        var direct = new StartupTiming(Tick(200), at.AddMinutes(1),
            Tick(201).ToString(CultureInfo.InvariantCulture), directory);
        direct.Mark(StartupStage.WindowShown, observed: Tick(201));
        await direct.Saved;

        var history = StartupTiming.ReadHistory(directory, "2026-12-17");
        Check(history is [var newer, var packaged] && newer.StartsWith("2026-12-17 12:31:00.000")
            && newer.Contains("WinUI 入口") && newer.Contains("+1000 ms")
            && packaged.StartsWith("2026-12-17 12:30:00.000") && packaged.Contains("包根启动器入口")
            && packaged.Contains("+3000 ms · 窗口首帧") && packaged.Contains("+4000 ms · 输入框可编辑")
            && packaged.Contains("+6000 ms · 后台已连接")
            && packaged.Contains("+25000 ms · 对话服务检测完成（当前无可发送服务）"),
            "History sorts by Beijing launch time and keeps cumulative monotonic timings for all four stages.");
        Check(StartupTiming.ReadHistory(directory, "2026-12-16") is [],
            "Time lookup excludes launches outside the requested prefix.");
        Console.WriteLine("SAMPLE (fixture clock)");
        Console.WriteLine(history![1]);
    }

    private static async Task VerifyRetentionAndWriteFailure(string directory)
    {
        var retention = Path.Combine(directory, "retention");
        Directory.CreateDirectory(retention);
        File.WriteAllText(Path.Combine(retention, "other.log"), "unrelated");
        var at = new DateTimeOffset(2026, 12, 17, 4, 30, 0, TimeSpan.Zero);
        for (var index = 0; index <= StartupTiming.HistoryLimit; index++)
        {
            var launch = new StartupTiming(0, at.AddMinutes(index), null, retention);
            launch.Mark(StartupStage.WindowShown, observed: Stopwatch.Frequency);
            await launch.Saved;
        }
        Check(StartupTiming.ReadHistory(retention, "")?.Length == StartupTiming.HistoryLimit &&
            StartupTiming.ReadHistory(retention, "2026-12-17 12:30") is [] &&
            File.Exists(Path.Combine(retention, "other.log")),
            "Retention keeps the newest sessions and leaves unrelated files alone.");

        var blockedDirectory = Path.Combine(directory, "blocked");
        File.WriteAllText(blockedDirectory, "");
        var blocked = new StartupTiming(0, at, null, blockedDirectory);
        blocked.Mark(StartupStage.WindowShown, observed: Stopwatch.Frequency);
        await blocked.Saved;
        Check(blocked.WriteFailed && blocked.Has(StartupStage.WindowShown),
            "A storage error is reported without losing in-memory progress.");
    }

    private static void Check(bool condition, string message)
    {
        if (!condition)
            throw new InvalidOperationException(message);
        Console.WriteLine("PASS " + message);
    }
}

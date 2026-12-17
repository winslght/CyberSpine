using System.Diagnostics;
using System.Globalization;

namespace CyberSpine.WinUI;

internal enum StartupStage
{
    WindowShown,
    InputReady,
    ResidentConnected,
    DialogueChecked,
    ResidentError,
    DialogueReadError,
}

internal sealed class StartupTiming
{
    internal const string LaunchCounterVariable = "CYBERSPINE_LAUNCH_QPC";
    internal const int HistoryLimit = 100;
    private const string TimeFormat = "yyyy-MM-dd HH:mm:ss.fff";
    private const string FileTimeFormat = "yyyyMMdd'T'HHmmssfffffff'Z'";
    private static readonly TimeSpan BeijingOffset = TimeSpan.FromHours(8);

    private readonly long start;
    private readonly string? directory;
    private readonly string fileName;
    private readonly List<string> lines;
    private readonly HashSet<StartupStage> stages = [];

    internal Task Saved { get; private set; } = Task.CompletedTask;
    internal bool WriteFailed { get; private set; }

    internal StartupTiming(long entered, DateTimeOffset enteredAt, string? inherited)
        : this(entered, enteredAt, inherited, LogDirectory()) { }

    internal StartupTiming(long entered, DateTimeOffset enteredAt, string? inherited, string? directory)
    {
        this.directory = directory;
        // Stopwatch uses the same system-wide QPC counter as the Windows launcher.
        var packaged = long.TryParse(inherited, NumberStyles.None, CultureInfo.InvariantCulture, out var launcher)
            && launcher > 0 && launcher <= entered
            && Stopwatch.GetElapsedTime(launcher, entered) < enteredAt - DateTimeOffset.UnixEpoch;
        start = packaged ? launcher : entered;
        var at = enteredAt.ToUniversalTime() - Stopwatch.GetElapsedTime(start, entered);
        fileName = at.ToString(FileTimeFormat, CultureInfo.InvariantCulture) + "-" + Guid.NewGuid().ToString("N");
        var origin = packaged ? "包根启动器入口" : "WinUI 入口";
        lines = [$"{at.ToOffset(BeijingOffset).ToString(TimeFormat, CultureInfo.InvariantCulture)} 北京时间 · {origin}"];
    }

    internal TimeSpan Elapsed => Stopwatch.GetElapsedTime(start);
    internal bool Has(StartupStage stage) => stages.Contains(stage);

    // Call on the UI thread. Queue immutable snapshots so disk work cannot delay the first frame.
    internal bool Mark(StartupStage stage, bool hasActiveService = true, long? observed = null)
    {
        if (!stages.Add(stage))
            return false;

        var label = stage switch
        {
            StartupStage.WindowShown => "窗口首帧",
            StartupStage.InputReady => "输入框可编辑",
            StartupStage.ResidentConnected => "后台已连接",
            StartupStage.DialogueChecked when hasActiveService => "对话服务检测完成（当前服务已就绪）",
            StartupStage.DialogueChecked => "对话服务检测完成（当前无可发送服务）",
            StartupStage.ResidentError => "后台启动或连接出错",
            StartupStage.DialogueReadError => "读取对话检测状态出错",
            _ => throw new ArgumentOutOfRangeException(nameof(stage)),
        };
        var elapsedMs = (long)Stopwatch.GetElapsedTime(start, observed ?? Stopwatch.GetTimestamp()).TotalMilliseconds;
        lines.Add(FormattableString.Invariant($"+{elapsedMs} ms · {label}"));
        var snapshot = lines.ToArray();
        var previous = Saved;
        Saved = Task.Run(async () =>
        {
            await previous.ConfigureAwait(false);
            WriteFailed = !Save(snapshot);
        });
        return true;
    }

    private bool Save(string[] snapshot)
    {
        if (directory is null)
            return false;
        var pending = Path.Combine(directory, Guid.NewGuid().ToString("N") + ".pending");
        try
        {
            EnsureLocalDirectory(directory, create: true);
            using (var file = new FileStream(pending, FileMode.CreateNew, FileAccess.Write))
            using (var writer = new StreamWriter(file))
            {
                foreach (var line in snapshot)
                    writer.WriteLine(line);
            }
            File.Move(pending, Path.Combine(directory, fileName + ".log"), overwrite: true);
            foreach (var old in HistoryFiles(directory).Skip(HistoryLimit))
                File.Delete(old);
            return true;
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException)
        {
            try { File.Delete(pending); }
            catch (Exception cleanup) when (cleanup is IOException or UnauthorizedAccessException) { }
            return false;
        }
    }

    internal static string[]? ReadHistory(string prefix) => ReadHistory(LogDirectory(), prefix);

    internal static string[]? ReadHistory(string? directory, string prefix)
    {
        if (directory is null)
            return null;
        try
        {
            EnsureLocalDirectory(directory, create: false);
            var history = new List<string>();
            foreach (var path in HistoryFiles(directory).Take(HistoryLimit))
            {
                try
                {
                    if ((File.GetAttributes(path) & FileAttributes.ReparsePoint) != 0)
                        continue;
                    // Allow an atomic replacement while reading this complete snapshot.
                    using var file = File.Open(path, FileMode.Open, FileAccess.Read, FileShare.Read | FileShare.Delete);
                    if (file.Length > 4096)
                        continue;
                    using var reader = new StreamReader(file);
                    var header = reader.ReadLine();
                    if (header is not null && header.StartsWith(prefix, StringComparison.Ordinal))
                        history.Add(header + Environment.NewLine + reader.ReadToEnd().TrimEnd());
                }
                catch (FileNotFoundException) { /* Another session pruned this file. */ }
            }
            return history.ToArray();
        }
        catch (DirectoryNotFoundException) { return []; }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException) { return null; }
    }

    private static IEnumerable<string> HistoryFiles(string directory) =>
        Directory.EnumerateFiles(directory, "*.log").Where(path =>
        {
            var name = Path.GetFileNameWithoutExtension(path).AsSpan();
            var separator = name.LastIndexOf('-');
            return separator > 0 && name.Length == separator + 33 &&
                Guid.TryParseExact(name[(separator + 1)..], "N", out _) &&
                DateTime.TryParseExact(name[..separator], FileTimeFormat, CultureInfo.InvariantCulture,
                    DateTimeStyles.None, out _);
        }).OrderDescending(StringComparer.Ordinal);

    private static string? LogDirectory()
    {
        var local = Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData,
            Environment.SpecialFolderOption.DoNotVerify);
        return Path.IsPathFullyQualified(local) ? Path.Combine(local, "CyberSpine", "logs", "startup") : null;
    }

    private static void EnsureLocalDirectory(string directory, bool create)
    {
        // Reject redirected locations before writing diagnostics.
        var root = Path.GetPathRoot(directory)!;
        if ((OperatingSystem.IsWindows() && root[0] == Path.DirectorySeparatorChar) ||
            new DriveInfo(root).DriveType == DriveType.Network)
            throw new IOException("Startup logs require a local directory.");

        var ancestors = new Stack<DirectoryInfo>();
        for (var current = new DirectoryInfo(directory); current is not null; current = current.Parent)
            ancestors.Push(current);
        foreach (var part in ancestors)
        {
            if (create && !part.Exists)
                part.Create();
            if ((File.GetAttributes(part.FullName) & FileAttributes.ReparsePoint) != 0)
                throw new IOException("Startup log directory is redirected.");
        }
    }
}

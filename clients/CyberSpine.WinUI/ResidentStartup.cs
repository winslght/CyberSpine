using System.ComponentModel;
using System.Diagnostics;
using System.Reflection;
using System.Security.Cryptography;

namespace CyberSpine.WinUI;

internal enum ResidentStartupStatus
{
    Absent = 0,
    Ready = 1,
    Occupied = 2,
    DiscoveryFailed = -1,
    InvalidInstallPath = -2,
    BridgeUnavailable = -3,
}

internal static class ResidentStartup
{
    private const string OccupiedMessage = "已有 CyberSpine 后台在运行或启动中，但这个窗口连不上。客户端会自动重连。如果仍未连接，请从原托盘退出，再点「重试连接」。";

    internal static Task<string?> EnsureAvailableAsync(Func<bool, ResidentStartupStatus> probe, CancellationToken closing) =>
        EnsureAvailableAsync(probe, closing, AppContext.BaseDirectory, TimeSpan.FromSeconds(15));

    internal static async Task<string?> EnsureAvailableAsync(Func<bool, ResidentStartupStatus> probe,
        CancellationToken closing, string directory, TimeSpan waitLimit)
    {
        if (closing.IsCancellationRequested)
            return null;

        var status = probe(true);
        if (status == ResidentStartupStatus.Ready)
            return null;
        if (status is not (ResidentStartupStatus.Absent or ResidentStartupStatus.Occupied))
        {
            return status switch
            {
                ResidentStartupStatus.InvalidInstallPath =>
                    "后台位置无法读取。请把整套 CyberSpine 放在本机磁盘，并检查原来指定的后台路径。",
                ResidentStartupStatus.BridgeUnavailable =>
                    "客户端组件缺失或版本不匹配。请重新构建整套 CyberSpine。",
                _ => "无法确认后台是否在运行。请检查程序文件的访问权限后重开窗口。",
            };
        }

        string? fileName = null;
        try
        {
            // Keep both checked files open without write/delete sharing until the tray
            // has created its child and the child has answered the authenticated probe.
            using var residentFile = status == ResidentStartupStatus.Absent
                ? OpenPairedFile(directory, fileName = "CyberSpineResident.exe", "ResidentSha256")
                : null;
            using var trayFile = status == ResidentStartupStatus.Absent
                ? OpenPairedFile(directory, fileName = "cyberspine-tray.exe", "TraySha256")
                : null;
            closing.ThrowIfCancellationRequested();
            using var tray = trayFile is null ? null : StartTray(trayFile.Name, directory);
            if (trayFile is not null && tray is null)
                return "Windows 没有打开 CyberSpine 托盘。请点「重试连接」。";

            var wait = Stopwatch.StartNew();
            while (!closing.IsCancellationRequested && wait.Elapsed < waitLimit)
            {
                if (probe(false) == ResidentStartupStatus.Ready)
                    return null;
                if (tray is { HasExited: true } && tray.ExitCode != 0)
                    return $"CyberSpine 托盘启动失败（退出代码 {tray.ExitCode}）。请点「重试连接」。";

                await Task.Delay(250, closing).ConfigureAwait(false);
            }

            if (status == ResidentStartupStatus.Occupied)
                return OccupiedMessage;
            return "等待后台连接超时。请在任务栏右下角打开 CyberSpine 托盘菜单查看或重试启动后台。这个窗口会继续尝试连接。";
        }
        catch (OperationCanceledException) when (closing.IsCancellationRequested)
        {
            return null;
        }
        catch (Win32Exception error)
        {
            return $"Windows 无法启动或检查 CyberSpine 托盘（错误 {error.NativeErrorCode}）。请检查程序是否被阻止，再重开窗口。";
        }
        catch (FileNotFoundException)
        {
            return $"同目录找不到 {fileName}。请补齐整套 CyberSpine 文件，再重开窗口。";
        }
        catch (InvalidDataException error)
        {
            return error.Message;
        }
        catch (Exception error) when (error is IOException or UnauthorizedAccessException)
        {
            return $"无法读取同目录的 {fileName}。请检查文件权限，再重开窗口。";
        }
    }

    private static FileStream OpenPairedFile(string directory, string name, string metadata)
    {
        if (new DriveInfo(Path.GetPathRoot(directory)!).DriveType == DriveType.Network)
            throw new InvalidDataException("请把整套 CyberSpine 放在本机磁盘，再重开窗口。");

        var image = Path.Combine(directory, name);
        if ((File.GetAttributes(image) & (FileAttributes.ReparsePoint | FileAttributes.Directory)) != 0)
            throw new InvalidDataException($"同目录的 {name} 不是配套的程序文件。请恢复整套文件，再重开窗口。");

        var expected = typeof(ResidentStartup).Assembly.GetCustomAttributes<AssemblyMetadataAttribute>()
            .FirstOrDefault(attribute => attribute.Key == metadata)?.Value;
        FileStream file = File.Open(image, FileMode.Open, FileAccess.Read, FileShare.Read);
        try
        {
            if (expected is null || !Convert.ToHexString(SHA256.HashData(file)).Equals(expected, StringComparison.OrdinalIgnoreCase))
                throw new InvalidDataException($"同目录的 {name} 与客户端版本不配套。请重新构建整套 CyberSpine。");
            return file;
        }
        catch
        {
            file.Dispose();
            throw;
        }
    }

    private static Process? StartTray(string image, string directory)
    {
        var start = new ProcessStartInfo(image)
        {
            WorkingDirectory = directory,
            UseShellExecute = false,
            CreateNoWindow = true,
        };
        // With no sensing arguments, the tray uses the same resident defaults as --launch.
        return Process.Start(start);
    }
}

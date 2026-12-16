using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using System.Text.Json;

namespace CyberSpine.WinUI;

internal sealed record WorkspaceRegistration(string App, string Path);
internal sealed record WorkspaceRegistrations(uint Version, WorkspaceRegistration[] Entries);

internal static partial class ResidentClient
{
    private const int MaxWorkspaceRegistrationBytes = 16 * 1024;

    [LibraryImport(Bridge, EntryPoint = "cyberspine_read_workspace_registrations_v1")]
    [UnmanagedCallConv(CallConvs = [typeof(CallConvCdecl)])]
    private static unsafe partial int ReadWorkspaceRegistrationsNative(byte* output, uint capacity);

    [LibraryImport(Bridge, EntryPoint = "cyberspine_save_workspace_registration_v1")]
    [UnmanagedCallConv(CallConvs = [typeof(CallConvCdecl)])]
    private static unsafe partial int SaveWorkspaceRegistrationNative(byte* input, uint length);

    internal static unsafe SettingsResult<WorkspaceRegistrations> ReadWorkspaceRegistrations()
    {
        var payload = new byte[MaxWorkspaceRegistrationBytes];
        try
        {
            int length;
            fixed (byte* address = payload)
                length = ReadWorkspaceRegistrationsNative(address, (uint)payload.Length);
            if (length == 0)
                return new(null, null);
            if (length < 0)
                return new(null, WorkspaceRegistrationError(length));
            if (length <= payload.Length
                && JsonSerializer.Deserialize<WorkspaceRegistrations>(payload.AsSpan(0, length), JsonOptions)
                    is { Version: 1, Entries: not null } saved)
                return new(saved, null);
            return new(null, "工作区登记组件版本不匹配，请更新客户端。");
        }
        catch (Exception error) when (WorkspaceRegistrationBridgeUnavailable(error))
        {
            return new(null, "工作区登记组件不可用，请更新客户端。");
        }
        catch (JsonException)
        {
            return new(null, "无法读懂工作区登记组件的回复，请更新客户端。");
        }
    }

    internal static unsafe string? SaveWorkspaceRegistration(WorkspaceRegistration entry)
    {
        try
        {
            var payload = JsonSerializer.SerializeToUtf8Bytes(entry, JsonOptions);
            if (payload.Length > MaxWorkspaceRegistrationBytes)
                return WorkspaceRegistrationError(-1);
            int status;
            fixed (byte* address = payload)
                status = SaveWorkspaceRegistrationNative(address, (uint)payload.Length);
            return status == 0 ? null : WorkspaceRegistrationError(status);
        }
        catch (Exception error) when (WorkspaceRegistrationBridgeUnavailable(error))
        {
            return "工作区登记组件不可用，请更新客户端。";
        }
    }

    private static bool WorkspaceRegistrationBridgeUnavailable(Exception error) =>
        error is DllNotFoundException or BadImageFormatException or EntryPointNotFoundException
            or FileNotFoundException or FileLoadException;

    private static string WorkspaceRegistrationError(int status) => status switch
    {
        -1 => "工作区登记请求无效，请检查输入或更新客户端。",
        -2 => "找不到 Windows 的本地应用数据文件夹。",
        -3 => "工作区登记组件出错，请稍后再试。",
        -4 => "无法读取工作区登记文件，请检查文件的访问权限。",
        -5 => "工作区登记文件格式有误或版本不受支持，原文件已保留。",
        -6 => "请输入应用的 .exe 文件名，例如 Code.exe。",
        -7 => "请输入文件夹的完整路径，例如 C:\\项目。",
        -8 => "找不到这个文件夹，请检查路径。",
        -9 => "无法确认这个文件夹，请检查访问权限或换一个文件夹。",
        -10 => "无法保存工作区登记，请检查文件的访问权限。",
        -11 => "工作区登记正在保存，请稍后再试。",
        -12 => "工作区登记文件已达大小上限，请缩短文件夹路径或减少登记。",
        _ => "没有收到有效的工作区登记回复，请更新客户端。",
    };
}

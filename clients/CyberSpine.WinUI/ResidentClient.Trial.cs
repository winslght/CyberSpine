using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;

namespace CyberSpine.WinUI;

internal static partial class ResidentClient
{
    [LibraryImport(Bridge, EntryPoint = "cyberspine_start_confirmation_trial_v1")]
    [UnmanagedCallConv(CallConvs = [typeof(CallConvCdecl)])]
    private static partial int StartConfirmationTrialNative();

    internal static string StartConfirmationTrial()
    {
        try
        {
            return StartConfirmationTrialNative() switch
            {
                1 => "已发起试用。请在本页确认是否打开文件夹。",
                -1 => "后台未连接。请确认 CyberSpine 正在运行。",
                -2 => "找不到后台程序。请重新构建并启动 CyberSpine。",
                -3 => "试用请求处理出错。请先查看本页有没有新卡片。",
                -4 => "试用需要恰好一个已登记且可用的工作区文件夹。",
                -5 => "请先处理已有的待确认卡片。如果没有卡片，请稍后再试。",
                -6 => "记录正在暂停或已暂停。请在设置里恢复记录后再试。",
                -7 => "后台目前无法弹出试用卡片。请确认电脑已解锁、前台应用记录已开启。",
                -8 => "后台没有确认是否发起试用。请先查看本页有没有新卡片，再确认后台是否在线。",
                _ => "收到无法识别的试用结果。请刷新本页并检查程序版本。",
            };
        }
        catch (Exception error) when (error is DllNotFoundException or BadImageFormatException
            or EntryPointNotFoundException or FileNotFoundException or FileLoadException)
        {
            return "试用功能缺失或版本不匹配。请重新构建 WinUI 客户端。";
        }
    }
}

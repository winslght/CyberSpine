using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using System.Security.Cryptography;
using System.Text;

namespace CyberSpine.WinUI;

internal static partial class ResidentClient
{
    private const int MaxDeepSeekKeyBytes = 2048;
    private const string InvalidDeepSeekKey = "密钥格式有误，请检查后重新填写。";

    [LibraryImport(Bridge, EntryPoint = "cyberspine_deepseek_key_v1")]
    [UnmanagedCallConv(CallConvs = [typeof(CallConvCdecl)])]
    private static unsafe partial int DeepSeekKeyNative(uint operation, byte* input, uint length);

    internal static unsafe string? UpdateDeepSeekKey(string? password)
    {
        Span<byte> buffer = stackalloc byte[MaxDeepSeekKeyBytes];
        try
        {
            if (password is null)
                return KeyOperationError(DeepSeekKeyNative(2, null, 0));

            var trimmed = password.AsSpan().Trim();
            if (trimmed.IsEmpty || Encoding.UTF8.GetByteCount(trimmed) > buffer.Length)
                return InvalidDeepSeekKey;

            var length = Encoding.UTF8.GetBytes(trimmed, buffer);
            fixed (byte* input = buffer)
                return KeyOperationError(DeepSeekKeyNative(1, input, (uint)length));
        }
        catch (Exception error) when (BridgeError(error))
        {
            return "密钥设置组件不可用，请确认已更新客户端。";
        }
        finally
        {
            CryptographicOperations.ZeroMemory(buffer);
        }
    }

    private static string? KeyOperationError(int result) => result switch
    {
        0 => null,
        -1 => InvalidDeepSeekKey,
        _ => "无法更改密钥，请确认 Windows 凭据管理器可用后重试。",
    };
}

using System.Text.Json;

namespace CyberSpine.WinUI;

internal sealed class DialogueSendFeedback
{
    private ulong? pendingMessageId;
    internal string? Backend { get; private set; }
    internal string? Failure { get; private set; }
    internal bool WaitingForReply => pendingMessageId is not null;

    internal bool CanSend(string draft, bool blocked) =>
        !blocked && !WaitingForReply && !string.IsNullOrWhiteSpace(draft);

    internal bool CanRetry(string draft, bool blocked) =>
        Failure is not null && CanSend(draft, blocked);

    internal void Begin(string? backend)
    {
        Backend = backend;
        Failure = null;
    }

    internal void Reject(string reason)
    {
        pendingMessageId = null;
        Failure = reason;
    }

    internal void Accept(JsonElement? reply, string? reason)
    {
        if (reply is { ValueKind: JsonValueKind.Object } value &&
            value.TryGetProperty("accepted", out var accepted) && accepted.ValueKind == JsonValueKind.Object &&
            accepted.TryGetProperty("message_id", out var id) && id.ValueKind == JsonValueKind.Number &&
            id.TryGetUInt64(out var messageId) && messageId > 0)
        {
            pendingMessageId = messageId;
            return;
        }

        Reject(reason ?? "没收到明确的接单确认。重试前请先看对话记录。");
    }

    // True means the caller can clear the editor. All other paths keep its exact text.
    internal bool Observe(string? backend, bool busy, ulong? completedId, string? failure)
    {
        if (pendingMessageId is not ulong messageId)
            return false;
        if (Backend == backend && completedId == messageId)
        {
            pendingMessageId = null;
            Failure = failure;
            return failure is null;
        }
        if (backend is null)
            Reject("后台接单后，客户端暂时读不到处理结果。重试前请先看对话记录。");
        else if (backend != Backend)
            Reject("这轮还没拿到结果，对话服务已变更。要重试，请先选回原来的服务。");
        else if (!busy)
            Reject("后台接单了，但找不到这轮的处理结果。重试前请先看对话记录。");
        return false;
    }
}

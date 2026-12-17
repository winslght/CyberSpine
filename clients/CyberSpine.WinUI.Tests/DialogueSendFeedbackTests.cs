using System.Text.Json;

namespace CyberSpine.WinUI;

internal static class DialogueSendFeedbackTests
{
    internal static void Run()
    {
        const string backend = "bundled_codex";
        const string original = "  第一行\n第二行  ";
        var editor = original;
        var send = new DialogueSendFeedback();
        using var ack = JsonDocument.Parse("""{"accepted":{"message_id":42}}""");

        send.Begin(backend);
        send.Accept(null, "等后台接单确认超时了。");
        Check(send.CanRetry(editor, blocked: false) && send.Backend == backend && editor == original,
            "Missing acknowledgement keeps the original draft and a retry for the same service.");
        Check(!send.CanRetry(editor, blocked: true) && !send.CanRetry(" ", blocked: false),
            "Retry is gated while another command is running or the draft is empty.");

        send.Begin(send.Backend);
        send.Accept(ack.RootElement, null);
        Check(send.WaitingForReply && !send.CanSend(editor, blocked: false),
            "Acceptance holds the draft and prevents another send while awaiting the result.");
        Check(!send.Observe(backend, true, 41, "上一轮错误") && send.WaitingForReply,
            "A completion from another message cannot resolve this draft.");
        if (send.Observe(backend, false, 42, "Codex 响应超时了。"))
            editor = "";
        Check(editor == original && send.Failure == "Codex 响应超时了。" && send.CanRetry(editor, false),
            "A terminal service failure keeps every character and exposes retry.");

        send.Begin(send.Backend);
        send.Accept(ack.RootElement, null);
        Check(!send.Observe(null, false, null, null) && send.Failure!.Contains("暂时读不到处理结果"),
            "Losing the backend after acknowledgement cannot clear the draft.");
        send.Begin(send.Backend);
        send.Accept(ack.RootElement, null);
        Check(!send.Observe("deep_seek", false, 42, null) && send.Backend == backend,
            "A different service cannot complete or take over retry of the draft.");

        using var malformed = JsonDocument.Parse("""{"accepted":false}""");
        send.Begin(backend);
        send.Accept(malformed.RootElement, null);
        Check(send.CanRetry(editor, false) && !send.WaitingForReply,
            "An invalid acceptance is treated as unconfirmed.");
        send.Begin(backend);
        send.Accept(ack.RootElement, null);
        if (send.Observe(backend, false, 42, null))
            editor = "";
        Check(editor.Length == 0 && !send.CanRetry(editor, false),
            "Only a successful completion for the accepted message clears the editor.");
        Console.WriteLine("PASS Dialogue send draft retention, completion and retry (8 assertions).");
    }

    private static void Check(bool passed, string message)
    {
        if (!passed)
            throw new InvalidOperationException(message);
    }
}

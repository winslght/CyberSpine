namespace CyberSpine.WinUI;

internal static class DialogueTranscript
{
    private const string RecordPrefix = "这轮查了";
    private const string RecordDetails = "展开这条提问下的发送详情，可查看交给模型的记录。";
    private const string RecordUnavailable = "有查询未能读取记录。";
    private const string ApprovedPrefix = "已批准，";
    private const string OpenedPrefix = "已在资源管理器打开";
    private const string ConfirmationInstruction = "请到「待确认」批准。";

    internal static string? Progress(DialogueState state, bool waitingForConfirmation)
    {
        if (waitingForConfirmation)
            return "等你确认…";
        if (state.ActiveBackend == "deep_seek")
            return state.Busy ? "正在想…" : null;

        return state.CodexStatus switch
        {
            "active" => "Codex 正在处理…",
            "waiting_on_approval" => "Codex 在等批准…",
            "waiting_on_user_input" => "Codex 在等输入…",
            "idle" => state.Busy ? "等 Codex 回报状态…" : "Codex 空闲",
            "unavailable" => "Codex 对话暂不可用",
            "disconnected" => "Codex 已断开，再发消息会重新连接",
            _ => state.Busy ? "等 Codex 回报状态…" : null,
        };
    }

    internal static DialogueMessageRow[] Rows(DialogueState state, out bool waitingForConfirmation)
    {
        var rows = new List<DialogueMessageRow>();
        ulong? userMessageId = null;
        var pendingProposalRow = -1;
        foreach (var message in state.Messages)
        {
            if (message is { Role: "system_notice", Kind: not null })
            {
                switch (message.Kind)
                {
                    case "codex_process" when !string.IsNullOrWhiteSpace(message.Text):
                        rows.Add(ProcessRow(message, message.Text));
                        break;
                    case "codex_error" when !string.IsNullOrWhiteSpace(message.Text):
                        rows.Add(new(message.Id, message.AtMs, message.Role, message.Text, message.Backend));
                        break;
                    case "tool_proposed" when !string.IsNullOrWhiteSpace(message.Text):
                        pendingProposalRow = rows.Count;
                        var proposalText = message.Text.EndsWith(ConfirmationInstruction, StringComparison.Ordinal)
                            ? message.Text[..^ConfirmationInstruction.Length] : message.Text;
                        rows.Add(ProcessRow(message, proposalText));
                        break;
                    case "tool_receipt" when !string.IsNullOrWhiteSpace(message.Text):
                        pendingProposalRow = -1;
                        if (message.Text.StartsWith(ApprovedPrefix, StringComparison.Ordinal) &&
                            message.Text.Length > ApprovedPrefix.Length)
                        {
                            rows.Add(ProcessRow(message, "已批准。"));
                            var receipt = message.Text[ApprovedPrefix.Length..];
                            var opened = receipt.StartsWith(OpenedPrefix + "「", StringComparison.Ordinal) &&
                                receipt.EndsWith("」。", StringComparison.Ordinal);
                            if (opened)
                                receipt = $"资源管理器已接受打开{receipt[OpenedPrefix.Length..^1]}的请求。";
                            rows.Add(ProcessRow(message, receipt) with
                            {
                                OpenReceipts = opened || receipt.StartsWith("未能打开", StringComparison.Ordinal),
                            });
                        }
                        else
                        {
                            rows.Add(ProcessRow(message, message.Text));
                        }
                        break;
                }
                continue;
            }

            if (message.Role == "user")
            {
                userMessageId = message.Id;
                pendingProposalRow = -1;
            }
            if (message.Role == "assistant")
                pendingProposalRow = -1;

            // Older residents report successful/failed record queries as a plain notice.
            if (message is { Role: "system_notice", Backend: "codex" })
            {
                var detailsIndex = message.Text.IndexOf(RecordDetails, StringComparison.Ordinal);
                if (detailsIndex >= 0 && message.Text.StartsWith(RecordPrefix, StringComparison.Ordinal))
                {
                    rows.Add(ProcessRow(message, message.Text[..detailsIndex], userMessageId));
                    if (message.Text.EndsWith(RecordUnavailable, StringComparison.Ordinal))
                        rows.Add(ProcessRow(message, RecordUnavailable));
                    continue;
                }
                if (message.Text == RecordUnavailable)
                {
                    rows.Add(ProcessRow(message, RecordUnavailable));
                    continue;
                }
            }

            if (message.Role is "user" or "assistant" or "system_notice")
                rows.Add(new(message.Id, message.AtMs, message.Role, message.Text, message.Backend,
                    CodexSource: message.CodexSource,
                    CanShareUsage: message is { Role: "user", Kind: "usage_share" },
                    HasUsageLookup: message is { Role: "assistant", Kind: "usage_result" }));
        }
        waitingForConfirmation = state.Busy && pendingProposalRow >= 0;
        if (waitingForConfirmation)
            rows[pendingProposalRow] = rows[pendingProposalRow] with { OpenConfirmation = true };
        return rows.ToArray();
    }

    private static DialogueMessageRow ProcessRow(DialogueMessage message, string text, ulong? recordMessageId = null) =>
        new(message.Id, message.AtMs, message.Role, text, message.Backend, IsProcess: true,
            RecordMessageId: recordMessageId);
}

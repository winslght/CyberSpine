# Task 225 · DeepSeek 简报披露门

基线 develop `9a06710`。任务指定个人 Codex、`gpt-6.2-sol`、`medium`。会话未提供可独立核验的运行时模型和推理强度标识。

## 子原因与修复

- 在基线用真实的请求构造函数和披露规则离线复现。推荐型简报的系统提示 `SystemInstructions` 含 LF，整字段调用 `DisclosureGate::check_text` 得到 `Control`。模型 ID、粗粒度用户简报和摘要型系统提示都通过整字段检查。
- 基线桌面宿主的 `approve_brief_disclosure` 对这三个字段逐行检查。同一份基线请求也通过了这个逐行检查。PC 当次只有通用拦截信息，无法归因到上述 LF，且宿主在文本检查之外还有实时 admit 决策。
- 最小调整是把推荐型固定系统提示改成单行，保留原指令和 JSON 契约。DeepSeek 推荐和摘要都对系统提示做整字段检查。所有活跃披露作用域仍参与决策，裁减前的简报仍接受检查。控制字符、敏感值、凭据、地址和路径规则继续生效。
- `Error::BriefDisclosureBlocked` 和 `DispatchAudit::BriefFailed.kind` 携带字段类别与规则枚举，例如 `BriefDisclosureBlocked(BriefDisclosureBlock { field: SystemInstructions, rule: Control })`。诊断省略字段值、长度、摘要、请求、回复和凭据。宿主布尔审批仍返回通用 `DisclosureBlocked`，桌面 dispatcher 已有的 `block=` 分类负责呈现宿主决策。

## 本地证据

使用共享 `CARGO_TARGET_DIR=/tmp/cs-target-personal`，仅运行改动的两个 crate。以下命令通过 99 项，其中 disclosure 13 项、topbrain 单元 59 项、边界 23 项、文档 4 项。

```sh
cargo test --offline --locked -p cyberspine-topbrain -p cyberspine-disclosure -- \
  --skip configured_transport_sends_reviewed_bytes_and_audits_only_outcomes \
  --skip loopback_sends_reviewed_bytes_and_times_out_on_a_stalled_reply
```

完整运行中，这两项在绑定本地 TCP 端口时被沙箱以 `EPERM` 拒绝。DeepSeek 测试使用注入的模拟传输或模拟 curl。粗粒度推荐和摘要通过整字段审查，完成回复校验并产生 `ResponseReceived`。模型、简报和系统提示中的敏感 canary 分别给出具名 `Sensitive`，拒绝发生在宿主审批和传输之前。被预算裁掉的敏感类别仍返回 `UnbudgetedCoarseBrief / Sensitive`。另有系统提示的 `Control`、`Credential`、`Address`、`Path` 用例。未在 Windows 构建或验证，未调用 DeepSeek。

## Windows PC 复测

1. 在 PC 用包含本增量的源码、原来的共享 `CARGO_TARGET_DIR` 和复测环境重新构建。交互式 PowerShell 中可执行 `cargo build --locked -p cyberspine-app`。沿用已配置的本机凭据，复测记录仅保留状态。
2. 沿用上次复测的传感器选项和明确的一次性审批。若上次为 Wi-Fi/电源均启用且粗粒度状态为 `observed`，从有控制台的会话运行 `cargo run --locked -p cyberspine-app -- --launch --sense-wifi --sense-power --approve-deepseek-brief observed`。其他状态使用实际匹配的 `temporarily_unavailable` 或 `unavailable`。解锁会话，确保 idle 已获准并避开 quiet hours，五分钟内等待一次合格唤醒。
3. 适配器审计预期收到 `ResponseReceived`，或收到 `BriefFailed` 中具名的字段和规则。本基线的桌面 dispatcher 丢弃原始适配器审计，并将结果折叠成自己的状态。PC 控制台看到 `source=cloud-advice-accepted` 或 `source=cloud-advice-vetoed` 都表示收到了已验证的云端回复。若仍出现 `reason=disclosure_blocked`，记录同一行的 `block=`，例如 `SessionLocked`、`QuietHours` 或 `ResidentStatusUnreadable`。若只看到 `BriefTextDisclosure`，当前桌面显示无法进一步展开字段和规则，需从已有的适配器审计消费者或调试器读取 `BriefFailed.kind`。本次范围限制为披露和 topbrain crate，桌面状态接线留待单独授权。

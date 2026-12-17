# CyberSpine 文档索引

索引以 412 候选 `0b885ff1` 的文档核对为基础，并随 418 整合更新了对话和真机验收入口。项目 Cargo 和托盘版本为 `0.0.1`，Windows 产品版本为 `0.0.1.0`。Windows 成品、原生编译和实机操作待验。

## 上手与验收

| 要查什么 | 文档 |
| --- | --- |
| 在 Windows PC 本地编译、打包、解压和启动 | [WinUI 客户端](winui3-client.md#打包与双击启动) · [Windows 编译检查](windows-compile.md) |
| 在实机逐项记录通过、失败或未验 | [Windows 单层包真机验收](windows-pc-acceptance.md) |
| 设置对话服务、查本机用时、授权发送统计和管理本地插件 | [对话与插件商店](winui3-client.md#对话与插件商店) · [本地插件规范](plugin-spec.md) |
| 查看启动耗时、重开窗口、处理工作区建议 | [客户端入口](winui3-client.md) · [工作区批准试用](winui3-client.md#手动试用工作区批准) |
| 了解当前交付和后续安排 | [产品定义](product.md) · [路线图](roadmap.md) · [系统架构](architecture.md) · [分支、构建与发布](git-workflow.md) |

## 当前代码、接口与离线验证

| 领域 | 文档 |
| --- | --- |
| 感知、覆盖和统计 | [Windows 感知](windows-sensing.md) · [Wi-Fi 与电源](coarse-connectivity-power.md) · [事件合并](sensing-coalescing.md) · [会话测量](sensing-measurement.md) · [粗粒度活动段](activity-episodes.md) |
| 工作区审批与执行 | [审批账本](actions-approval.md) · [执行器](confirmed-action-executor.md) · [离线批准流程](confirmed-action-flow.md) · [可移植确认模型](ui-confirmation-model.md) |
| 进程、状态和持久化 | [后台生命周期](resident-lifecycle.md) · [本地 IPC](local-ipc.md) · [CLI 状态](app-status.md) · [离线组合试验](app-composition.md) · [SQLite 账本](store-ledger.md) · [闭环证据日志](episode-journal.md) |
| 只读 MCP、数据披露和模型服务 | [MCP stdio](mcp-stdio.md) · [披露规则](disclosure-gate.md) · [模型服务契约](top-brain-provider.md) · [凭据](provider-secrets.md) · [已装 Codex 探针](real-codex-app-server-compat.md) |
| 可移植界面数据 | [Rust 视图模型](ui-shell.md) |

## 设计目标、试验与历史

| 领域 | 文档 |
| --- | --- |
| 本机认知与模型选型 | [认知契约](cognition.md) · [历史信号回放](history-replay.md) · [本机认知离线回放](local-mind-replay.md) · [回放基线数据](local-mind-baselines.json) · [本机模型运行时评估](local-model-runtime-eval.md) |
| 专用 Agent 和扩展隔离 | [ACP 客户端试验](acp-client.md) · [单轮会话](acp-limb-session.md) · [ACP 进程约束](limb-containment.md) · [扩展容量试验](containment.md) |
| 原界面和托盘选型 | [GPUI 退役与入口对照](gpui-migration-status.md) · [GPUI 历史试验](gpui-spike.md) · [托盘历史评估](windows-tray-spike.md) |
| 架构决策与研究 | [Rust 重启决策](adr/0001-clean-rust-reboot.md) · [本机认知、顶层模型和专用 Agent](adr/0002-local-mind-top-brain-limbs.md) · [2026-12-12 选型快照](research-2026-12-12.md) |

本机常驻小模型、产品内实时委派专用 Agent、在线社区插件商店和签名更新均属后续目标。离线测试和早期试验的结果以各页标明的环境为准。

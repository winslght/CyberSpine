<p align="center">
  <img src="docs/assets/cyberspine.svg" width="100%" alt="CyberSpine · 面向 Windows 的本地优先 AI 神经系统">
</p>

<h3 align="center">为 Windows 构建一套本地优先的 AI 神经系统</h3>

<p align="center">
  <a href="docs/product.md">项目愿景</a>　·
  <a href="docs/architecture.md">系统架构</a>　·
  <a href="docs/roadmap.md">开发路线</a>　·
  <a href="#参与开发">参与开发</a>　·
  <a href="LICENSE">MIT</a>
</p>

## 为什么叫 CyberSpine？

今天的 AI Agent 已经能写代码、调用工具、执行复杂任务。可一旦对话结束，电脑上发生的事就很难进入下一次判断。用户得重新解释自己在做什么、刚才被什么打断、希望从哪里继续。

CyberSpine 想探索一个问题：**如果 AI 在本机持续感知有限的信号，它能否判断什么时候值得帮忙，什么时候应该保持安静？**

名字里的 *Spine* 来自脊髓。我们希望把一部分判断留在离信号最近的地方。应用切换、空闲、锁屏等变化先由本机处理。只有值得进一步推理的变化，才需要交给更强的模型。模型可以提出行动建议，执行权限始终由本机策略和用户共同决定。

> **早期研发中。** 当前在 Windows 上验证从真实活动记录到一次有用行动的完整过程。下文的架构描述长期目标，开发进展以 `develop` 分支为准。

## 系统如何协作

| 层次 | 职责 |
| :--- | :--- |
| **感知与反射** | Rust 常驻进程采集获准的系统信号，在本机去重、过滤、判断时效。数据缺失时保留「未知」状态。 |
| **本地判断** | 目标是让小型模型结合近期活动形成有依据的推断，决定继续观察、保持安静，或请求更深入的分析。 |
| **上层推理** | 可替换的模型接收经过筛选的上下文，处理复杂判断、规划与对话。 |
| **工具与专业 Agent** | 由工具或 Codex、Antigravity 等专业 Agent 承担范围明确的任务。常驻进程负责核对授权、约束执行并记录结果。 |

### 从观察到行动，中间隔着什么？

```text
Fact  ──▶  Hypothesis  ──▶  Proposal  ──▶  Approval  ──▶  ActionResult
```

以「解锁后恢复工作区」这项开发实验为例。系统观察到锁屏前终端在前台，这是**事实**。用户可能想继续刚才的工作，这是**推断**。即便终端已经关联了某个项目目录，系统仍要把具体路径写进**提议**，等待用户**批准**，最后记录操作系统返回的**执行结果**。

每一步都有独立的证据和权限边界。比如，资源管理器接受了打开请求，只能说明请求已送达。用户是否真的回到了工作状态，仍然未知。

默认采集范围排除窗口标题、键入内容、剪贴板、鼠标坐标和屏幕画面。模型能读到哪些信息、可以提出哪些动作，由本机策略限制。用户过去批准过的操作仍需逐次授权。

## 现在开发到哪了

- **已有实现**　Rust 常驻进程、Windows 前台活动记录、SQLite 事件与审计存储、MCP 上下文读取，以及工作区提议、确认和执行回执。
- **正在验证**　活动时间线能否还原真实使用过程，判断理由能否解释一次提醒或沉默，以及用户批准后动作是否只执行一次、重启后回执是否仍可查。
- **后续目标**　现阶段用可选的 DeepSeek 云端 API 验证判断流程。常驻本地小模型、按需调用更强模型、协调专业 Agent 是后续研发方向。

桌面端正从 GPUI 向 **C# / WinUI 3** 迁移。目标是让窗口关闭时前端进程退出，Rust 核心继续常驻。当前主线中的 GPUI 客户端用于对照和验证。

## 参与开发

从 `develop` 创建功能分支。首次阅读源码，建议从一个问题入手，沿调用链往下看。

| 想了解什么 | 从哪里开始 |
| :--- | :--- |
| Windows 信号如何变成上下文？ | [系统采集](crates/cyberspine-sensing-win) → [上下文筛选](crates/cyberspine-context) → [MCP 接口](crates/cyberspine-mcp) |
| 谁决定是否请求模型判断？ | [桌面常驻进程](crates/cyberspine-app/src/desktop_resident.rs) → [判断逻辑](crates/cyberspine-app/src/desktop_resident/judgement.rs) |
| 如何核对批准与实际执行？ | [工作区审批](crates/cyberspine-app/src/desktop_resident/workspace_review.rs) → [执行回执](crates/cyberspine-app/src/desktop_resident/workspace_review/receipt_audit.rs) |

在仓库根目录使用 Rust 工具链运行以下命令。Windows 开发使用 x64 MSVC 工具链和 Visual Studio C++ 生成工具。

```powershell
# 查看脱敏诊断信息
cargo run -p cyberspine-app -- --diagnose

# 用模拟数据观察上下文快照
cargo run -p cyberspine-app -- --context-demo

# 运行工作区测试
cargo test --workspace
```

涉及桌面交互的改动还需要在 Windows 真机上验证。提交时请说明触发条件、实际观察到的行为，以及还有哪些环节待验证。

[开发约定](AGENTS.md) · [Windows 真机验证](tools/windows-validation/README.md) · [确认与回执验收](tools/gate2-acceptance/README.md) · [技术选型记录](docs/research-2026-12-12.md)

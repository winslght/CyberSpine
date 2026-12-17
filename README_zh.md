<p align="center"><a href="README.md">English</a> · <strong>简体中文</strong></p>

<p align="center">
  <img src="docs/assets/cyberspine.svg" width="100%" alt="CyberSpine · 以仿生神经架构探索计算机具身智能">
</p>

<h3 align="center">给 AI Agent 一条「脊髓」</h3>

<p align="center">
  以仿生神经架构探索计算机具身智能——住在你电脑里的 AI，看着你工作，在该帮忙时主动开口
</p>

<p align="center">
  <a href="#为什么叫-cyberspine">项目起点</a>　·
  <a href="#从感知到行动">仿生架构</a>　·
  <a href="#万物皆可插件">插件生态</a>　·
  <a href="#现在开发到哪了">研发进展</a>　·
  <a href="#windows-解压试用">Windows 解压试用</a>　·
  <a href="#参与开发">参与开发</a>
</p>

## 为什么叫 CyberSpine？

很多 AI Agent 用起来仍像一台终端。你输入一条指令，它思考、调用工具、返回结果，然后等待下一次输入。

可在两次输入之间，电脑上的世界一直在变化。一次构建结束了，一个应用失去了响应，或者你刚刚回到电脑前。**如果用户没有开口，谁来发现这些变化，又由谁判断是否值得唤醒 Agent？**

CyberSpine 的设想，是在计算机和主脑 Agent 之间加入一层受脊髓启发的常驻系统。神经末梢持续感知环境，中枢神经网关从连续的信号中提取有意义的变化。即使主脑暂时休眠，这一层也能继续工作，在需要深入思考时带着上下文唤醒它。

这就是名字里 *Spine* 的由来。除了用户的指令，环境的变化也能触发 Agent 的下一轮思考。

> **早期研发中** · CyberSpine 以中枢神经框架为核心，首先在 Windows 上探索计算机具身智能。下面是系统的长期设计，当前实现见[研发进展](#现在开发到哪了)。

## 从感知到行动

在这个设想里，计算机是 Agent 的「身体」。它通过插件感知应用、设备和外部服务的变化，通过工具影响环境，再从环境的反馈中判断行动是否奏效。

```mermaid
flowchart TD
    E["计算机与外部环境"] --> P["神经末梢插件 · 持续感知"]
    P --> S["中枢神经网关 · 提取信息、判断是否唤醒"]
    S -->|继续观察| P
    S -->|携带上下文唤醒| A["主脑 Agent · 主动思考与规划"]
    A -->|提出行动方案| H["Harness · 编排工具与专业 Agent"]
    H -->|本机策略检查与用户授权| X["执行插件 · 在授权范围内行动"]
    X -->|改变环境| E
    X -->|回传结果| S
    style S fill:#10395a,stroke:#65e5cb,color:#ffffff,stroke-width:2px
```

**以一次耗时构建为例。** 假设你已经切到编辑器继续写代码，后台构建还在不断输出日志。按这套设计，接下来会发生什么？

1. **末梢感知。** 构建插件监听任务状态，报告哪项任务结束了、是否成功，以及获准读取的错误摘要。
2. **脊髓筛选。** 网关用规则或轻量 AI 核心合并重复信号。一次自动重试就能恢复的错误可以继续观察，连续失败且阻塞后续任务时才唤醒主脑。
3. **主脑思考。** 主脑结合当前任务判断是否需要介入。它可以解释失败原因、提出修复方案，也可以判断此刻无需打扰用户。
4. **行动与反馈。** Harness 是承接计划、调度工具和跟踪执行的运行框架。如果方案需要修改代码，系统先核对权限并征求确认，再交给编程 Agent 执行。下一次构建的结果会重新进入感知链路。

这里有两道独立的判断。**什么值得思考**由中枢网关决定，**什么可以执行**由本机策略和用户授权决定。唤醒主脑本身不授予任何操作权限。

## 万物皆可插件

我们希望未来的开发者可以从一个很小的能力开始参与。比如写一个能感知构建结果的末梢，让一款新设备接入感知网络，或者把某个专业工具接入 Harness。

长期目标是建立社区驱动的**在线插件商店**。开发者可以发布和维护插件，用户可以按需组合自己的感官与行动能力。每个插件都应说明它能读取什么、会向中枢提供什么、可以执行哪些动作。权限由中枢统一管理，用户可以随时停用某个末梢。

WinUI 3 已提供本地**插件商店**。可按插件名称或说明搜索，并按安装或启停状态筛选。「**应用及窗口感知**」卡片统一管理前台应用和窗口摘要采集。商店显示已安装版本，支持安装、升级和卸载兼容的本地包。安装或升级后需要重新开启卡片。商店目前管理本地包，社区插件的在线发现和下载仍在规划中。详见[本地插件规范](docs/plugin-spec.md)。

## 现在开发到哪了

- **活动、判断和日志**　Rust 后台记录 Windows 前台活动。在 [WinUI 3 客户端](docs/winui3-client.md)可从概览点开最近判断并查看来源和理由。「今天」可按北京时间定位今天或昨天的时段，「日志」可查看后台近期原日志行。
- **第一个帮忙场景**　启用工作区恢复后，后台可在 Windows 解锁时建议重新打开已登记的目录。在 WinUI 3 的[「待确认」](docs/winui3-client.md#手动试用工作区批准)核对建议、批准打开，并查看后台记录的结果。[Windows 验收清单](docs/winui3-client.md#windows-验收)也覆盖忽略、拒绝和过期场景。
- **对话**　在 WinUI 3 中可选择**已安装 Codex**、**集成 Codex**或 **DeepSeek**。「自动」按这个顺序优先使用就绪的服务。已安装 Codex 可沿用兼容的本机登录，集成 Codex 随 ZIP 提供并单独登录，DeepSeek 需要 API 密钥。两种 Codex 都可按权限查询本机记录。显式选择 DeepSeek 时，消息可按权限附带活动上下文。自动回退到 DeepSeek 时只发送对话内容。详见[对话设置与发送范围](docs/winui3-client.md#对话与插件商店)。
- **模型辅助判断**　当前用可选的 [DeepSeek 试验](tools/gate2-acceptance/README.md#云端判断验收)验证显式授权的云端判断。本机小模型和实机调度专业 Agent 属于后续目标。

当前试用包启动 **C# / WinUI 3**。允许托盘开窗时，托盘也打开同一个客户端。关窗后前端进程退出，Rust 后台继续运行。GPUI 仍用于维护、对照和历史审批试验。[开发路线](docs/roadmap.md)记录 GPUI 退役前要完成的验证。

## Windows 解压试用

1. 从成功的 [Windows 打包工作流](.github/workflows/windows-package.yml)运行记录中下载 `CyberSpine-yyyyMMdd-HHmm.zip` 产物。
2. 在 Windows x64 上将整个 ZIP 解压到本机文件夹。ZIP 只有一层，根目录包含 `CyberSpine.exe`、`VERSION.txt` 和 `runtime/`。
3. 双击解压目录根部的 `CyberSpine.exe`，保留旁边的 `runtime/`。`VERSION.txt` 记录提交号、北京时间和产品版本。

Windows 产品版本采用 `0.0.1.x` 格式，当前基线的 Cargo `0.0.1` 对应 Windows `0.0.1.0`。详见[打包与版本](docs/winui3-client.md#打包与双击启动)。

**本基线仍待 Windows 真机验收。** 工作流配置了下载 ZIP 核验和集成 Codex 握手检查。干净目录解压双击、三个对话后端、插件管理和实际采集、工作区审批及回执仍需在交互式 [Windows 会话](docs/winui3-client.md#windows-验收)中验证。

## 参与开发

[Git 开发规范](docs/git-workflow.md)规定 `dev` 用于研发与集成，`beta` 用于预发布测试与验收，`main` 用于正式稳定发布。从 `dev` 创建任务分支。

首次阅读源码，建议从一个问题入手，沿调用链往下看。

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

[产品定义](docs/product.md) · [系统架构](docs/architecture.md) · [开发路线](docs/roadmap.md) · [早期技术选型](docs/research-2026-12-12.md) · [开发约定](AGENTS.md) · [Windows 真机验证](tools/windows-validation/README.md) · [确认与回执验收](tools/gate2-acceptance/README.md) · [AGPL-3.0](LICENSE)

## 许可

CyberSpine 采用双许可，可选择 GNU Affero 通用公共许可证第 3 版（仅限第 3 版，[AGPL-3.0-only](LICENSE)）或单独的商业许可。闭源使用如需商业授权，请联系作者。

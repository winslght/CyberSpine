<p align="center"><a href="README.md">English</a> · <strong>简体中文</strong></p>

<p align="center">
  <img src="docs/assets/cyberspine.svg" width="100%" alt="CyberSpine">
</p>

<p align="center">
  <a href="#为什么叫-cyberspine">项目起点</a>　·
  <a href="#现在开发到哪了">研发进展</a>　·
  <a href="#windows-解压试用">Windows 解压试用</a>　·
  <a href="#参与开发">参与开发</a>
</p>

## 为什么叫 CyberSpine？

CyberSpine 是一个还在早期开发的 Windows 桌面助手。项目受脊髓启发，希望让 AI 助手在你开口之前也能留意电脑上的变化，在合适的时候提出建议。当前候选用 Rust 后台记录和处理本机活动，用 C# 和 WinUI 3 显示记录、对话和待确认事项。

例如，开启工作区建议后，从锁屏回来时，CyberSpine 可以建议打开你登记过的工作文件夹。通过插件持续跟踪构建结果、让本机小模型参与判断、调度专门的 Agent 和提供社区在线插件商店，仍是后续目标。

## 现在开发到哪了

以下是 `0.0.1` 候选中可以从实现核对到的功能。Windows 真机验收仍待进行。

### 对话和本机用时

- **发送失败后重试。** 发送失败时，「对话」会提示「这轮对话没完成」并说明原因。草稿留在输入框里，可以继续编辑。问题解决后，点「重试发送」。
- **选对话服务。** 输入框下方有「已安装 Codex」「集成 Codex」和「DeepSeek」三个选项，切换服务会开始新对话。首次没有保存过选择时，如果设置了 `DEEPSEEK_API_KEY`，会先选 DeepSeek，否则按已安装 Codex、集成 Codex、已配置密钥的 DeepSeek 的顺序选择可用服务。两种 Codex 各自显示检测结果，例如没找到程序、启动失败、检查超时、版本太旧、缺少所需功能或未登录。处理后可以点「重新检查 Codex」。所选服务不可用时，选择会保留，可以手动换服务。集成 Codex 随包提供，可在「集成 Codex 怎么登录」复制登录命令。DeepSeek 可在「设置」填写 API 密钥。
- **查应用用时。** 例如问「今天 Chrome 用了多久」，CyberSpine 从本机记录计算用时，并在对话里显示本机答案。展开该条答案下的「查看本机查询详情」，可核对查询状态、应用、北京时间范围、用时和记录覆盖。没有活动记录、记录只覆盖部分时段、已覆盖时段内没看到该应用，各有提示。
- **把一条统计发给 DeepSeek。** 手动选择 DeepSeek 后，可点「发送这条统计」。确认前可查看收件方、密钥标识、原问题和五项统计（应用、北京时间日期、时长、记录覆盖、完整性）。勾选「记住」后，同一服务、同一密钥、同一应用的单个北京时间自然日统计仍需手动点发送。可在「统计发送授权」查看或撤销。普通对话的发送范围可展开预览并在回复后查看。详见[对话与发送范围](docs/winui3-client.md#对话与插件商店)。

### 使用记录和活动页

- **开启使用记录。** 首次打开对话时，尚未启用记录且未处理过邀请，就会看到「开启使用记录？」卡片，可以开启或选「暂时不用」。之后可从对话的使用记录一行，或「今日概览」「活动记录」的今天空白提示开启。开启后在本机保存前台应用和使用时段。窗口标题默认关闭，可在「管理记录」另行开启。关闭使用记录也会关闭标题记录。
- **查看活动。** 「活动记录」可以选今天、昨天或今天内的近 3 小时，查看活动时序、应用用时占比和缺口。点图或某一项可查对应时段，也可输入北京时间定位并翻页。「今日概览」和「活动记录」会根据已有记录解释缺口，例如锁屏、空闲、暂停、关闭记录、停留太短、等待补存或保存失败。原因查不出来的时段会标明无法判断。
- **查看判断和小结。** 从「今日概览」可以点开最近的判断和本机规则变化，在「判断」页查看来源和理由。「本日小结」汇总当天已记下的前台用时、锁屏用时等，可展开查看依据。
- **管理本地插件。** 「插件商店」支持按名称或说明搜索，并按安装或启停状态筛选。「应用及窗口感知」卡片显示版本，可管理兼容的本地包，支持安装、升级和卸载。安装或升级后需手动开启。详见[本地插件规范](docs/plugin-spec.md)。

### 工作区建议和单次批准

开启工作区建议并登记文件夹后，解锁或切回已登记的应用时，后台可提出打开工作文件夹的建议。「设置」的「主动程度」有三档。

- **安静（默认）**只在「今日概览」放一条提示，点「准备打开」后才会出现待确认事项。
- **主动**会在已打开的窗口提示工作区和原因，点「准备打开」后才会出现待确认事项。
- **代办**会提前备好待确认事项，并在已打开的窗口提示。

在「待确认」里可以核对文件夹、原因和到期时间，选择「批准这一次」、忽略或拒绝。三档都需要你批准才会尝试打开，批准只对当前这条建议生效，处理结果可查「最近打开回执」。详见[试用工作区批准](docs/winui3-client.md#手动试用工作区批准)。

### 启动、日志和关窗

- **启动进度。** 首屏会显示后台连接和对话服务检测进度。本轮连接等满 15 秒仍没收到回应，窗口会提示「后台还没有回应」，并显示已等了多少秒。可以在任一页顶部点「重试连接」。等后台回应时，可以先在「对话」里编辑草稿。「日志」里选「启动耗时」，可按北京时间查本机最近 100 次启动的窗口首帧、输入框可编辑、后台认证连接和对话服务检测。耗时从进程入口计起。
- **后台日志。** 「日志」也可查看近期后台日志，按「全部」「错误」「判断」「执行」「看到」筛选。
- **关窗和重开。** 关闭 WinUI 窗口后，托盘和 Rust 后台继续运行，已开启的活动记录继续由后台负责。允许托盘开窗时，可以从托盘重新打开窗口，恢复已保存的对话服务选择、主动程度，并读取仍有效的待确认事项。连接断开时，窗口会提示并提供「重试连接」。

## Windows 解压试用

在 Windows x64 PC 上本地编译和打包。GitHub 的 `.github/workflows/ci.yml` 和 `.github/workflows/windows-package.yml` 两条流水线已停。环境要求、候选检出和成品复验见[本地打包步骤](docs/winui3-client.md#打包与双击启动)。

1. 在仓库根目录用 PowerShell 7 运行 `./tools/Package-CyberSpine.ps1`。ZIP 写到仓库同级的 `Builds/CyberSpinePackages`，名称为 `CyberSpine-yyyyMMdd-HHmm.zip`，按北京时间命名。
2. 将整个 ZIP 解压到本机的新目录。解压根目录包含 `CyberSpine.exe`、`VERSION.txt`、`这个包的说明.txt` 和 `runtime/`。
3. 先从通知区退出仍在运行的旧托盘，再双击解压根目录的 `CyberSpine.exe`。保留旁边完整的 `runtime/`。

当前项目版本是 `0.0.1`，以根目录的 `Cargo.toml` 为准。Windows 产品版本是 `0.0.1.0`。`VERSION.txt` 记录 Windows 产品版本、提交号和北京时间。

**Windows 真机待验。** 本候选仍需在 Windows PC 上实测原生编译、实际 ZIP、完整解压后双击，以及启动耗时、三种对话服务和发送范围、实际采集、插件管理、工作区批准和回执、关窗重开等操作。详见[Windows 验收清单](docs/winui3-client.md#windows-验收)。

## 参与开发

[Git 开发规范](docs/git-workflow.md)规定 `dev` 用于研发与集成，`beta` 用于预发布测试与验收，`main` 用于正式稳定发布。从 `dev` 创建任务分支。

| 想了解什么 | 从哪里开始 |
| :--- | :--- |
| Windows 活动如何采集和处理？ | [系统采集](crates/cyberspine-sensing-win) → [上下文筛选](crates/cyberspine-context) → [MCP 接口](crates/cyberspine-mcp) |
| 谁决定是否请求模型判断？ | [桌面常驻进程](crates/cyberspine-app/src/desktop_resident.rs) → [判断逻辑](crates/cyberspine-app/src/desktop_resident/judgement.rs) |
| 如何核对批准与执行结果？ | [工作区审批](crates/cyberspine-app/src/desktop_resident/workspace_review.rs) → [执行回执](crates/cyberspine-app/src/desktop_resident/workspace_review/receipt_audit.rs) |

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

模型辅助判断有单独的 DeepSeek 命令行试验，需要明确授权后运行。 [云端判断试验](tools/gate2-acceptance/README.md#云端判断验收)

[产品定义](docs/product.md) · [系统架构](docs/architecture.md) · [开发路线](docs/roadmap.md) · [早期技术选型](docs/research-2026-12-12.md) · [开发约定](AGENTS.md) · [Windows 真机验证](tools/windows-validation/README.md)

## 许可

CyberSpine 采用双许可，可选择 GNU Affero 通用公共许可证第 3 版（仅限第 3 版，AGPL-3.0-only）或单独的商业许可。需要商业许可可联系作者。 [许可证全文](LICENSE)

# 晋宇现在能在 WinUI 3 客户端的「对话」页面中，直接和引用当天真实前台应用时长与最近判断的 CyberSpine 进行多轮中文对话，并在 DeepSeek 与本地 Codex 持久会话之间切换后端。

## 改动范围与实现说明

- **模型后端与持久会话（`crates/cyberspine-topbrain/src/dialogue.rs`、`deepseek_chat.rs`、`codex.rs`）**：
  - `DeepSeekChat`：复用已有 `https://api.deepseek.com/chat/completions` 与系统 `curl`（`--noproxy *`、密钥走 stdin `--config -`、自动清除环境变量），支持多轮对话历史裁剪（16 KiB 请求上限）与非执行安全校验（拒绝 `tool_calls`、`function_call`、控制字符与 bidi 字符）。默认模型沿用 `deepseek-flash`，可通过 `CYBERSPINE_DEEPSEEK_MODEL` 覆盖。
  - `CodexSession`：对接 `codex app-server --listen stdio://`（JSON-RPC 2.0 持久会话），完成 `initialize` -> `initialized` -> `thread/start` 后在同一 `threadId` 上持续 `turn/start`，固定 `approvalPolicy: "untrusted"` 与 `sandbox: "read-only"`，并对任何服务端工具/命令/文件/权限请求自动回复拒绝，进程退出或切换后端时清理并回收子进程。可通过 `CYBERSPINE_CODEX_BIN` 与 `CYBERSPINE_CODEX_MODEL` 指定路径和模型。
- **IPC 协议（`crates/cyberspine-ipc/src/dialogue.rs`、`lib.rs`）**：
  - 为 `Role::Ui` 新增 `dialogue_state`、`dialogue_send`（带 `request_id` 防重放与长度/敏感词校验）、`dialogue_reset` 与 `dialogue_set_backend`，拒绝 `Role::Mcp` 访问；保留现有 `ask` 与并发公平性契约（`MAX_CONCURRENT_PER_ROLE = 2`）。
- **常驻后台对话引擎（`crates/cyberspine-app/src/desktop_resident/dialogue.rs`、`desktop_resident.rs`）**：
  - 每轮读取真实 `overview_activity()`（记录状态、当前前台应用与持续时间、今日应用时长排行与近期时段、网络/空闲/电源感知状态、本机规则变化）与 `WorkspaceReviews`（最近应用切换判断与已确认回执），缺失或暂停时如实标明“暂无记录/暂不可用”，不编造。
  - 接入 `ResidentController::begin_ask` / `finish_ask` 生命周期与锁屏代际检查：若思考中途锁屏或暂停记录，后台会扣留回复并给出明确提示，同时记录无载荷审计。
  - 可通过 `CYBERSPINE_CHAT_BACKEND`（`auto` / `deepseek` / `codex`，默认 `auto` 优先 DeepSeek）或在 WinUI 页面直接切换。
- **WinUI 桥接与前端（`crates/cyberspine-ui-bridge/src/dialogue.rs`、`clients/CyberSpine.WinUI/*`）**：
  - 桥接 DLL 新增 `cyberspine_dialogue_v1` FFI 入口，延续 `resident-image.txt` 路径与签名校验。
  - WinUI 3 客户端在保留已合入的「待确认」「设置」及单实例关窗能力基础上，新增「对话」导航页（支持回车发送 / Shift+回车换行、模型切换、「新对话」重置会话、无历史时的两个可点击示例问题、350ms 思考轮询与断连提示），全部使用大白话中文，无空壳控件。

## 晋宇在 Windows 上怎么用与验收

按 [WinUI 3 客户端构建文档](docs/winui3-client.md) 构建同一修订的 Rust 后台、桥接 DLL 与 WinUI 3 客户端（先退出已有的 CyberSpine 托盘与常驻进程）：

```powershell
# 1. 在仓库根目录构建命令行版常驻后台（输出到 ..\Builds\Cache\Cargo\release）
cargo build --locked --release -p cyberspine-app --target-dir ..\Builds\Cache\Cargo
$bin = (Resolve-Path ..\Builds\Cache\Cargo\release).Path

# 2. 配置开发期 DeepSeek 密钥（或保证 PATH 中有已登录的 codex）后启动后台
$env:DEEPSEEK_API_KEY = "你的DeepSeek密钥"
& "$bin\cyberspine.exe" --launch

# 3. 另开一个 PowerShell 7 终端构建并启动 WinUI 3 客户端
./clients/CyberSpine.WinUI/build.ps1 -ResidentImage "$bin\cyberspine.exe" -Launch
```

建议实机核对以下 6 项：
1. **真实活动引用**：先切几个日常应用（如记事本、浏览器、终端）各停留十几秒，回到 WinUI「对话」页点「今天用了哪些应用？」，核对回复里提到的应用名、北京时间与时长是否和「今日概览」「活动时间线」一致，无凭空编造的应用或数字。
2. **最近判断引用**：点击「最近有什么判断？」或询问刚才为什么没有打扰，核对回复是否引用「判断」页里的真实观察与结论；若暂无记录，确认它会如实说“还没有判断记录”。
3. **连续多轮与新对话**：继续追问上一句细节（例如“刚才排第一的应用用了多久？”），确认能承接上下文；点「新对话」后再次追问上一句，确认已清空旧会话上下文。
4. **模型切换与诚实报错**：在顶部「对话模型」下拉框切换 `DeepSeek` 与 `本地 Codex`。未配置对应后端时应给出清晰大白话提示；若本机已安装并登录 `codex`，切换至 `本地 Codex` 后可连续两轮提问并复用同一持久会话。
5. **未批准不自动执行**：让它“帮我打开某个文件夹”或“执行一个命令”，确认它只用文字回复说明没有权限/不会替你执行，电脑上不会弹出窗口或执行动作；若要执行工作区打开动作，仍需通过「待确认」页显式批准。
6. **关窗保留会话与锁屏扣留**：发完问题或对话途中关闭 WinUI 窗口再重新打开，确认进程释放后重开仍能看到后台保留的对话；在「设置」中暂停记录或锁屏状态下尝试提问，确认不会绕过状态返回结果。

## 已运行检查与未验证范围

以下检查均在 rebase 到 `origin/develop`（`b129546`）并完成最终代码编辑后于 Linux 主机运行并通过：
- `cargo fmt --all -- --check`：通过。
- `cargo clippy --workspace --all-targets --offline --locked -- -D warnings`：零警告零错误通过。
- `cargo test --workspace --offline --locked`：全部测试通过（包含 `cyberspine-topbrain` 对话单测与 mock `codex app-server` 持久会话及拒绝审批单测、`cyberspine-ipc` UI/MCP 权限隔离单测、`cyberspine-app` 真实活动注入与锁屏/暂停扣留单测）。
- `LIBSQLITE3_SYS_USE_PKG_CONFIG=1 SQLITE3_LIB_DIR=/usr/lib SQLITE3_INCLUDE_DIR=/usr/include cargo clippy --target x86_64-pc-windows-gnu -p cyberspine-ui-bridge -p cyberspine-topbrain -p cyberspine-ipc -p cyberspine-app --all-targets --offline --locked -- -D warnings`：Windows GNU 目标零警告零错误通过。
- `/tmp/cyberspine-task272-sdk/dotnet build /tmp/cyberspine-task273-cs-check/ManagedCheck.csproj -c Release --no-restore`：用锁定的 Microsoft Windows App SDK 2.7.2 投影 DLL 编译 `App.xaml.cs`、`ResidentClient.cs`、`ResidentClient.Settings.cs`、`DisplayRows.cs`、`SettingsPage.xaml.cs`、`MainWindow.xaml.cs`，零警告零错误通过。
- 实机本地进程协议验证：向本机 `codex app-server --listen stdio://`（`codex-cli 0.177.3`）实测 `initialize` / `initialized` / `thread/start` 握手，成功返回 `thread.id`。

未在 Linux 环境验证（留待 Windows 实机确认）：
- Windows `XamlCompiler.exe` 对 `MainWindow.xaml` 的 XAML 编译、PRI/XBF 生成及 `CyberSpine.WinUI.exe` 完整链接（Linux 下无法执行 Windows XAML 编译器）。
- Windows Named Pipe 跨进程端到端连通、`cyberspine_ui_bridge.dll` MSVC ABI 加载、实时 DeepSeek HTTPS 请求与 Windows 本机 `codex`（含 `.cmd` 启动）真实对话回复质量。

## 独立判断 / 异议

1. **非阻塞提交 + 350ms 轮询 vs 实时流式推送**：由于 `cyberspine-ipc` 目前采用“一连接一帧 + 每角色最多 2 个并发槽位（`fairness.rs` 强约束）”，直接在单个 `ask` 帧上等待模型 10~40 秒不仅容易挤压每 5 秒刷新的状态读取，也会在用户关窗重开时丢失正在生成的回复。因此本次选用“后台工作线程持久执行 + 350ms 状态轮询”，代价是回复以整段形式出现而非逐字流式滚动。若后续希望兼顾逐字打字感，建议为 UI 增加独立的流式订阅通道，而不是放宽 `fairness.rs` 的并发上限。
2. **将「对话」置于 WinUI 首屏导航第一位**：为了让“对话框核心”一打开即用、减少点击路径，本次把「对话」放在导航首位并作为默认视图，「今日概览」顺延至第二项。如果晋宇更希望客户端默认先展示实时前台与统计卡片、需要说话时再点进「对话」，只需调换 `MainWindow.xaml` 中前两个 `NavigationViewItem` 顺序即可。
3. **每轮附带实时观测快照与长会话开销**：为守住“不编造、随时引用最新应用与判断”的硬边界，每轮请求都会将此刻最新观测数据附在当轮用户输入之前发送给后端（DeepSeek 保留近 8 轮纯问答历史，Codex 复用同一持久 `threadId`）。在“先跑起来、不计较体积和能耗”的阶段这是最稳妥的做法，但长会话下每轮重复注入完整快照会累积 token 消耗；后续稳定后可改为仅注入“自上轮以来新增/变化的应用与判断增量”。
4. **外部传输与本机环境耦合风险**：仓库既有的 DeepSeek HTTP 传输（`endpoint/curl.rs`）硬编码了 `--noproxy *` 并清除了子进程环境变量，若调试期在需要代理才能连通外网的环境使用 DeepSeek，会直接表现为“连不上”；而 Codex 后端则依赖用户侧预先完成登录（或环境中的 `OPENAI_API_KEY`）且 Windows npm 安装时以 `codex.cmd` 形式存在于 `PATH` 中，已对 `.cmd/.bat` 做 `cmd.exe /C` 适配但仍需在 Windows 上实机验证。

## Git 与交付物

- 分支：`feat/dialogue-core`（基于 `origin/develop` `b129546`，单笔 squash commit，身份 `winslght <winslght@users.noreply.github.com>`）。
- Bundle：`/tmp/cyberspine-task273.bundle`（范围 `origin/develop..HEAD`，未推送远端）。
